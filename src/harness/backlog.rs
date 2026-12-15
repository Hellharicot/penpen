//! `backlog.yaml`: the atomic tasks `T-x`. Every write also records the file's checksum
//! in `state.yaml`, which `changed_files` compares.

use crate::harness::outline::Outline;
use crate::harness::seen::write_document;
use crate::harness::state::record_checksum;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{create_dir_all, read_to_string};
use std::path::Path;

pub const BACKLOG_FILE: &str = "backlog.yaml";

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
    pub fn as_str(&self) -> &'static str {
        match self {
            BacklogStatus::Pending => "pending",
            BacklogStatus::Done => "done",
            BacklogStatus::Blocked => "blocked",
        }
    }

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<Outline>,
}

impl BacklogTask {
    pub fn success_command(&self) -> &str {
        self.oracle.trim().trim_matches('`').trim()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Backlog {
    #[serde(default)]
    pub tasks: Vec<BacklogTask>,
}

pub fn backlog_path(dir: &Path) -> std::path::PathBuf {
    dir.join(BACKLOG_FILE)
}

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

pub fn save_backlog(dir: &Path, tasks: &[BacklogTask]) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let backlog = Backlog {
        tasks: tasks.to_vec(),
    };
    let text = serde_yaml_ng::to_string(&backlog).context("Unable to serialize `backlog.yaml`")?;
    write_document(dir, BACKLOG_FILE, &text)?;
    record_checksum(dir, BACKLOG_FILE)?;
    Ok(())
}

pub fn ensure_backlog_file(dir: &Path) -> Result<bool> {
    let path = backlog_path(dir);
    if path.exists() {
        return Ok(false);
    }
    save_backlog(dir, &[])?;
    Ok(true)
}

pub fn all_tasks_done(dir: &Path) -> Result<bool> {
    let tasks = load_backlog(dir)?;
    Ok(!tasks.is_empty() && tasks.iter().all(|t| t.status == BacklogStatus::Done))
}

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
        outline: None,
    });
    save_backlog(dir, &tasks)?;
    Ok(id)
}

pub fn save_outline(dir: &Path, task_id: &str, outline: Outline) -> Result<()> {
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.yaml`");
    };
    task.outline = Some(outline);
    save_backlog(dir, &tasks)
}

pub fn change_success_command(dir: &Path, task_id: &str, command: &str) -> Result<()> {
    update_task(dir, task_id, None, None, None, None, None, Some(command))
}

#[allow(clippy::too_many_arguments)]
pub fn update_task(
    dir: &Path,
    task_id: &str,
    status: Option<&str>,
    depends_on: Option<&[String]>,
    review: Option<&str>,
    covers: Option<&[String]>,
    notes: Option<&str>,
    oracle: Option<&str>,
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
    if let Some(o) = oracle.filter(|v| !v.trim().is_empty() && v.trim() != task.oracle) {
        task.history
            .push(format!("oracle `{}` -> `{}`", task.oracle, o.trim()));
        task.oracle = o.trim().to_string();
    }
    save_backlog(dir, &tasks)
}

/// Refused for a `done` task, or one that another task depends on.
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
        bail!("Task `{task_id}` referenced in the `depends_on` of another task, removal forbidden");
    }
    tasks.retain(|t| t.id != task_id);
    save_backlog(dir, &tasks)?;
    crate::harness::lead::forget(dir, task_id);
    Ok(())
}

pub fn read_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    load_backlog(dir)?
        .into_iter()
        .find(|t| t.id == task_id)
        .ok_or_else(|| anyhow::anyhow!("Task `{task_id}` not found in `backlog.yaml`"))
}

/// The task must be `pending` or `blocked`, with all its dependencies `done`.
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
    if let Some(outline) = &task.outline {
        let files = match outline.already_done {
            true => "none, as the code already does what the task asks".to_string(),
            false => outline.files.join(", "),
        };
        ctx.push_str(&format!(
            "\n## Outline of {}\n\n**Files to change**: {files}\n\n{}\n",
            task.id, outline.body
        ));
    }
    ctx
}

pub fn mark_task_done(dir: &Path, task_id: &str) -> Result<()> {
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.yaml`");
    };
    if task.status == BacklogStatus::Done {
        // The Phase 4 loop calls this again after `report_task done`.
        return Ok(());
    }
    task.status = BacklogStatus::Done;
    save_backlog(dir, &tasks)
}

#[cfg(test)]
mod tests {
    use super::{
        BacklogStatus, BacklogTask, all_tasks_done, build_task_context, mark_task_done,
        next_pending_task, save_backlog, validate_dispatch_task,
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
                    outline: None,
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
                    outline: None,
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
                    outline: None,
                },
            ],
        )
        .unwrap();
        assert!(validate_dispatch_task(&dir, "").is_err());
        let err = validate_dispatch_task(&dir, "T-42").unwrap_err();
        assert!(err.to_string().contains("T-42"), "got: {err}");
        let err = validate_dispatch_task(&dir, "T-3").unwrap_err();
        assert!(err.to_string().contains("done"), "got: {err}");
        let err = validate_dispatch_task(&dir, "T-1").unwrap_err();
        assert!(err.to_string().contains("T-2"), "got: {err}");
        let task = validate_dispatch_task(&dir, "T-2").unwrap();
        assert_eq!(task.id, "T-2");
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
                    outline: None,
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
                    outline: None,
                },
            ],
        )
        .unwrap();
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-2");
        mark_task_done(&dir, "T-2").unwrap();
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-1");
        mark_task_done(&dir, "T-1").unwrap();
        assert!(next_pending_task(&dir).unwrap().is_none());
        assert!(all_tasks_done(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}
