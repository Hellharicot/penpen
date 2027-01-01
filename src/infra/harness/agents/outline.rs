//! The outline of a task: where the code has to change, and what it affects. `PenTrace` writes
//! it while the previous task is built, or just before the task starts. See `trace_renewal` for
//! what the previous ones have changed meanwhile.
use crate::base::AbortSignal;
use crate::domain::config::settings::Settings;
use crate::domain::harness::scope::is_always_in_scope;
use crate::infra::harness::agents::handoff::parse_handoff;
use crate::infra::harness::agents::trace_renewal::{
    amend, changed_since, hash_worktree_file, outline_to_keep, remember_anchors, snapshot_blobs,
};
use crate::infra::harness::board::attempts;
use crate::infra::harness::board::backlog::{
    BacklogTask, build_task_context, mark_task_done, read_task,
};
use crate::infra::harness::board::run::{Outline, save_outline};
use crate::infra::harness::sandbox::oracle::run_success_command;
use crate::infra::harness::workspace::git::head_commit;
use crate::infra::sys::{git, git_in_folder};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use std::collections::BTreeSet;
use std::path::{Component, Path};

/// Whether the task can start with the outline it has (commit check only).
pub fn is_outlined(task: &BacklogTask) -> bool {
    let is_current = |v: &Outline| v.commit == head_commit();
    attempts::scope_gap(&task.id).is_none() && task.run.outline.as_ref().is_some_and(is_current)
}

/// Whether the task has an outline for `HEAD` whose recorded file hashes still match disk.
/// Catches uncommitted edits that leave `HEAD` unchanged.
pub fn is_outlined_in(project: &Path, task: &BacklogTask) -> bool {
    if !is_outlined(task) {
        return false;
    }
    let Some(outline) = task.run.outline.as_ref() else {
        return false;
    };
    outline.blobs.is_empty() || blobs_match(project, outline)
}

/// Whether the task's existing outline can be reused on dispatch without re-running `PenTrace`.
///
/// Fresh tasks require `HEAD` and recorded file hashes to match. After a failed attempt (such as
/// a reopened async oracle failure), `PenDev` itself has edited or committed the files, so its
/// non-empty outline stays reusable unless it was marked `already_done` or a `missing_scope` gap
/// was reported.
pub fn has_usable_outline(project: &Path, task: &BacklogTask) -> bool {
    if is_outlined_in(project, task) {
        return true;
    }
    if attempts::failure_count(&task.id) == 0 || attempts::scope_gap(&task.id).is_some() {
        return false;
    }
    task.run
        .outline
        .as_ref()
        .is_some_and(|outline| !outline.already_done && !outline.files.is_empty())
}

fn blobs_match(project: &Path, outline: &Outline) -> bool {
    outline
        .blobs
        .iter()
        .all(|(file, expected)| hash_worktree_file(project, file) == *expected)
}

/// What `_outliner` is asked. `changed` are the files that the build changed after the
/// deliverable of the task was planned.
pub fn describe_request(task: &BacklogTask, changed: &[String]) -> String {
    let mut task = task.clone();
    let gap = attempts::scope_gap(&task.id);
    if gap.is_none() {
        // It describes code that has changed since.
        task.run.outline = None;
    }
    let mut request = format!(
        "Trace the scope of this task in the current code, and record it with `write_outline`.\n\n{}",
        build_task_context(&task)
    );
    if !changed.is_empty() {
        request += &format!(
            "\n## Changed since the plan\n\nThe build changed these files after this task was \
             planned, so the task may describe code as it was:\n\n- {}\n\nInspect the current \
             state of these files first (use diffs selectively only if you need to see what \
             changed since the plan), trace the scope in the code as it is now, and say in the \
             outline what no longer matches the task.\n",
            changed.join("\n- ")
        );
    }
    if let Some(gap) = gap {
        request += &format!(
            "\n## What the outline misses\n\n{gap}\n\nCheck it in the code, where some changes of \
             the task may already be, then write the whole outline again. List all the files of \
             the task, also those already changed: any other change will have to be undone. If \
             the task does not need what is asked, say so in the outline.\n"
        );
    }
    request
}

/// What `PenTrace` has to expect, when it works before its turn.
pub fn describe_tasks_before(before: &[BacklogTask]) -> String {
    if before.is_empty() {
        return String::new();
    }
    let mut text = "\n## Done before this task\n\nThese tasks are being written while you trace, \
                    some perhaps in the files that you read. They are finished when yours starts, \
                    so trace it as it will be then: count on what they add, and leave their work \
                    out of the outline. What they change is given to you later, so describe the \
                    code that you find, without waiting for them or guessing their lines.\n\n"
        .to_string();
    for task in before {
        text += &build_task_context(task)
            .replace("\n## ", "\n### ")
            .replacen("## ", "### ", 1);
        text.push('\n');
    }
    text
}

/// Same as [`describe_request`], plus what earlier outlines said that still holds.
pub fn describe_request_with_cache(
    dir: &Path,
    project: &Path,
    task: &BacklogTask,
    changed: &[String],
) -> String {
    describe_request(task, changed)
        + &crate::infra::harness::agents::trace_notes::describe_notes(dir, project, task)
}

/// The files of `write_outline`, as Git names them.
fn outlined_files(project: &Path, arguments: &Value) -> Result<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    for (key, must_exist) in [("files", true), ("new_files", false)] {
        for file in arguments[key].as_array().into_iter().flatten() {
            let file = file.as_str().unwrap_or_default();
            let name = relative_name(file)?;
            if must_exist && !project.join(&name).is_file() && !is_committed(&name) {
                bail!("`{file}` is not an existing file. Files to create go in `new_files`");
            }
            files.insert(name);
        }
    }
    Ok(files)
}

pub fn eval_write_outline(dir: &Path, project: &Path, arguments: &Value) -> Result<Value> {
    let text = |key: &str| arguments[key].as_str().unwrap_or_default().trim();
    let flag = |key: &str| arguments[key].as_bool().unwrap_or_default();
    let (task_id, body) = (text("task_id"), text("body"));
    let (already_done, keeps) = (flag("already_done"), flag("keep_previous"));
    if body.is_empty() && !keeps {
        bail!("`write_outline` requires a non-empty `body`");
    }
    if already_done && keeps {
        bail!("With `already_done`, write the whole outline: leave `keep_previous` out");
    }
    let task = read_task(dir, task_id)?;
    let status = task.status();
    if status.is_closed() {
        bail!("{task_id} is already {}", status.as_str());
    }
    let mut files = outlined_files(project, arguments)?;
    if files.is_empty() && !already_done && !keeps {
        bail!(
            "`write_outline` requires the files to change in `files`, or in `new_files`. If the \
             code already does all that the task asks, set `already_done`"
        );
    }
    if already_done && !files.is_empty() {
        bail!("With `already_done`, there is no file to change: leave `files` empty");
    }
    let mut handoff = parse_handoff(project, arguments)?;
    let mut body = body.to_string();
    if keeps {
        let kept = outline_to_keep(dir, project, &task)?;
        let amended = amend(kept, &mut files, handoff, &body);
        (body, handoff) = (amended.body, amended.handoff);
    }
    // The code may have changed since it started.
    let (commit, scope_commit) = match task.run.tracing {
        Some(tracing) => (tracing.commit, tracing.scope_commit),
        None => (head_commit(), String::new()),
    };
    let outline = Outline {
        blobs: snapshot_blobs(project, &files, &handoff, &body),
        files: files.into_iter().collect(),
        body,
        handoff,
        already_done,
        commit,
        scope_commit,
    };
    remember_anchors(dir, project, task_id, &outline);
    // Also when it is already done: the evidence is code that stays as it is.
    crate::infra::harness::agents::trace_notes::remember_outline(dir, project, &outline.body);
    save_outline(dir, task_id, outline)?;
    attempts::close_scope_gap(task_id);
    Ok(json!({"task_id": task_id, "status": "written"}))
}

/// As Git names it, so that both can be compared.
fn relative_name(file: &str) -> Result<String> {
    let mut parts = vec![];
    for part in Path::new(file.trim()).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(v) => parts.push(v.to_string_lossy()),
            _ => bail!("`{file}` must be a path inside the project, from its root"),
        }
    }
    if parts.is_empty() {
        bail!("A file has an empty name");
    }
    Ok(parts.join("/"))
}

/// The developer may have deleted it, when the outline is written again.
fn is_committed(name: &str) -> bool {
    let kind = git(&["cat-file", "-t", &format!("HEAD:./{name}")]);
    matches!(kind, Ok((true, kind, _)) if kind.trim() == "blob")
}

/// The files changed from `from` to `to`, such as since a deliverable was planned. Empty
/// when either is unknown.
pub fn changed_between(from: &str, to: &str) -> Vec<String> {
    if from.is_empty() || to.is_empty() || from == to {
        return vec![];
    }
    match git(&["diff", "--name-only", &format!("{from}..{to}")]) {
        Ok((true, files, _)) => files.lines().map(str::to_string).collect(),
        _ => vec![],
    }
}

/// The files that the task changed and its outline does not list.
pub fn changes_outside(task: &BacklogTask) -> Result<Vec<String>> {
    let Some(outline) = task
        .run
        .outline
        .as_ref()
        .filter(|v| !v.scope_base().is_empty())
    else {
        return Ok(vec![]);
    };
    // Since the outline (advanced past verified harness commits), in case the developer commits.
    let mut outside = changed_since(outline.scope_base())?;
    outside.retain(|v| !is_always_in_scope(v) && !outline.files.contains(v));
    Ok(outside.into_iter().collect())
}

/// Why the task cannot be done yet, if it changed files that its outline does not list.
pub fn check_scope(task: &BacklogTask) -> Result<Option<Value>> {
    let outside = changes_outside(task)?;
    Ok((!outside.is_empty()).then(|| {
        json!({
            "error": format!(
                "{} is not done: these files are changed but not in its outline: {}. Either:\n\
                 - revert those edits with your file tools, then report `done` again;\n\
                 - or report `blocked` with `missing_scope` naming exactly those files, so PenTrace adds them to the outline.",
                task.id,
                outside.join(", ")
            ),
            "outside_outline": outside,
        })
    }))
}

/// Closes a task that its outline says is already done, if its success command agrees.
/// Otherwise returns `None`, and the task needs an agent: `_outliner` again if the command
/// fails, as the outline has then a gap.
pub async fn close_if_already_done(
    settings: &Settings,
    dir: &Path,
    task: &BacklogTask,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<String>> {
    let is_claimed = task.run.outline.as_ref().is_some_and(|v| v.already_done);
    // What an earlier attempt left must be reported by the one who wrote it.
    if !is_claimed || !changes_outside(task)?.is_empty() {
        return Ok(None);
    }
    let project = std::env::current_dir()?;
    // Without a command to run, nothing confirms it.
    let result = {
        let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
        run_success_command(settings, &project, task, abort_signal).await?
    };
    let Some(result) = result else {
        return Ok(None);
    };
    let command = task.success_command();
    if result["exit_code"] != 0 {
        let gap = format!(
            "It says that the task is already done, but its success command `{command}` fails:\n\n{}",
            result["output"].as_str().unwrap_or_default().trim()
        );
        attempts::report_scope_gap(&task.id, &gap);
        return Ok(None);
    }
    mark_task_done(dir, &task.id)?;
    attempts::forget_task(&task.id);
    Ok(Some(format!(
        "{} was already done: there is nothing to change, and `{command}` passes.",
        task.id
    )))
}

/// Closes a `validation_only` task without calling `_outliner` or `_dev` when the worktree is
/// clean, `HEAD` is unchanged, and its success command passes without modifying the repository.
/// If the command fails or mutates the repository, records the failure so `_outliner` (or `_dev`
/// when `outline_gaps` is exhausted) sees the exact reason.
pub async fn close_if_validation_only(
    settings: &Settings,
    dir: &Path,
    project: &Path,
    task: &BacklogTask,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<String>> {
    if !task.validation_only
        || attempts::scope_gap(&task.id).is_some()
        || task.success_command().is_empty()
    {
        return Ok(None);
    }
    let command = task.success_command();
    let record_problem = |gap: String| {
        if !attempts::report_scope_gap(&task.id, &gap) {
            attempts::record_failure(&task.id, &gap);
        }
    };
    let (result, after_clean, head_unchanged) = {
        let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
        match git_in_folder(project, &["status", "--porcelain"]) {
            Ok((true, status)) if status.trim().is_empty() => {}
            _ => return Ok(None),
        }
        let head_before = match git_in_folder(project, &["rev-parse", "HEAD"]) {
            Ok((true, head)) => head.trim().to_string(),
            _ => return Ok(None),
        };
        let Some(result) = run_success_command(settings, project, task, abort_signal).await? else {
            return Ok(None);
        };
        let after_clean = matches!(
            git_in_folder(project, &["status", "--porcelain"]),
            Ok((true, status)) if status.trim().is_empty()
        );
        let head_unchanged = matches!(
            git_in_folder(project, &["rev-parse", "HEAD"]),
            Ok((true, head)) if head.trim() == head_before
        );
        (result, after_clean, head_unchanged)
    };
    if result["exit_code"] != 0 {
        let gap = format!(
            "This task is validation-only, and its success command `{command}` fails:\n\n{}",
            result["output"].as_str().unwrap_or_default().trim()
        );
        record_problem(gap);
        return Ok(None);
    }
    if !after_clean || !head_unchanged {
        let gap = format!(
            "This task is validation-only, but its success command `{command}` modified the worktree or HEAD while running."
        );
        record_problem(gap);
        return Ok(None);
    }
    mark_task_done(dir, &task.id)?;
    attempts::forget_task(&task.id);
    Ok(Some(format!(
        "{} is validation-only: `{command}` passes without calling PenTrace or PenDev.",
        task.id
    )))
}

#[cfg(test)]
mod tests {
    use super::{
        changes_outside, describe_request, describe_request_with_cache, eval_write_outline,
        has_usable_outline, is_outlined, is_outlined_in,
    };
    use crate::infra::harness::board::attempts;
    use crate::infra::harness::board::backlog::{
        BacklogTask, build_task_context, read_task, save_tasks,
    };
    use crate::infra::harness::test_support::CWD_TEST_LOCK;
    use crate::infra::sys::git;

    use serde_json::json;

    use std::path::PathBuf;
    use std::{env, fs};

    struct Project {
        base: PathBuf,
        previous: PathBuf,
    }

    impl Project {
        /// `task_id` is unique to the test, as gaps belong to the whole process.
        fn new(task_id: &str) -> Self {
            let name = format!("penpen-outline-{task_id}-{}", std::process::id());
            let base = env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(base.join("repo/src")).unwrap();
            let previous = env::current_dir().unwrap();
            env::set_current_dir(base.join("repo")).unwrap();
            let project = Self { base, previous };
            fs::write("src/a.rs", "a").unwrap();
            fs::write("src/b.rs", "b").unwrap();
            git(&["init"]).unwrap();
            git(&["config", "user.email", "test@example.com"]).unwrap();
            git(&["config", "user.name", "Test"]).unwrap();
            project.commit();
            let task = json!({"id": task_id, "title": "t"});
            save_tasks(&project.base, &[serde_json::from_value(task).unwrap()]).unwrap();
            project
        }

        #[expect(
            clippy::unused_self,
            reason = "ties commit to a live Project whose Drop restores cwd"
        )]
        fn commit(&self) {
            git(&["add", "-A"]).unwrap();
            assert!(git(&["commit", "-m", "x"]).unwrap().0);
        }

        fn write(&self, arguments: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            eval_write_outline(&self.base, &self.base.join("repo"), &arguments)
        }

        fn task(&self, id: &str) -> BacklogTask {
            read_task(&self.base, id).unwrap()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = env::set_current_dir(&self.previous);
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn an_outline_lasts_until_the_code_or_the_scope_changes() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9101";
        let project = Project::new(id);
        assert!(!is_outlined(&project.task(id)));
        let outline = json!({"task_id": id, "files": ["./src/a.rs"], "body": "change `a`"});
        project.write(outline.clone()).unwrap();
        let task = project.task(id);
        assert!(is_outlined(&task));
        assert!(build_task_context(&task).contains("change `a`"));

        attempts::report_scope_gap(id, "src/b.rs too");
        assert!(!is_outlined(&task));
        let request = describe_request(&task, &[]);
        assert!(request.contains("src/b.rs too") && request.contains("change `a`"));
        project.write(outline).unwrap();
        assert!(is_outlined(&project.task(id)));

        fs::write("src/b.rs", "other task").unwrap();
        project.commit();
        assert!(!is_outlined(&project.task(id)));
        assert!(!describe_request(&project.task(id), &[]).contains("change `a`"));
        let changed = ["src/cart.rs".to_string()];
        let request = describe_request(&project.task(id), &changed);
        assert!(request.contains("Changed since the plan") && request.contains("src/cart.rs"));
        attempts::forget_task(id);
    }

    #[test]
    fn has_usable_outline_reuses_outline_after_failed_attempt_until_scope_gap() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9106";
        let project = Project::new(id);
        let repo = project.base.join("repo");
        project
            .write(json!({"task_id": id, "files": ["src/a.rs"], "body": "change `a`"}))
            .unwrap();
        let task = project.task(id);
        assert!(has_usable_outline(&repo, &task));

        // Editing and committing invalidates a fresh task's outline.
        fs::write("src/a.rs", "edited by PenDev").unwrap();
        project.commit();
        assert!(!is_outlined_in(&repo, &task));
        assert!(!has_usable_outline(&repo, &task));

        // After a failed attempt (e.g., reopened async oracle failure), reuse the existing outline.
        attempts::record_failure(id, "exit_code=101");
        assert!(has_usable_outline(&repo, &task));

        // A missing_scope gap forces PenTrace to run again even on retry.
        attempts::report_scope_gap(id, "src/b.rs missing");
        assert!(!has_usable_outline(&repo, &task));

        // An `already_done` outline (no files) is never reused on retry.
        project
            .write(json!({
                "task_id": id,
                "files": [],
                "already_done": true,
                "body": "already implemented",
            }))
            .unwrap();
        let already_done = project.task(id);
        fs::write("src/a.rs", "changed again").unwrap();
        project.commit();
        assert!(!has_usable_outline(&repo, &already_done));
        attempts::forget_task(id);
    }

    #[test]
    fn outline_cache_reuses_unchanged_files_and_invalidates_changed_ones() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9104";
        let id2 = "T-9105";
        let project = Project::new(id);
        let t1 = serde_json::from_value(json!({"id": id, "title": "t"})).unwrap();
        let t2 = serde_json::from_value(json!({
            "id": id2,
            "title": "Follow-up in src/a.rs and src/b.rs",
        }))
        .unwrap();
        save_tasks(&project.base, &[t1, t2]).unwrap();

        project
            .write(json!({
                "task_id": id,
                "files": ["src/a.rs", "src/b.rs"],
                "body": "- src/a.rs:1-1 fn alpha()\n- src/b.rs:1-1 fn beta()\n",
            }))
            .unwrap();

        let repo = project.base.join("repo");
        let task2 = project.task(id2);
        let req = describe_request_with_cache(&project.base, &repo, &task2, &[]);
        assert!(req.contains("Cached file notes"), "req: {req}");
        assert!(req.contains("### `src/a.rs`\n- 1: a"), "req: {req}");
        assert!(req.contains("### `src/b.rs`\n- 1: b"), "req: {req}");

        // Modifying src/b.rs drops its note while that of src/a.rs stays.
        fs::write("src/b.rs", "b modified").unwrap();
        let req_after = describe_request_with_cache(&project.base, &repo, &task2, &[]);
        assert!(req_after.contains("### `src/a.rs`"), "req: {req_after}");
        assert!(!req_after.contains("### `src/b.rs`"), "req: {req_after}");

        let index = crate::infra::harness::agents::trace_notes::eval_read_trace(
            &project.base,
            &repo,
            &json!({"list_only": true}),
        )
        .unwrap();
        assert_eq!(index["count"], 2);
        let stale_trace = crate::infra::harness::agents::trace_notes::eval_read_trace(
            &project.base,
            &repo,
            &json!({"file": "src/b.rs"}),
        )
        .unwrap();
        assert_eq!(stale_trace["status"], "stale");
        assert_eq!(stale_trace["places"], json!([]));
        let fresh_trace = crate::infra::harness::agents::trace_notes::eval_read_trace(
            &project.base,
            &repo,
            &json!({"file": "src/a.rs"}),
        )
        .unwrap();
        assert_eq!(fresh_trace["status"], "fresh");
        let missing = crate::infra::harness::agents::trace_notes::eval_read_trace(
            &project.base,
            &repo,
            &json!({"file": "src/nope.rs"}),
        )
        .unwrap();
        assert_eq!(missing["status"], "not_traced_yet");

        // A file listed in `files` but absent from `body` must not inherit another file's note.
        let id3 = "T-9106";
        let t1 = serde_json::from_value(json!({"id": id, "title": "t"})).unwrap();
        let t2 = serde_json::from_value(json!({
            "id": id2,
            "title": "Follow-up in src/a.rs and src/b.rs",
        }))
        .unwrap();
        let t3 = serde_json::from_value(json!({
            "id": id3,
            "title": "Check src/b.rs only",
        }))
        .unwrap();
        save_tasks(&project.base, &[t1, t2, t3]).unwrap();
        fs::write("src/b.rs", "b fresh").unwrap();
        project.commit();
        let _ = fs::remove_file(project.base.join("traces/index.json"));
        project
            .write(json!({
                "task_id": id3,
                "files": ["src/a.rs", "src/b.rs"],
                "body": "- src/a.rs:1-1 fn alpha_only()\n",
            }))
            .unwrap();
        let req_unmentioned =
            describe_request_with_cache(&project.base, &repo, &project.task(id2), &[]);
        assert!(
            req_unmentioned.contains("### `src/a.rs`"),
            "req: {req_unmentioned}"
        );
        assert!(
            !req_unmentioned.contains("### `src/b.rs`"),
            "unmentioned src/b.rs must not be cached: {req_unmentioned}"
        );
        attempts::forget_task(id);
        attempts::forget_task(id2);
        attempts::forget_task(id3);
    }

    #[test]
    fn an_outline_lists_real_files_of_the_project() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9102";
        let project = Project::new(id);
        for (files, new_files, expected) in [
            (json!(["src/typo.rs"]), json!([]), "not an existing file"),
            (json!(["src"]), json!([]), "not an existing file"),
            (json!(["../backlog.toml"]), json!([]), "inside the project"),
            (json!([]), json!(["/etc/new"]), "inside the project"),
            (json!([]), json!([]), "requires the files"),
            (json!(["src/a.rs"]), json!([]), "no file to change"),
        ] {
            let arguments = json!({
                "task_id": id, "files": files, "new_files": new_files, "body": "x",
                "already_done": expected == "no file to change",
            });
            let error = project.write(arguments).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        assert!(project.task(id).run.outline.is_none());
        // One that the developer deleted is still part of the task.
        fs::remove_file("src/b.rs").unwrap();
        let arguments = json!({"task_id": id, "files": ["src/b.rs"], "body": "x"});
        project.write(arguments).unwrap();
        assert!(changes_outside(&project.task(id)).unwrap().is_empty());
    }

    #[test]
    fn changes_outside_the_outline_are_found() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9103";
        let project = Project::new(id);
        assert!(changes_outside(&project.task(id)).unwrap().is_empty());
        project
            .write(json!({
                "task_id": id, "files": ["src/a.rs"], "new_files": ["src/new.rs"], "body": "x",
            }))
            .unwrap();
        for file in ["src/a.rs", "src/new.rs", ".gitignore", "Cargo.lock"] {
            fs::write(file, "changed").unwrap();
        }
        assert!(changes_outside(&project.task(id)).unwrap().is_empty());
        fs::write("src/b.rs", "changed").unwrap();
        // Committing does not hide it.
        project.commit();
        fs::write("src/other.rs", "new").unwrap();
        let outside = changes_outside(&project.task(id)).unwrap();
        assert_eq!(outside, ["src/b.rs", "src/other.rs"]);
    }

    #[test]
    fn advance_outline_commits_skips_harness_commits_but_keeps_unverified_ones() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-advance";
        let project = Project::new(id);
        project
            .write(json!({
                "task_id": id, "files": ["src/a.rs"], "body": "x",
            }))
            .unwrap();
        let base = crate::infra::harness::workspace::git::head_commit();

        // Verified sibling commit: advancing base -> sibling ignores it in changes_outside.
        fs::write("src/sibling.rs", "sibling").unwrap();
        project.commit();
        let sibling = crate::infra::harness::workspace::git::head_commit();
        assert_eq!(
            changes_outside(&project.task(id)).unwrap(),
            ["src/sibling.rs"]
        );

        crate::infra::harness::board::run::advance_outline_commits(&project.base, &base, &sibling)
            .unwrap();
        let updated = project.task(id).run.outline.unwrap();
        assert_eq!(updated.commit, base);
        assert_eq!(updated.scope_commit, sibling);
        assert!(changes_outside(&project.task(id)).unwrap().is_empty());

        // Edits inside T-advance's outline pass; uncommitted edits outside are still caught.
        fs::write("src/a.rs", "fixed").unwrap();
        assert!(changes_outside(&project.task(id)).unwrap().is_empty());

        // Unverified commit bypassing advance_outline_commits: even a later verified commit
        // must not advance this outline past the unverified commit.
        fs::write("src/extra.rs", "stray").unwrap();
        project.commit();
        let stray = crate::infra::harness::workspace::git::head_commit();
        fs::write("src/later.rs", "later").unwrap();
        project.commit();
        let later = crate::infra::harness::workspace::git::head_commit();

        crate::infra::harness::board::run::advance_outline_commits(&project.base, &stray, &later)
            .unwrap();
        // Skipping an intervening commit (sibling -> later) must also be ignored.
        crate::infra::harness::board::run::advance_outline_commits(&project.base, &sibling, &later)
            .unwrap();
        assert_eq!(project.task(id).run.outline.unwrap().scope_commit, sibling);
        assert_eq!(
            changes_outside(&project.task(id)).unwrap(),
            ["src/extra.rs", "src/later.rs"]
        );
    }

    #[test]
    fn validation_only_closes_when_clean_and_oracle_passes_else_reports_gap() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let settings = super::Settings::default();
        settings.harness.write().test_commands = vec!["true".into(), "false".into()];

        let id = "T-9104";
        let project = Project::new(id);
        let repo = project.base.join("repo");

        // Regular task is never bypassed.
        let regular = project.task(id);
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &regular,
                None,
            ))
            .unwrap();
        assert!(out.is_none());

        // Validation-only with failing oracle records a scope gap and falls through to outliner.
        let mut failing = regular.clone();
        failing.plan.validation_only = true;
        failing.plan.oracle = "false".into();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &failing,
                None,
            ))
            .unwrap();
        assert!(out.is_none());
        let gap = attempts::scope_gap(id).unwrap();
        assert!(
            gap.contains("validation-only") && gap.contains("false"),
            "{gap}"
        );

        // Clear gap, dirty tree -> bypassed check skips closing.
        attempts::forget_task(id);
        fs::write(repo.join("src/a.rs"), "dirty").unwrap();
        let mut passing = failing;
        passing.plan.oracle = "true".into();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &passing,
                None,
            ))
            .unwrap();
        assert!(out.is_none());
        assert_ne!(
            project.task(id).status(),
            crate::infra::harness::board::run::TaskStatus::Done
        );

        // Clean tree + passing oracle -> closes immediately without outline.
        fs::write(repo.join("src/a.rs"), "a").unwrap();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &passing,
                None,
            ))
            .unwrap()
            .unwrap();
        assert!(out.contains(id) && out.contains("validation-only"), "{out}");
        assert_eq!(
            project.task(id).status(),
            crate::infra::harness::board::run::TaskStatus::Done
        );
        attempts::forget_task(id);
    }

    #[test]
    fn validation_only_rejects_mutating_oracle_and_records_failure_when_gap_budget_exhausted() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let settings = super::Settings::default();
        settings.harness.write().test_commands = vec!["git".into(), "false".into(), "sh".into()];

        let id = "T-9105";
        let project = Project::new(id);
        let repo = project.base.join("repo");

        // Oracle exits 0 but mutates a tracked file -> must NOT close the task.
        let mut mutating = project.task(id);
        mutating.plan.validation_only = true;
        mutating.plan.oracle = "sh -c 'echo dirty > src/a.rs'".into();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &mutating,
                None,
            ))
            .unwrap();
        assert!(out.is_none());
        assert_ne!(
            project.task(id).status(),
            crate::infra::harness::board::run::TaskStatus::Done
        );
        let gap = attempts::scope_gap(id).unwrap();
        assert!(gap.contains("modified the worktree"), "{gap}");

        // Restore tree and exhaust gap budget so report_scope_gap returns false.
        attempts::forget_task(id);
        fs::write(repo.join("src/a.rs"), "a").unwrap();
        let prev_limits = attempts::limits();
        let mut tight = prev_limits;
        tight.outline_gaps = 1;
        attempts::use_limits(&tight);
        assert!(attempts::report_scope_gap(id, "prior gap"));
        attempts::close_scope_gap(id);

        let mut failing = project.task(id);
        failing.plan.validation_only = true;
        failing.plan.oracle = "false".into();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &failing,
                None,
            ))
            .unwrap();
        attempts::use_limits(&prev_limits);
        assert!(out.is_none());
        assert!(attempts::scope_gap(id).is_none());
        let failures = attempts::describe_failures(id);
        assert!(
            failures.contains("validation-only") && failures.contains("false"),
            "{failures}"
        );
        attempts::forget_task(id);
    }
}
