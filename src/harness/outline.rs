//! The outline of a task: where the code has to change, and what it affects. `%outliner%`
//! writes it just before the task starts, as the previous ones have changed the code.
use crate::harness::attempts;
use crate::harness::backlog::{
    BacklogStatus, BacklogTask, build_task_context, read_task, save_outline,
};
use crate::utils::git;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::collections::BTreeSet;
use std::path::{Component, Path};

/// Agents are asked to keep it up to date, whatever the task.
const ALWAYS_IN_SCOPE: &str = ".gitignore";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    /// What the task may change or create, from the project root.
    pub files: Vec<String>,
    pub body: String,
    /// The code it describes.
    #[serde(default)]
    pub commit: String,
}

/// Whether the task can start with the outline it has.
pub fn is_outlined(task: &BacklogTask) -> bool {
    let is_current = |v: &Outline| v.commit == head_commit();
    attempts::scope_gap(&task.id).is_none() && task.outline.as_ref().is_some_and(is_current)
}

/// What `%outliner%` is asked.
pub fn describe_request(task: &BacklogTask) -> String {
    let mut task = task.clone();
    let gap = attempts::scope_gap(&task.id);
    if gap.is_none() {
        // It describes code that has changed since.
        task.outline = None;
    }
    let mut request = format!(
        "Trace the scope of this task in the current code, and record it with `write_outline`.\n\n{}",
        build_task_context(&task)
    );
    if let Some(gap) = gap {
        request += &format!(
            "\n## What the outline misses\n\nThe developer stopped, and some of its changes may \
             already be in the code. It says:\n\n{gap}\n\nCheck it in the code, then write the \
             whole outline again. If the task does not need it, say so in the outline.\n"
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
    if read_task(dir, task_id)?.status == BacklogStatus::Done {
        bail!("{task_id} is already done");
    }
    let mut files = BTreeSet::new();
    for (key, must_exist) in [("files", true), ("new_files", false)] {
        for file in arguments[key].as_array().into_iter().flatten() {
            let file = file.as_str().unwrap_or_default();
            let name = relative_name(file)?;
            if must_exist && !project.join(&name).is_file() {
                bail!("`{file}` is not an existing file. Files to create go in `new_files`");
            }
            files.insert(name);
        }
    }
    if files.is_empty() {
        bail!("`write_outline` requires the files to change in `files`, or in `new_files`");
    }
    let outline = Outline {
        files: files.into_iter().collect(),
        body: body.to_string(),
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

fn head_commit() -> String {
    match git(&["rev-parse", "-q", "--verify", "HEAD"]) {
        Ok((true, commit, _)) => commit.trim().to_string(),
        _ => String::new(),
    }
}

/// The files that the task changed and its outline does not list.
pub fn changes_outside(task: &BacklogTask) -> Result<Vec<String>> {
    let Some(outline) = task.outline.as_ref().filter(|v| !v.commit.is_empty()) else {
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
            !v.is_empty() && *v != ALWAYS_IN_SCOPE && !outline.files.iter().any(|file| file == v)
        };
        outside.extend(files.split('\0').filter(is_outside).map(str::to_string));
    }
    Ok(outside.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::{changes_outside, describe_request, eval_write_outline, is_outlined};
    use crate::harness::CWD_TEST_LOCK;
    use crate::harness::attempts;
    use crate::harness::backlog::{BacklogTask, build_task_context, read_task, save_backlog};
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
            let task = json!({"id": task_id, "title": "t", "status": "pending"});
            save_backlog(&project.base, &[serde_json::from_value(task).unwrap()]).unwrap();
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
        let request = describe_request(&task);
        assert!(request.contains("src/b.rs too") && request.contains("change `a`"));
        project.write(outline).unwrap();
        assert!(is_outlined(&project.task(id)));

        fs::write("src/b.rs", "other task").unwrap();
        project.commit();
        assert!(!is_outlined(&project.task(id)));
        assert!(!describe_request(&project.task(id)).contains("change `a`"));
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
        ] {
            let arguments =
                json!({"task_id": id, "files": files, "new_files": new_files, "body": "x"});
            let error = project.write(arguments).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        assert!(project.task(id).outline.is_none());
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
        for file in ["src/a.rs", "src/new.rs", ".gitignore"] {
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
