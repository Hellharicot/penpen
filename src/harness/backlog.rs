//! Dedicated `backlog.yaml` backlog: the atomic tasks `T-x` live in
//! `backlog.yaml`, at the root of the harness directory (next to
//! `state.yaml`).
//!
//! - [`BacklogTask`]: entry `{id, title, description, oracle, status:
//!   pending|done|blocked, depends_on, covers, notes, history, review}`;
//! - the SHA-256 checksum of `backlog.yaml` is recorded in `state.yaml`
//!   (checked by `verify_blackboard_integrity`);
//! - `backlog.yaml` is archived/reloaded with the rest of the blackboard.
//!
//! No function in this module makes a real LLM call.

use crate::harness::state::record_checksum;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{create_dir_all, read_to_string, write};
use std::path::Path;

/// Name of the backlog file at the root of the harness directory.
pub const BACKLOG_FILE: &str = "backlog.yaml";

/// Status of a backlog task (`pending|done|blocked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BacklogStatus {
    #[serde(rename = "pending")]
    Pending,
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "blocked")]
    Blocked,
}

impl BacklogStatus {
    #[allow(dead_code)]
    pub fn as_str(&self) -> &'static str {
        match self {
            BacklogStatus::Pending => "pending",
            BacklogStatus::Done => "done",
            BacklogStatus::Blocked => "blocked",
        }
    }

    #[allow(dead_code)]
    pub fn parse(v: &str) -> Result<BacklogStatus> {
        match v {
            "pending" => Ok(BacklogStatus::Pending),
            "done" => Ok(BacklogStatus::Done),
            "blocked" => Ok(BacklogStatus::Blocked),
            other => {
                bail!("Invalid backlog task status `{other}` (expected pending | done | blocked)")
            }
        }
    }
}

/// An atomic backlog task (`backlog.yaml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklogTask {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub oracle: String,
    pub status: BacklogStatus,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// `OBJ-x` objectives of `specs.yaml` covered by this task.
    #[serde(default)]
    pub covers: Vec<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub history: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

/// Root envelope of `backlog.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Backlog {
    #[serde(default)]
    pub tasks: Vec<BacklogTask>,
}

/// Path of `backlog.yaml` in the harness directory `dir`.
pub fn backlog_path(dir: &Path) -> std::path::PathBuf {
    dir.join(BACKLOG_FILE)
}

/// Loads the backlog from `backlog.yaml`.
pub fn load_backlog(dir: &Path) -> Result<Vec<BacklogTask>> {
    let path = backlog_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let backlog: Backlog = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(backlog.tasks)
}

/// Loads the backlog from `backlog.yaml` (alias of [`load_backlog`]).
pub fn load_backlog_no_migrate(dir: &Path) -> Result<Vec<BacklogTask>> {
    let path = backlog_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let backlog: Backlog = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(backlog.tasks)
}

/// Writes `backlog.yaml` (harness write) and records its checksum in
/// `state.yaml`.
pub fn save_backlog(dir: &Path, tasks: &[BacklogTask]) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let backlog = Backlog {
        tasks: tasks.to_vec(),
    };
    let text = serde_yaml_ng::to_string(&backlog).context("Unable to serialize `backlog.yaml`")?;
    let path = backlog_path(dir);
    write(&path, text).with_context(|| format!("Unable to write `{}`", path.display()))?;
    record_checksum(dir, BACKLOG_FILE)?;
    Ok(())
}

/// Creates `backlog.yaml` (template `tasks: []`) if it does not exist yet.
/// Returns `true` if the file was created.
pub fn ensure_backlog_file(dir: &Path) -> Result<bool> {
    let path = backlog_path(dir);
    if path.exists() {
        return Ok(false);
    }
    save_backlog(dir, &[])?;
    Ok(true)
}

/// `true` if all backlog tasks are `done` (at least one required).
pub fn all_tasks_done(dir: &Path) -> Result<bool> {
    let tasks = load_backlog(dir)?;
    Ok(!tasks.is_empty() && tasks.iter().all(|t| t.status == BacklogStatus::Done))
}

/// Next `pending` task whose `depends_on` are all `done`,
/// in backlog order.
pub fn next_pending_task(dir: &Path) -> Result<Option<BacklogTask>> {
    let tasks = load_backlog(dir)?;
    Ok(tasks
        .iter()
        .find(|t| {
            t.status == BacklogStatus::Pending
                && t.depends_on.iter().all(|dep| {
                    tasks
                        .iter()
                        .any(|o| o.id == *dep && o.status == BacklogStatus::Done)
                })
        })
        .cloned())
}

/// Adds a task to the backlog (`add_task`): auto id `T-N` (N = existing
/// max + 1, at least 1), fields `title`/`description`/`oracle`/`depends_on`/`covers`/`notes`.
/// Returns the assigned id. Harness write + checksum updated.
pub fn add_task(
    dir: &Path,
    title: &str,
    description: &str,
    oracle: &str,
    depends_on: &[String],
    covers: &[String],
    notes: &str,
) -> Result<String> {
    if title.trim().is_empty() {
        bail!("`add_task` requires a non-empty `title`");
    }
    let mut tasks = load_backlog(dir)?;
    let next = tasks
        .iter()
        .filter_map(|t| t.id.strip_prefix("T-").and_then(|r| r.parse::<u64>().ok()))
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("T-{next}");
    tasks.push(BacklogTask {
        id: id.clone(),
        title: title.to_string(),
        description: description.to_string(),
        oracle: oracle.to_string(),
        status: BacklogStatus::Pending,
        depends_on: depends_on.to_vec(),
        covers: covers.to_vec(),
        notes: notes.to_string(),
        history: Vec::new(),
        review: None,
    });
    save_backlog(dir, &tasks)?;
    Ok(id)
}

/// Updates a backlog task (`update_task`): changes `status`
/// (`pending|done|blocked`, with a `history` entry), `depends_on`, `review`,
/// `covers` (provided fields are replaced). Harness write + checksum updated.
pub fn update_task(
    dir: &Path,
    task_id: &str,
    status: Option<&str>,
    depends_on: Option<&[String]>,
    review: Option<&str>,
    covers: Option<&[String]>,
    notes: Option<&str>,
) -> Result<()> {
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.yaml`");
    };
    if let Some(s) = status {
        let status = BacklogStatus::parse(s)?;
        task.history.push(format!("status -> {}", status.as_str()));
        task.status = status;
    }
    if let Some(d) = depends_on {
        task.depends_on = d.to_vec();
    }
    if let Some(r) = review {
        if r.trim().is_empty() {
            bail!("`update_task` requires a non-empty `review`");
        }
        task.review = Some(r.to_string());
    }
    if let Some(c) = covers {
        task.covers = c.to_vec();
    }
    if let Some(n) = notes
        && !n.trim().is_empty()
    {
        task.notes = n.to_string();
    }
    save_backlog(dir, &tasks)
}

/// Removes a task from the backlog (`remove_task`). Forbidden if the task
/// is referenced in the `depends_on` of another task, or if its status
/// is `done` (locked). Harness write + checksum updated.
pub fn remove_task(dir: &Path, task_id: &str) -> Result<()> {
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.yaml`");
    };
    if task.status == BacklogStatus::Done {
        bail!("Task `{task_id}` locked: status `done`, removal forbidden");
    }
    if tasks
        .iter()
        .any(|t| t.id != task_id && t.depends_on.iter().any(|d| d == task_id))
    {
        bail!(
            "Task `{task_id}` referenced in the `depends_on` of another task, removal forbidden"
        );
    }
    tasks.retain(|t| t.id != task_id);
    save_backlog(dir, &tasks)
}

/// Reads a backlog task (`read_task`). Error if the id is unknown.
pub fn read_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    load_backlog(dir)?
        .into_iter()
        .find(|t| t.id == task_id)
        .ok_or_else(|| anyhow::anyhow!("Task `{task_id}` not found in `backlog.yaml`"))
}

/// Validates that a task can be dispatched to a sub-agent:
/// `task_id` must exist in `backlog.yaml`, be `pending` or `blocked`,
/// and all its `depends_on` must be `done`. Explicit error otherwise.
pub fn validate_dispatch_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    if task_id.trim().is_empty() {
        bail!("a non-empty `task_id` is required for delegation");
    }
    let tasks = load_backlog_no_migrate(dir)?;
    let Some(task) = tasks.iter().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.yaml`");
    };
    if task.status == BacklogStatus::Done {
        bail!("Task `{task_id}` already `done` — not dispatchable");
    }
    let unresolved: Vec<&str> = task
        .depends_on
        .iter()
        .filter(|dep| {
            !tasks
                .iter()
                .any(|o| o.id == **dep && o.status == BacklogStatus::Done)
        })
        .map(|s| s.as_str())
        .collect();
    if !unresolved.is_empty() {
        bail!(
            "Task `{task_id}` not dispatchable: unresolved dependencies ({})",
            unresolved.join(", ")
        );
    }
    Ok(task.clone())
}

/// Builds the context injected into the sub-agent for a task:
/// title, description, oracle, dependencies, notes, read from `backlog.yaml`.
pub fn build_task_context(task: &BacklogTask) -> String {
    let mut ctx = format!("## Task {}\n\n**Title**: {}\n", task.id, task.title);
    if !task.description.trim().is_empty() {
        ctx.push_str(&format!(
            "\n**Description**:\n{}\n",
            task.description.trim()
        ));
    }
    if !task.oracle.trim().is_empty() {
        ctx.push_str(&format!(
            "\n**Oracle (success criterion)**:\n{}\n",
            task.oracle.trim()
        ));
    }
    if !task.depends_on.is_empty() {
        ctx.push_str(&format!(
            "\n**Dependencies**: {}\n",
            task.depends_on.join(", ")
        ));
    }
    if !task.notes.trim().is_empty() {
        ctx.push_str(&format!("\n**Notes**:\n{}\n", task.notes.trim()));
    }
    ctx
}

/// Sets the task `task_id` to `done` in `backlog.yaml` (harness write,
/// checksum updated).
pub fn mark_task_done(dir: &Path, task_id: &str) -> Result<()> {
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.yaml`");
    };
    if task.status == BacklogStatus::Done {
        // Idempotent: already checked is not an error (the Phase 4 loop
        // calls `mark_task_done` after `report_task done`).
        return Ok(());
    }
    task.status = BacklogStatus::Done;
    save_backlog(dir, &tasks)
}

#[cfg(test)]
mod tests {
    use super::{
        BacklogStatus, BacklogTask, all_tasks_done, build_task_context, load_backlog,
        mark_task_done, next_pending_task, save_backlog, validate_dispatch_task,
    };
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!(
            "penpen-backlog-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn validate_dispatch_task_rules() {
        let dir = tmp_dir("dispatch");
        save_backlog(
            &dir,
            &[
                BacklogTask {
                    id: "T-1".into(),
                    title: "task one".into(),
                    description: "desc one".into(),
                    oracle: "cargo test green".into(),
                    status: BacklogStatus::Pending,
                    depends_on: vec!["T-2".into()],
                    covers: Vec::new(),
                    notes: "note".into(),
                    history: Vec::new(),
                    review: None,
                },
                BacklogTask {
                    id: "T-2".into(),
                    title: "task two".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                BacklogTask {
                    id: "T-3".into(),
                    title: "task three".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: BacklogStatus::Done,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();
        // empty task_id -> error.
        assert!(validate_dispatch_task(&dir, "").is_err());
        // unknown task_id -> error.
        let err = validate_dispatch_task(&dir, "T-42").unwrap_err();
        assert!(err.to_string().contains("T-42"), "got: {err}");
        // done -> error.
        let err = validate_dispatch_task(&dir, "T-3").unwrap_err();
        assert!(err.to_string().contains("done"), "got: {err}");
        // unresolved depends_on -> error.
        let err = validate_dispatch_task(&dir, "T-1").unwrap_err();
        assert!(err.to_string().contains("T-2"), "got: {err}");
        // pending without dependencies -> OK.
        let task = validate_dispatch_task(&dir, "T-2").unwrap();
        assert_eq!(task.id, "T-2");
        // Context built from backlog.yaml.
        let ctx = build_task_context(&task);
        assert!(
            ctx.contains("T-2") && ctx.contains("task two"),
            "ctx: {ctx}"
        );
        let ctx1 = build_task_context(&validate_dispatch_task(&dir, "T-2").unwrap());
        assert!(!ctx1.contains("Oracle"), "no empty oracle: {ctx1}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_context_includes_all_fields() {
        let dir = tmp_dir("ctx");
        save_backlog(
            &dir,
            &[BacklogTask {
                id: "T-7".into(),
                title: "Title X".into(),
                description: "Description X".into(),
                oracle: "Oracle X".into(),
                status: BacklogStatus::Blocked,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: "Notes X".into(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        // blocked is dispatchable (ask_fixer).
        let task = validate_dispatch_task(&dir, "T-7").unwrap();
        let ctx = build_task_context(&task);
        for expected in ["T-7", "Title X", "Description X", "Oracle X", "Notes X"] {
            assert!(ctx.contains(expected), "field {expected} missing from: {ctx}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_pending_task_filters_depends_on() {
        let dir = tmp_dir("deps");
        save_backlog(
            &dir,
            &[
                BacklogTask {
                    id: "T-1".into(),
                    title: "a".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: BacklogStatus::Pending,
                    depends_on: vec!["T-2".into()],
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                BacklogTask {
                    id: "T-2".into(),
                    title: "b".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();
        // T-1 depends on T-2 (pending) -> the next one is T-2.
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-2");
        mark_task_done(&dir, "T-2").unwrap();
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-1");
        mark_task_done(&dir, "T-1").unwrap();
        assert!(next_pending_task(&dir).unwrap().is_none());
        assert!(all_tasks_done(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_task_done_updates_backlog_and_checksum() {
        let dir = tmp_dir("done");
        save_backlog(
            &dir,
            &[BacklogTask {
                id: "T-1".into(),
                title: "a".into(),
                description: String::new(),
                oracle: String::new(),
                status: BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        assert_eq!(load_backlog(&dir).unwrap()[0].status, BacklogStatus::Done);
        // Checksum up to date -> no tampering detected.
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        assert!(mark_task_done(&dir, "T-9").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_task_done_is_idempotent_when_already_done() {
        let dir = tmp_dir("done-idem");
        save_backlog(
            &dir,
            &[BacklogTask {
                id: "T-1".into(),
                title: "a".into(),
                description: String::new(),
                oracle: String::new(),
                status: BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        // Second call -> Ok (no "already checked" error).
        mark_task_done(&dir, "T-1").unwrap();
        assert_eq!(load_backlog(&dir).unwrap()[0].status, BacklogStatus::Done);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backlog_yaml_roundtrip_with_all_fields() {
        let dir = tmp_dir("rt");
        let task = BacklogTask {
            id: "T-1".into(),
            title: "Title".into(),
            description: "desc".into(),
            oracle: "cargo test".into(),
            status: BacklogStatus::Blocked,
            depends_on: vec!["T-0".into()],
            covers: vec!["OBJ-1".into()],
            notes: "note".into(),
            history: vec!["2024-01-01: created".into()],
            review: Some("OK".into()),
        };
        save_backlog(&dir, std::slice::from_ref(&task)).unwrap();
        assert_eq!(load_backlog(&dir).unwrap(), vec![task]);
        let _ = fs::remove_dir_all(&dir);
    }
}
