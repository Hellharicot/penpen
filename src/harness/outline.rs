//! The outline of a task: where the code has to change, and what it affects. `_outliner`
//! writes it just before the task starts, as the previous ones have changed the code.
use crate::config::settings::Settings;
use crate::harness::attempts;
use crate::harness::backlog::{BacklogTask, build_task_context, mark_task_done, read_task};
use crate::harness::oracle::run_success_command;
use crate::harness::run::save_outline;
use crate::utils::{AbortSignal, git};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::collections::BTreeSet;
use std::path::{Component, Path};

/// Agents are asked to keep `.gitignore` up to date, and tools write the others.
const ALWAYS_IN_SCOPE: [&str; 12] = [
    ".gitignore",
    "Cargo.lock",
    "Gemfile.lock",
    "bun.lock",
    "composer.lock",
    "flake.lock",
    "go.sum",
    "package-lock.json",
    "pnpm-lock.yaml",
    "poetry.lock",
    "uv.lock",
    "yarn.lock",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    /// What the task may change or create, from the project root.
    pub files: Vec<String>,
    pub body: String,
    /// The code already does what the task asks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_done: bool,
    /// The code it describes.
    #[serde(default)]
    pub commit: String,
}

/// Whether the task can start with the outline it has.
pub fn is_outlined(task: &BacklogTask) -> bool {
    let is_current = |v: &Outline| v.commit == head_commit();
    attempts::scope_gap(&task.id).is_none() && task.run.outline.as_ref().is_some_and(is_current)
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
             planned, so the task may describe code as it was:\n\n- {}\n\nTrace the scope in \
             the code as it is now, and say in the outline what no longer matches the task.\n",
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

pub fn eval_write_outline(dir: &Path, project: &Path, arguments: &Value) -> Result<Value> {
    let text = |key: &str| arguments[key].as_str().unwrap_or_default().trim();
    let (task_id, body) = (text("task_id"), text("body"));
    if body.is_empty() {
        bail!("`write_outline` requires a non-empty `body`");
    }
    let status = read_task(dir, task_id)?.status();
    if status.is_closed() {
        bail!("{task_id} is already {}", status.as_str());
    }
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
    let already_done = arguments["already_done"].as_bool().unwrap_or_default();
    if files.is_empty() && !already_done {
        bail!(
            "`write_outline` requires the files to change in `files`, or in `new_files`. If the \
             code already does all that the task asks, set `already_done`"
        );
    }
    if already_done && !files.is_empty() {
        bail!("With `already_done`, there is no file to change: leave `files` empty");
    }
    let outline = Outline {
        files: files.into_iter().collect(),
        body: body.to_string(),
        already_done,
        commit: head_commit(),
    };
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

pub fn is_always_in_scope(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or_default();
    ALWAYS_IN_SCOPE.contains(&name)
}

pub fn head_commit() -> String {
    match git(&["rev-parse", "-q", "--verify", "HEAD"]) {
        Ok((true, commit, _)) => commit.trim().to_string(),
        _ => String::new(),
    }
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
    let Some(outline) = task.run.outline.as_ref().filter(|v| !v.commit.is_empty()) else {
        return Ok(vec![]);
    };
    let changed = [
        // Since the outline, in case the developer commits.
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--relative",
            "-z",
            &outline.commit,
        ][..],
        &["ls-files", "--others", "--exclude-standard", "-z"],
    ];
    let mut outside = BTreeSet::new();
    for args in changed {
        let (ok, files, stderr) = git(args)?;
        if !ok {
            bail!("`git {}` failed: {}", args[0], stderr.trim());
        }
        let is_outside = |v: &&str| {
            !v.is_empty() && !is_always_in_scope(v) && !outline.files.iter().any(|file| file == v)
        };
        outside.extend(files.split('\0').filter(is_outside).map(str::to_string));
    }
    Ok(outside.into_iter().collect())
}

/// Why the task cannot be done yet, if it changed files that its outline does not list.
pub fn check_scope(task: &BacklogTask) -> Result<Option<Value>> {
    let outside = changes_outside(task)?;
    Ok((!outside.is_empty()).then(|| {
        json!({
            "error": format!(
                "{} is not done: these files are changed but not in its outline: {}. Either:\n\
                 - undo them with `run_write`: `git checkout -- <those files>`, then report `done` again;\n\
                 - or report `blocked` with `missing_scope` naming exactly those files, so _outliner adds them to the outline.",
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
        let _worktree = crate::harness::lock::WORKTREE.lock().await;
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

#[cfg(test)]
mod tests {
    use super::{changes_outside, describe_request, eval_write_outline, is_outlined};
    use crate::harness::CWD_TEST_LOCK;
    use crate::harness::attempts;
    use crate::harness::backlog::{BacklogTask, build_task_context, read_task, save_tasks};
    use crate::utils::git;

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
    fn an_outline_lists_real_files_of_the_project() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9102";
        let project = Project::new(id);
        for (files, new_files, expected) in [
            (json!(["src/typo.rs"]), json!([]), "not an existing file"),
            (json!(["src"]), json!([]), "not an existing file"),
            (json!(["../backlog.yaml"]), json!([]), "inside the project"),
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
}
