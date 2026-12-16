//! `backlog.yaml`: the plan, as atomic tasks `T-x`. The planner and the backlogger write it,
//! and every write also records its checksum in `state.yaml`, which `changed_files`
//! compares. What happens to each task is in `run.yaml`, which only the harness writes.

use crate::harness::run::{self, TaskRun, TaskStatus};
use crate::harness::seen::write_document;
use crate::harness::state::record_checksum;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{create_dir_all, read_to_string};
use std::ops::Deref;
use std::path::Path;

pub const BACKLOG_FILE: &str = "backlog.yaml";

/// A task as the plan describes it. A field of the run, such as `status`, is refused: it
/// would be ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedTask {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub oracle: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// `OBJ-x` objectives of `specs.yaml` covered by this task.
    #[serde(default)]
    pub covers: Vec<String>,
    /// From the backlogger, for whoever implements it.
    #[serde(default)]
    pub notes: String,
}

impl PlannedTask {
    pub fn success_command(&self) -> &str {
        self.oracle.trim().trim_matches('`').trim()
    }
}

/// A task of the plan with what happened to it, to read. Each part is written on its own:
/// the plan with [`save_backlog`], the run with the functions of [`run`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BacklogTask {
    pub plan: PlannedTask,
    pub run: TaskRun,
}

impl Deref for BacklogTask {
    type Target = PlannedTask;

    fn deref(&self) -> &PlannedTask {
        &self.plan
    }
}

/// A task the harness has not touched yet.
impl From<PlannedTask> for BacklogTask {
    fn from(plan: PlannedTask) -> Self {
        Self {
            plan,
            run: TaskRun::default(),
        }
    }
}

impl BacklogTask {
    pub fn status(&self) -> TaskStatus {
        self.run.status
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
struct Backlog {
    #[serde(default)]
    tasks: Vec<PlannedTask>,
}

pub fn backlog_path(dir: &Path) -> std::path::PathBuf {
    dir.join(BACKLOG_FILE)
}

/// The plan alone, to change it.
pub fn load_plan(dir: &Path) -> Result<Vec<PlannedTask>> {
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

/// The plan, in its order, with what happened to each task.
pub fn load_backlog(dir: &Path) -> Result<Vec<BacklogTask>> {
    let mut runs = run::load_runs(dir)?;
    let tasks = load_plan(dir)?.into_iter().map(|plan| BacklogTask {
        run: runs.remove(&plan.id).unwrap_or_default(),
        plan,
    });
    Ok(tasks.collect())
}

pub fn save_backlog(dir: &Path, tasks: &[PlannedTask]) -> Result<()> {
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

/// Done or accepted, each one.
pub fn all_tasks_done(dir: &Path) -> Result<bool> {
    let tasks = load_backlog(dir)?;
    Ok(!tasks.is_empty() && tasks.iter().all(|t| t.status().is_closed()))
}

fn dependencies_closed(task: &PlannedTask, tasks: &[BacklogTask]) -> bool {
    let is_closed = |dep: &String| tasks.iter().any(|o| o.id == *dep && o.status().is_closed());
    task.depends_on.iter().all(is_closed)
}

pub fn next_pending_task(dir: &Path) -> Result<Option<BacklogTask>> {
    let tasks = load_backlog(dir)?;
    let next = tasks
        .iter()
        .find(|t| t.status() == TaskStatus::Pending && dependencies_closed(t, &tasks));
    Ok(next.cloned())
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
    let mut tasks = load_plan(dir)?;
    let next = tasks
        .iter()
        .filter_map(|t| t.id.strip_prefix("T-").and_then(|r| r.parse::<u64>().ok()))
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("T-{next}");
    tasks.push(PlannedTask {
        id: id.clone(),
        title: title.to_string(),
        description: description.to_string(),
        oracle: oracle.to_string(),
        depends_on: depends_on.to_vec(),
        covers: covers.to_vec(),
        notes: notes.to_string(),
    });
    save_backlog(dir, &tasks)?;
    Ok(id)
}

pub fn change_success_command(dir: &Path, task_id: &str, command: &str) -> Result<()> {
    update_task(dir, task_id, None, None, None, Some(command))
}

pub fn update_task(
    dir: &Path,
    task_id: &str,
    depends_on: Option<&[String]>,
    covers: Option<&[String]>,
    notes: Option<&str>,
    oracle: Option<&str>,
) -> Result<()> {
    let mut tasks = load_plan(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.yaml`");
    };
    if let Some(d) = depends_on {
        task.depends_on = d.to_vec();
    }
    if let Some(c) = covers {
        task.covers = c.to_vec();
    }
    if let Some(n) = notes
        && !n.trim().is_empty()
    {
        task.notes = n.to_string();
    }
    let mut event = None;
    if let Some(o) = oracle.filter(|v| !v.trim().is_empty() && v.trim() != task.oracle) {
        event = Some(format!("oracle `{}` -> `{}`", task.oracle, o.trim()));
        task.oracle = o.trim().to_string();
    }
    save_backlog(dir, &tasks)?;
    match event {
        Some(event) => run::record(dir, task_id, &event),
        None => Ok(()),
    }
}

/// Refused for a closed task, or one that another task depends on.
pub fn remove_task(dir: &Path, task_id: &str) -> Result<()> {
    let task = read_task(dir, task_id)?;
    if task.status().is_closed() {
        bail!(
            "Task `{task_id}` locked: status `{}`, removal forbidden",
            task.status().as_str()
        );
    }
    let mut tasks = load_plan(dir)?;
    if tasks
        .iter()
        .any(|t| t.id != task_id && t.depends_on.iter().any(|d| d == task_id))
    {
        bail!("Task `{task_id}` referenced in the `depends_on` of another task, removal forbidden");
    }
    tasks.retain(|t| t.id != task_id);
    save_backlog(dir, &tasks)?;
    run::forget(dir, task_id)?;
    crate::harness::lead::forget(dir, task_id);
    Ok(())
}

pub fn read_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    load_backlog(dir)?
        .into_iter()
        .find(|t| t.id == task_id)
        .ok_or_else(|| anyhow::anyhow!("Task `{task_id}` not found in `backlog.yaml`"))
}

/// The task must be pending, with all its dependencies done or accepted.
pub fn validate_dispatch_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    if task_id.trim().is_empty() {
        bail!("a non-empty `task_id` is required for delegation");
    }
    let tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.yaml`");
    };
    if task.status().is_closed() {
        bail!(
            "Task `{task_id}` already `{}` — not dispatchable",
            task.status().as_str()
        );
    }
    let unresolved: Vec<&str> = task
        .depends_on
        .iter()
        .filter(|dep| {
            !tasks
                .iter()
                .any(|o| o.id == **dep && o.status().is_closed())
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
    if !task.run.lead_notes.is_empty() {
        ctx.push_str(&format!(
            "\n**Notes of the lead**:\n{}\n",
            task.run.lead_notes
        ));
    }
    if let Some(outline) = &task.run.outline {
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

/// Its success command passed.
pub fn mark_task_done(dir: &Path, task_id: &str) -> Result<()> {
    read_task(dir, task_id)?;
    run::set_status(dir, task_id, TaskStatus::Done)
}

/// The user accepted it without its check.
pub fn accept_task(dir: &Path, task_id: &str) -> Result<()> {
    read_task(dir, task_id)?;
    run::set_status(dir, task_id, TaskStatus::Accepted)
}

/// Writes the plan and the statuses at once, as the harness would have.
#[cfg(test)]
pub fn seed_backlog(dir: &Path, tasks: &[(PlannedTask, TaskStatus)]) -> Result<()> {
    let plan: Vec<PlannedTask> = tasks.iter().map(|(v, _)| v.clone()).collect();
    save_backlog(dir, &plan)?;
    for (task, status) in tasks {
        if *status != TaskStatus::Pending {
            run::set_status(dir, &task.id, *status)?;
        }
    }
    Ok(())
}

/// A task with only an id, a title and its dependencies.
#[cfg(test)]
pub fn planned(id: &str, title: &str, depends_on: &[&str]) -> PlannedTask {
    PlannedTask {
        id: id.to_string(),
        title: title.to_string(),
        depends_on: depends_on.iter().map(|v| v.to_string()).collect(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PlannedTask, accept_task, all_tasks_done, build_task_context, load_backlog, mark_task_done,
        next_pending_task, planned, remove_task, seed_backlog, validate_dispatch_task,
    };
    use crate::harness::run::TaskStatus;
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
        let one = PlannedTask {
            description: "desc one".into(),
            oracle: "cargo test green".into(),
            notes: "note".into(),
            ..planned("T-1", "task one", &["T-2"])
        };
        seed_backlog(
            &dir,
            &[
                (one, TaskStatus::Pending),
                (planned("T-2", "task two", &[]), TaskStatus::Pending),
                (planned("T-3", "task three", &[]), TaskStatus::Done),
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
        seed_backlog(
            &dir,
            &[
                (planned("T-1", "a", &["T-2"]), TaskStatus::Pending),
                (planned("T-2", "b", &[]), TaskStatus::Pending),
            ],
        )
        .unwrap();
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-2");
        accept_task(&dir, "T-2").unwrap();
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-1");
        mark_task_done(&dir, "T-1").unwrap();
        assert!(next_pending_task(&dir).unwrap().is_none());
        assert!(all_tasks_done(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_plan_and_the_run_are_written_apart() {
        let dir = tmp_dir("apart");
        seed_backlog(
            &dir,
            &[
                (planned("T-1", "a", &[]), TaskStatus::Done),
                (planned("T-2", "b", &[]), TaskStatus::Pending),
            ],
        )
        .unwrap();
        let plan = fs::read_to_string(dir.join("backlog.yaml")).unwrap();
        assert!(!plan.contains("status"), "{plan}");
        let run = fs::read_to_string(dir.join("run.yaml")).unwrap();
        assert!(run.contains("T-1") && !run.contains("T-2"), "{run}");
        assert!(remove_task(&dir, "T-1").is_err());
        remove_task(&dir, "T-2").unwrap();
        let tasks = load_backlog(&dir).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status(), TaskStatus::Done);
        let _ = fs::remove_dir_all(&dir);
    }
}
