//! `run.yaml`: what happened to each deliverable and task of the backlog. Only the harness
//! writes it, from the events it handles: an agent never sets a status. `backlog.yaml`
//! holds the plan.
use crate::harness::outline::Outline;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{create_dir_all, read_to_string, write};
use std::path::{Path, PathBuf};

pub const RUN_FILE: &str = "run.yaml";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    #[default]
    Pending,
    /// Its success command passed.
    Done,
    /// The user accepted it without its check.
    Accepted,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Accepted => "accepted",
        }
    }

    /// Done or accepted: nothing more runs for it.
    pub fn is_closed(self) -> bool {
        self != Self::Pending
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRun {
    #[serde(default)]
    pub status: TaskStatus,
    /// Changes of status and of success command, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<String>,
    /// What the lead wants every later attempt to know.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lead_notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<Outline>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliverableStatus {
    #[default]
    Planned,
    /// Its tasks are being built, or its acceptance command checked.
    Building,
    /// Its acceptance command passed.
    Built,
    /// The user accepted it without its acceptance command.
    Accepted,
}

impl DeliverableStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Building => "building",
            Self::Built => "built",
            Self::Accepted => "accepted",
        }
    }

    /// Built or accepted: what depends on it can start.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Built | Self::Accepted)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliverableRun {
    #[serde(default)]
    pub status: DeliverableStatus,
    /// The commit it started from: its changes are `base..head`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    /// The last commit of its changes, once finished.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head: String,
    /// Changes of status and of acceptance command, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Run {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    deliverables: BTreeMap<String, DeliverableRun>,
    #[serde(default)]
    tasks: BTreeMap<String, TaskRun>,
}

pub fn run_path(dir: &Path) -> PathBuf {
    dir.join(RUN_FILE)
}

fn load(dir: &Path) -> Result<Run> {
    let path = run_path(dir);
    if !path.exists() {
        return Ok(Run::default());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    serde_yaml_ng::from_str(&text).with_context(|| format!("Malformed `{}`", path.display()))
}

fn save(dir: &Path, run: &Run) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = crate::harness::yaml_text::to_spaced_yaml(run, RUN_FILE)?;
    let path = run_path(dir);
    write(&path, text).with_context(|| format!("Unable to write `{}`", path.display()))
}

fn update(dir: &Path, task_id: &str, change: impl FnOnce(&mut TaskRun)) -> Result<()> {
    let mut run = load(dir)?;
    change(run.tasks.entry(task_id.to_string()).or_default());
    save(dir, &run)
}

/// Every task, by id. A task the harness never touched is missing, and is pending.
pub fn load_runs(dir: &Path) -> Result<BTreeMap<String, TaskRun>> {
    Ok(load(dir)?.tasks)
}

/// Closing a task twice changes nothing: the loop closes it again after `report_task`.
pub fn set_status(dir: &Path, task_id: &str, status: TaskStatus) -> Result<()> {
    let mut run = load(dir)?;
    let task = run.tasks.entry(task_id.to_string()).or_default();
    if task.status == status {
        return Ok(());
    }
    if task.status.is_closed() {
        bail!(
            "Task `{task_id}` is already {}: it cannot become {}",
            task.status.as_str(),
            status.as_str()
        );
    }
    task.history.push(format!("status -> {}", status.as_str()));
    task.status = status;
    save(dir, &run)
}

pub fn record(dir: &Path, task_id: &str, event: &str) -> Result<()> {
    update(dir, task_id, |task| task.history.push(event.to_string()))
}

pub fn save_outline(dir: &Path, task_id: &str, outline: Outline) -> Result<()> {
    update(dir, task_id, |task| task.outline = Some(outline))
}

/// Replaces them: the lead writes them again with what it keeps.
pub fn set_lead_notes(dir: &Path, task_id: &str, notes: &str) -> Result<()> {
    update(dir, task_id, |task| {
        task.lead_notes = notes.trim().to_string()
    })
}

/// Every deliverable, by id. One the harness never started is missing, and is planned.
pub fn load_deliverable_runs(dir: &Path) -> Result<BTreeMap<String, DeliverableRun>> {
    Ok(load(dir)?.deliverables)
}

pub fn deliverable_run(dir: &Path, id: &str) -> Result<DeliverableRun> {
    Ok(load(dir)?.deliverables.remove(id).unwrap_or_default())
}

/// Starts it from `base`, unless it had already started: its changes go on from there.
pub fn start_deliverable(dir: &Path, id: &str, base: &str) -> Result<()> {
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    match deliverable.status {
        DeliverableStatus::Building => return Ok(()),
        DeliverableStatus::Planned => {}
        finished => bail!("Deliverable `{id}` is already {}", finished.as_str()),
    }
    deliverable.status = DeliverableStatus::Building;
    deliverable.base = base.to_string();
    deliverable.history.push("status -> building".to_string());
    save(dir, &run)
}

/// Built or accepted, with the commit its changes end on.
pub fn finish_deliverable(
    dir: &Path,
    id: &str,
    status: DeliverableStatus,
    head: &str,
) -> Result<()> {
    if !status.is_finished() {
        bail!("Deliverable `{id}` cannot finish as {}", status.as_str());
    }
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.status != DeliverableStatus::Building {
        bail!(
            "Deliverable `{id}` is {}: only one that is building can finish",
            deliverable.status.as_str()
        );
    }
    deliverable.status = status;
    deliverable.head = head.to_string();
    deliverable
        .history
        .push(format!("status -> {}", status.as_str()));
    save(dir, &run)
}

pub fn record_deliverable(dir: &Path, id: &str, event: &str) -> Result<()> {
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.history.push(event.to_string());
    save(dir, &run)
}

/// The deliverable that is building, if any. There is at most one.
pub fn building_deliverable(dir: &Path) -> Result<Option<String>> {
    let deliverables = load(dir)?.deliverables;
    let mut building = deliverables
        .into_iter()
        .filter(|(_, v)| v.status == DeliverableStatus::Building);
    Ok(building.next().map(|(id, _)| id))
}

/// When the deliverable leaves the plan.
pub fn forget_deliverable(dir: &Path, id: &str) -> Result<()> {
    let mut run = load(dir)?;
    if run.deliverables.remove(id).is_some() {
        save(dir, &run)?;
    }
    Ok(())
}

/// When the task leaves the plan.
pub fn forget(dir: &Path, task_id: &str) -> Result<()> {
    let mut run = load(dir)?;
    if run.tasks.remove(task_id).is_some() {
        save(dir, &run)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{TaskStatus, forget, load_runs, record, set_lead_notes, set_status};
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-run-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_closed_task_stays_closed() {
        let dir = tmp_dir("closed");
        assert!(load_runs(&dir).unwrap().is_empty());
        set_status(&dir, "T-1", TaskStatus::Done).unwrap();
        set_status(&dir, "T-1", TaskStatus::Done).unwrap();
        assert!(set_status(&dir, "T-1", TaskStatus::Pending).is_err());
        assert!(set_status(&dir, "T-1", TaskStatus::Accepted).is_err());
        let runs = load_runs(&dir).unwrap();
        assert_eq!(runs["T-1"].status, TaskStatus::Done);
        assert_eq!(runs["T-1"].history, ["status -> done"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_run_of_a_task_goes_with_it() {
        let dir = tmp_dir("forget");
        set_lead_notes(&dir, "T-1", "  look in src/a.rs \n").unwrap();
        record(&dir, "T-1", "oracle `a` -> `b`").unwrap();
        set_status(&dir, "T-2", TaskStatus::Accepted).unwrap();
        let runs = load_runs(&dir).unwrap();
        assert_eq!(runs["T-1"].lead_notes, "look in src/a.rs");
        assert_eq!(runs["T-1"].status, TaskStatus::Pending);
        forget(&dir, "T-1").unwrap();
        let runs = load_runs(&dir).unwrap();
        assert!(!runs.contains_key("T-1"));
        assert_eq!(runs["T-2"].status, TaskStatus::Accepted);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
