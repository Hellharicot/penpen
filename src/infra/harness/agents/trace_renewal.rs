//! What an outline becomes once the code has changed since it was traced. Earlier tasks seldom
//! change all that it cites: what they left alone is kept, with its lines as they are now, and
//! `PenTrace` only looks again at the rest.
use crate::infra::harness::agents::handoff::join_handoff;
use crate::infra::harness::board::backlog::{BacklogTask, build_task_context};
use crate::infra::harness::board::lock;
use crate::infra::harness::board::run::{CodeSpan, Outline};
use crate::infra::harness::workspace::citations::{Anchors, Code, SpanAnchor, cited_files};
use crate::infra::harness::workspace::git::head_commit;
use crate::infra::sys::git;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// About 500 lines. Beyond, the files are named, and `PenTrace` reads what it needs.
const MAX_DIFF_BYTES: usize = 20 * 1024;

/// Next to the notes on the code, as agents have no use for it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Anchored {
    /// A hash of the outline it belongs to.
    outline: String,
    body: Anchors,
    /// One for each part of the handoff. `None` when its lines cannot be trusted.
    handoff: Vec<Option<SpanAnchor>>,
    /// Changed between the start of the trace and its end: `PenTrace` may have read them before
    /// or after, so nobody knows which code its lines are about.
    unsettled: BTreeSet<String>,
}

/// An outline, for the code as it is now.
struct Refreshed {
    outline: Outline,
    /// What it cites, and still holds although the file changed.
    moved: Vec<String>,
    /// Where the code that it relies on changed.
    suspects: Vec<String>,
    /// What is no longer in its handoff.
    lost: Vec<CodeSpan>,
}

pub enum Renewal {
    /// It holds, with the lines of `moved` updated.
    Kept {
        outline: Outline,
        moved: Vec<String>,
    },
    /// `PenTrace` completes it, from this request.
    Amend {
        request: String,
        suspects: Vec<String>,
    },
    /// It is traced from the start, and why.
    Full(&'static str),
}

/// A hash of what the plan says of `task`.
pub fn plan_of(task: &BacklogTask) -> String {
    let mut task = task.clone();
    task.run.outline = None;
    crate::base::sha256(&build_task_context(&task))
}

pub fn hash_worktree_file(project: &Path, rel: &str) -> String {
    std::fs::read(project.join(rel))
        .map(|bytes| crate::base::sha256_bytes(&bytes))
        .unwrap_or_default()
}

pub fn snapshot_blobs(
    project: &Path,
    files: &BTreeSet<String>,
    handoff: &[CodeSpan],
    body: &str,
) -> BTreeMap<String, String> {
    let cited = body.lines().flat_map(cited_files);
    let handed = handoff.iter().map(|v| v.file.clone());
    let all: BTreeSet<String> = files.iter().cloned().chain(handed).chain(cited).collect();
    all.into_iter()
        .map(|file| {
            let hash = hash_worktree_file(project, &file);
            (file, hash)
        })
        .collect()
}

/// The files that differ from `commit`, whether they are committed or not.
pub fn changed_since(commit: &str) -> Result<BTreeSet<String>> {
    let commands = [
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--relative",
            "-z",
            commit,
        ][..],
        &["ls-files", "--others", "--exclude-standard", "-z"],
    ];
    let mut changed = BTreeSet::new();
    for args in commands {
        let (ok, files, stderr) = git(args)?;
        if !ok {
            bail!("`git {}` failed: {}", args[0], stderr.trim());
        }
        let files = files.split('\0').filter(|v| !v.is_empty());
        changed.extend(files.map(str::to_string));
    }
    Ok(changed)
}

fn sidecar(dir: &Path, task_id: &str) -> PathBuf {
    dir.join(format!("traces/{task_id}.json"))
}

fn identify(outline: &Outline) -> String {
    let Outline {
        body,
        commit,
        files,
        ..
    } = outline;
    crate::base::sha256(&format!("{commit}\n{}\n{body}", files.join("\n")))
}

/// Notes what the outline of `task_id` relies on, before it is saved. Without it, the task is
/// only traced again.
pub fn remember_anchors(dir: &Path, project: &Path, task_id: &str, outline: &Outline) {
    let Ok(mut unsettled) = changed_since(&outline.commit) else {
        return;
    };
    unsettled.retain(|file| outline.blobs.contains_key(file));
    let mut code = Code::new(project);
    let mut body = code.anchors(&outline.body);
    for file in &unsettled {
        body.distrust(file);
    }
    let handoff = outline
        .handoff
        .iter()
        .map(|v| match unsettled.contains(&v.file) {
            true => None,
            false => code.anchor(&v.file, v.start, v.end),
        });
    let anchored = Anchored {
        outline: identify(outline),
        handoff: handoff.collect(),
        body,
        unsettled,
    };
    let path = sidecar(dir, task_id);
    if let Ok(text) = serde_json::to_string(&anchored)
        && let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        let _ = lock::write_whole(&path, &text);
    }
}

fn load_anchors(dir: &Path, task_id: &str, outline: &Outline) -> Option<Anchored> {
    let text = std::fs::read_to_string(sidecar(dir, task_id)).ok()?;
    let anchored: Anchored = serde_json::from_str(&text).ok()?;
    let is_its_own =
        anchored.outline == identify(outline) && anchored.handoff.len() == outline.handoff.len();
    is_its_own.then_some(anchored)
}

fn refresh(project: &Path, outline: &Outline, anchored: &Anchored) -> Refreshed {
    let mut code = Code::new(project);
    let (mut handoff, mut lost) = (vec![], vec![]);
    for (span, anchor) in outline.handoff.iter().zip(&anchored.handoff) {
        let now = anchor.as_ref().and_then(|v| code.locate(&span.file, v));
        match now {
            Some((start, end)) => handoff.push(CodeSpan {
                start,
                end,
                ..span.clone()
            }),
            // Its lines are right as long as the file did not change.
            None if is_unchanged(project, outline, anchored, &span.file) => {
                handoff.push(span.clone());
            }
            None => lost.push(span.clone()),
        }
    }
    let (mut moved, mut suspects) = (vec![], vec![]);
    for file in outline.blobs.keys() {
        if is_unchanged(project, outline, anchored, file) {
            continue;
        }
        let has_lost = lost.iter().any(|v| v.file == *file);
        let is_kept = match code.still_holds(&anchored.body, file) {
            _ if has_lost => false,
            Some(holds) => holds,
            // It is only named: a file to change must then be read, and one to leave need not.
            None => {
                let is_handed = handoff.iter().any(|v| v.file == *file);
                is_handed || !outline.files.contains(file)
            }
        };
        match is_kept {
            true => moved.push(file.clone()),
            false => suspects.push(file.clone()),
        }
    }
    let mut body = String::new();
    for line in outline.body.split_inclusive('\n') {
        body += &code.refresh(&anchored.body, line);
    }
    Refreshed {
        outline: Outline {
            body,
            handoff,
            ..outline.clone()
        },
        moved,
        suspects,
        lost,
    }
}

fn is_unchanged(project: &Path, outline: &Outline, anchored: &Anchored, file: &str) -> bool {
    !anchored.unsettled.contains(file)
        && outline.blobs.get(file) == Some(&hash_worktree_file(project, file))
}

/// What to do with the outline of `task`, which is about to start.
pub fn renew(dir: &Path, project: &Path, task: &BacklogTask) -> Renewal {
    let Some(outline) = &task.run.outline else {
        return Renewal::Full("no outline yet");
    };
    // What changed since may be its own work.
    if !task.run.is_ahead() {
        return Renewal::Full("it has started before");
    }
    let is_planned_so = |v: &crate::infra::harness::board::run::Tracing| v.plan == plan_of(task);
    if !task.run.tracing.as_ref().is_some_and(is_planned_so) {
        return Renewal::Full("the task changed");
    }
    let head = head_commit();
    if outline.scope_base() != head {
        return Renewal::Full("commits that are not from its tasks");
    }
    let Some(anchored) = load_anchors(dir, &task.id, outline) else {
        return Renewal::Full("no anchors");
    };
    // Any change can undo it, or finish it.
    if outline.already_done && (outline.commit != head || !anchored.unsettled.is_empty()) {
        return Renewal::Full("it was said to be already done");
    }
    let refreshed = refresh(project, outline, &anchored);
    if !refreshed.suspects.is_empty() {
        return Renewal::Amend {
            request: describe_amendment(task, &refreshed),
            suspects: refreshed.suspects,
        };
    }
    let Refreshed {
        mut outline, moved, ..
    } = refreshed;
    if !moved.is_empty() {
        let _ = write!(
            outline.body,
            "\n\n**Changed since this was traced**, by earlier tasks: {}. The lines above are \
             those of the code as it is now.",
            name_all(&moved)
        );
    }
    outline.commit = head;
    outline.scope_commit.clear();
    let files = outline.files.iter().cloned().collect();
    outline.blobs = snapshot_blobs(project, &files, &outline.handoff, &outline.body);
    Renewal::Kept { outline, moved }
}

/// The outline of `task` before its amendment, with the lines of the code as it is now.
pub fn outline_to_keep(dir: &Path, project: &Path, task: &BacklogTask) -> Result<Outline> {
    let is_asked = task.run.tracing.as_ref().is_some_and(|v| v.amends);
    let outline = task.run.outline.as_ref().filter(|_| is_asked);
    let found = outline.and_then(|v| Some((v, load_anchors(dir, &task.id, v)?)));
    let Some((outline, anchored)) = found else {
        bail!(
            "There is no outline of {} to keep: leave `keep_previous` out, and write it whole",
            task.id
        );
    };
    Ok(refresh(project, outline, &anchored).outline)
}

/// `new` comes first, as it is about the code that changed.
pub fn amend(
    kept: Outline,
    files: &mut BTreeSet<String>,
    new: Vec<CodeSpan>,
    body: &str,
) -> Outline {
    files.extend(kept.files.iter().cloned());
    let mut text = kept.body.trim_end().to_string();
    if !body.is_empty() {
        let _ = write!(
            text,
            "\n\n## After the earlier tasks\n\nWhere this differs from the above, this is right.\
             \n\n{body}"
        );
    }
    Outline {
        body: text,
        handoff: join_handoff(new, kept.handoff),
        ..kept
    }
}

fn name_all(files: &[String]) -> String {
    let names: Vec<String> = files.iter().map(|v| format!("`{v}`")).collect();
    names.join(", ")
}

fn describe_amendment(task: &BacklogTask, refreshed: &Refreshed) -> String {
    let Refreshed {
        outline,
        suspects,
        lost,
        ..
    } = refreshed;
    let mut task = task.clone();
    task.run.outline = Some(outline.clone());
    let mut request = format!(
        "You traced this task before earlier tasks were finished. They have now changed some of \
         the code that your outline relies on, in {}. Bring the outline up to date, rather than \
         tracing the task again: what is below is right everywhere else, with the lines of the \
         code as it is now. Where it says `(changed since)`, the code is no longer what you \
         read.\n\n{}",
        name_all(suspects),
        build_task_context(&task)
    );
    request += &describe_changes(&outline.commit, suspects);
    if !lost.is_empty() {
        request += "\n## No longer in the handoff\n\nGive again those that the developer still \
                    needs, by `symbol` rather than by `lines`:\n";
        for CodeSpan {
            file,
            start,
            end,
            why,
        } in lost
        {
            let _ = write!(request, "\n- `{file}`, was {start}-{end}");
            if !why.is_empty() {
                let _ = write!(request, ": {why}");
            }
        }
        request.push('\n');
    }
    request
        + "\n## How to record it\n\nCall `write_outline` with `keep_previous: true`. The outline \
           above is then kept, and `files`, `handoff` and `body` only hold what to add or to \
           correct: leave them empty when there is nothing. Read code only where these changes \
           do not tell what the task needs. If they undo the outline as a whole, write it again \
           without `keep_previous`.\n"
}

fn describe_changes(from: &str, files: &[String]) -> String {
    let mut diffs = String::new();
    let mut left_out = vec![];
    for file in files {
        let diff = git(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--relative",
            from,
            "--",
            file,
        ]);
        match diff {
            Ok((true, diff, _))
                if !diff.trim().is_empty() && diffs.len() + diff.len() <= MAX_DIFF_BYTES =>
            {
                diffs += diff.trim_end();
                diffs.push('\n');
            }
            _ => left_out.push(file.clone()),
        }
    }
    let mut text = "\n## What changed in these files\n".to_string();
    if !diffs.is_empty() {
        let fence = crate::infra::harness::agents::handoff::fence_for(&diffs);
        let _ = write!(text, "\n{fence}diff\n{diffs}{fence}\n");
    }
    if !left_out.is_empty() {
        let _ = write!(
            text,
            "\nNot shown here, so read the part you need: {}\n",
            name_all(&left_out)
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{Renewal, plan_of, renew};
    use crate::infra::harness::agents::outline::eval_write_outline;
    use crate::infra::harness::board::backlog::{BacklogTask, read_task, save_tasks};
    use crate::infra::harness::board::run;
    use crate::infra::harness::board::run::Tracing;
    use crate::infra::harness::test_support::CWD_TEST_LOCK;
    use crate::infra::harness::workspace::git::head_commit;
    use crate::infra::sys::git;

    use serde_json::{Value, json};

    use std::path::{Path, PathBuf};
    use std::{env, fs};

    struct Project {
        base: PathBuf,
        previous: PathBuf,
    }

    impl Project {
        fn new() -> Self {
            let base = env::temp_dir().join(format!("penpen-renewal-{}", std::process::id()));
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(base.join("repo")).unwrap();
            let previous = env::current_dir().unwrap();
            env::set_current_dir(base.join("repo")).unwrap();
            git(&["init"]).unwrap();
            git(&["config", "user.email", "test@example.com"]).unwrap();
            git(&["config", "user.name", "Test"]).unwrap();
            fs::write("a.rs", "one\ntwo\nthree\n").unwrap();
            fs::write("b.rs", "b\n").unwrap();
            Self::commit();
            let task = json!({"id": "T-1", "title": "t"});
            save_tasks(&base, &[serde_json::from_value(task).unwrap()]).unwrap();
            Self { base, previous }
        }

        fn commit() {
            git(&["add", "-A"]).unwrap();
            assert!(git(&["commit", "-m", "x"]).unwrap().0);
        }

        /// As the harness does once a task is finished.
        fn commit_task(&self) {
            let before = head_commit();
            Self::commit();
            run::advance_outline_commits(&self.base, &before, &head_commit()).unwrap();
        }

        fn task(&self) -> BacklogTask {
            read_task(&self.base, "T-1").unwrap()
        }

        fn start(&self, is_ahead: bool) {
            let tracing = Tracing {
                commit: head_commit(),
                plan: plan_of(&self.task()),
                is_ahead,
                ..Default::default()
            };
            run::start_trace(&self.base, "T-1", tracing).unwrap();
        }

        fn write(&self, outline: Value) {
            let project = self.base.join("repo");
            eval_write_outline(&self.base, &project, &outline).unwrap();
        }

        fn renew(&self) -> String {
            match renew(&self.base, Path::new("."), &self.task()) {
                Renewal::Kept { moved, outline } => format!("kept {moved:?}: {}", outline.body),
                Renewal::Amend { suspects, .. } => format!("amend {suspects:?}"),
                Renewal::Full(reason) => format!("full: {reason}"),
            }
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = env::set_current_dir(&self.previous);
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn an_outline_is_only_kept_when_the_harness_knows_what_changed() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let project = Project::new();
        let outline = json!({"task_id": "T-1", "files": ["a.rs"], "new_files": ["new.rs"],
            "body": "`a.rs:2`, and `b.rs` stays"});
        assert_eq!(project.renew(), "full: no outline yet");

        // A file that is only named can change, as long as it is not one to write.
        project.start(true);
        project.write(outline.clone());
        fs::write("b.rs", "other\n").unwrap();
        project.commit_task();
        let kept = project.renew();
        assert!(
            kept.starts_with("kept [\"b.rs\"]: `a.rs:2`, and `b.rs` stays"),
            "{kept}"
        );

        // An earlier task made the file that this one was to create.
        fs::write("new.rs", "x").unwrap();
        project.commit_task();
        assert_eq!(project.renew(), "amend [\"new.rs\"]");

        // The user, or a correction, commits too.
        project.start(true);
        project.write(outline.clone());
        fs::write("c.rs", "c").unwrap();
        Project::commit();
        assert_eq!(project.renew(), "full: commits that are not from its tasks");

        // The changes may be those of the task itself.
        project.start(false);
        project.write(outline.clone());
        fs::write("a.rs", "zero\none\ntwo\nthree\n").unwrap();
        assert_eq!(project.renew(), "full: it has started before");
        project.commit_task();

        // The lines are right by chance only: the file changed between the start and the end.
        project.start(true);
        fs::write("a.rs", "one\ntwo\nthree\n").unwrap();
        project.write(outline);
        project.commit_task();
        assert_eq!(project.renew(), "amend [\"a.rs\"]");

        // "Already done" is about all of the code.
        project.start(true);
        project.write(json!({"task_id": "T-1", "already_done": true, "body": "`a.rs:1`"}));
        assert!(project.renew().starts_with("kept []"));
        fs::write("c.rs", "cc").unwrap();
        project.commit_task();
        assert_eq!(project.renew(), "full: it was said to be already done");
    }

    #[test]
    fn only_an_amendment_can_keep_the_outline_before_it() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let project = Project::new();
        project.start(true);
        project.write(json!({"task_id": "T-1", "files": ["a.rs"], "body": "x"}));
        let keep = json!({"task_id": "T-1", "keep_previous": true});
        let refused = eval_write_outline(&project.base, Path::new("."), &keep);
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("leave `keep_previous` out"), "{refused}");
    }
}
