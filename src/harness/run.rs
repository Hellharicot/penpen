//! `run.yaml`: what happened to each deliverable and task of the backlog. Only the harness
//! writes it, from the events it handles: an agent never sets a status. `backlog.yaml`
//! holds the plan.
use crate::harness::outline::Outline;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{create_dir_all, read_to_string};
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
    /// What the user approved of it: each change, or its commit. Empty for nothing.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub human: String,
    /// The user opened the diff before approving it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub viewed: bool,
    /// The user changed its files before approving it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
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
    /// Planned, but an objective it covers changed since: the planner plans it again.
    Stale,
    /// Its tasks are being built, or its acceptance command checked.
    Building,
    /// Its acceptance passed, or the user accepted it: waiting for its review or completion.
    Built,
    /// Finished without a per-deliverable review (acceptance passed or accepted by the user).
    Done,
    /// The reviewer judges it.
    Reviewing,
    /// The review approved it, or the user accepted it after the last round.
    Reviewed,
}

impl DeliverableStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Stale => "stale",
            Self::Building => "building",
            Self::Built => "built",
            Self::Done => "done",
            Self::Reviewing => "reviewing",
            Self::Reviewed => "reviewed",
        }
    }

    /// Finished (`done` or `reviewed`): what depends on it can start, and it can be merged.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Reviewed)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliverableRun {
    #[serde(default)]
    pub status: DeliverableStatus,
    /// The user accepted it without its acceptance command.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accepted: bool,
    /// The user accepted it after the last review, which had not approved it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accepted_after_review: bool,
    /// The commit it started from: its changes are `base..head`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base: String,
    /// The last commit of its changes, once built.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head: String,
    /// Reviews that asked for changes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rejections: usize,
    /// Merged into the branch of the user, with `merge_after: deliverable`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merged: bool,
    /// The files that the build changed after it was planned, as it started: its plan may
    /// not know them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed_since_plan: Vec<String>,
    /// What the last review found, until corrective tasks are asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defects: Vec<String>,
    /// Changes of status and of acceptance command, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<String>,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Run {
    /// Final reviews that asked for changes.
    #[serde(default, skip_serializing_if = "is_zero")]
    final_rejections: usize,
    /// The commit of the work branch up to which all is on the branch of the user.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    integrated: String,
    /// What the last final review found, until a corrective deliverable is made of it or
    /// the user declines one. Each is `(objective, finding)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    final_defects: Vec<(String, String)>,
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
    crate::harness::lock::write_whole(&run_path(dir), &text)
}

fn update(dir: &Path, task_id: &str, change: impl FnOnce(&mut TaskRun)) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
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
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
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

/// What the user did when asked to approve the task, from `stamp`. A task can be asked
/// twice: what they did once stays.
pub fn record_approval(
    dir: &Path,
    task_id: &str,
    approved: &str,
    viewed: bool,
    edited: bool,
) -> Result<()> {
    update(dir, task_id, |task| {
        task.human = approved.to_string();
        task.viewed |= viewed;
        task.edited |= edited;
    })
}

/// Replaces them: the lead writes them again with what it keeps.
pub fn set_lead_notes(dir: &Path, task_id: &str, notes: &str) -> Result<()> {
    update(dir, task_id, |task| {
        task.lead_notes = notes.trim().to_string()
    })
}

/// A planned deliverable whose objectives changed in a new increment: it is planned again.
pub fn mark_stale(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.status != DeliverableStatus::Planned {
        return Ok(());
    }
    deliverable.status = DeliverableStatus::Stale;
    deliverable.history.push("status -> stale".to_string());
    save(dir, &run)
}

/// Planned again, from the current increment.
pub fn set_changed_since_plan(dir: &Path, id: &str, files: &[String]) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.changed_since_plan = files.to_vec();
    save(dir, &run)
}

pub fn refresh(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    let Some(deliverable) = run.deliverables.get_mut(id) else {
        return Ok(());
    };
    if deliverable.status != DeliverableStatus::Stale {
        return Ok(());
    }
    deliverable.status = DeliverableStatus::Planned;
    deliverable.history.push("status -> planned".to_string());
    save(dir, &run)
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
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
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

fn set_deliverable_status(
    dir: &Path,
    id: &str,
    from: DeliverableStatus,
    to: DeliverableStatus,
    change: impl FnOnce(&mut DeliverableRun),
) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.status != from {
        bail!(
            "Deliverable `{id}` is {}: only one that is {} can become {}",
            deliverable.status.as_str(),
            from.as_str(),
            to.as_str()
        );
    }
    deliverable.status = to;
    change(deliverable);
    deliverable
        .history
        .push(format!("status -> {}", to.as_str()));
    save(dir, &run)
}

/// Its acceptance passed or, when `accepted`, the user accepted it without it. `head` is the
/// commit its changes end on.
pub fn finish_deliverable(dir: &Path, id: &str, accepted: bool, head: &str) -> Result<()> {
    set_deliverable_status(
        dir,
        id,
        DeliverableStatus::Building,
        DeliverableStatus::Built,
        |v| {
            v.accepted |= accepted;
            v.head = head.to_string();
        },
    )
}

/// Finishes a built deliverable without running a per-deliverable review: it becomes
/// `done` (never `reviewed`), so commits honestly record that no deliverable review ran.
pub fn finish_without_review(dir: &Path, id: &str) -> Result<()> {
    let (from, to) = (DeliverableStatus::Built, DeliverableStatus::Done);
    set_deliverable_status(dir, id, from, to, |_| {})
}

pub fn start_review(dir: &Path, id: &str) -> Result<()> {
    let (from, to) = (DeliverableStatus::Built, DeliverableStatus::Reviewing);
    set_deliverable_status(dir, id, from, to, |_| {})
}

/// Approved: what depends on it can start.
pub fn approve_deliverable(dir: &Path, id: &str) -> Result<()> {
    let (from, to) = (DeliverableStatus::Reviewing, DeliverableStatus::Reviewed);
    set_deliverable_status(dir, id, from, to, |_| {})
}

/// The review asked for changes: it is built again, with corrective tasks for `defects`,
/// from where it was. Returns how many reviews asked for changes so far.
pub fn reopen_deliverable(dir: &Path, id: &str, defects: &[String]) -> Result<usize> {
    let (from, to) = (DeliverableStatus::Reviewing, DeliverableStatus::Building);
    set_deliverable_status(dir, id, from, to, |v| {
        v.rejections += 1;
        v.defects = defects.to_vec();
    })?;
    Ok(deliverable_run(dir, id)?.rejections)
}

/// Built, then reviewed and approved, as the harness would have done it.
#[cfg(test)]
pub fn build_and_approve(dir: &Path, id: &str) -> Result<()> {
    finish_deliverable(dir, id, false, "head")?;
    start_review(dir, id)?;
    approve_deliverable(dir, id)
}

/// The corrective deliverable that a final review asked for: it starts building from
/// `base`, with `defects` for the backlogger. Returns how many final reviews asked for
/// changes so far.
pub fn start_corrections(dir: &Path, id: &str, base: &str, defects: &[String]) -> Result<usize> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    start_deliverable(dir, id, base)?;
    let mut run = load(dir)?;
    run.final_rejections += 1;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.defects = defects.to_vec();
    save(dir, &run)?;
    Ok(run.final_rejections)
}

pub fn integrated(dir: &Path) -> Result<String> {
    Ok(load(dir)?.integrated)
}

pub fn set_integrated(dir: &Path, commit: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    run.integrated = commit.to_string();
    save(dir, &run)
}

/// Each reviewed deliverable not merged yet: a merge carries them all. Returns them.
pub fn mark_merged(dir: &Path) -> Result<Vec<String>> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    let mut merged = vec![];
    for (id, deliverable) in run.deliverables.iter_mut() {
        if deliverable.status.is_finished() && !deliverable.merged {
            deliverable.merged = true;
            deliverable.history.push("merged".to_string());
            merged.push(id.clone());
        }
    }
    save(dir, &run)?;
    Ok(merged)
}

pub fn final_rejections(dir: &Path) -> Result<usize> {
    Ok(load(dir)?.final_rejections)
}

pub fn set_final_defects(dir: &Path, defects: &[(String, String)]) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    run.final_defects = defects.to_vec();
    save(dir, &run)
}

/// Forgets them too.
pub fn take_final_defects(dir: &Path) -> Result<Vec<(String, String)>> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    let defects = std::mem::take(&mut run.final_defects);
    if !defects.is_empty() {
        save(dir, &run)?;
    }
    Ok(defects)
}

/// Once corrective tasks are asked for.
pub fn clear_defects(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.defects.is_empty() {
        return Ok(());
    }
    deliverable.defects.clear();
    save(dir, &run)
}

/// After the last round, the user accepts it as it is.
pub fn accept_after_review(dir: &Path, id: &str) -> Result<()> {
    let (from, to) = (DeliverableStatus::Building, DeliverableStatus::Reviewed);
    set_deliverable_status(dir, id, from, to, |v| {
        v.accepted_after_review = true;
        v.defects.clear();
    })
}

pub fn record_deliverable(dir: &Path, id: &str, event: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.history.push(event.to_string());
    save(dir, &run)
}

/// The deliverable that is building, if any. There is at most one.
pub fn building_deliverable(dir: &Path) -> Result<Option<String>> {
    deliverable_in(dir, DeliverableStatus::Building)
}

/// The deliverable under review, if any. There is at most one.
pub fn reviewing_deliverable(dir: &Path) -> Result<Option<String>> {
    deliverable_in(dir, DeliverableStatus::Reviewing)
}

fn deliverable_in(dir: &Path, status: DeliverableStatus) -> Result<Option<String>> {
    let deliverables = load(dir)?.deliverables;
    let mut found = deliverables.into_iter().filter(|(_, v)| v.status == status);
    Ok(found.next().map(|(id, _)| id))
}

/// When the deliverable leaves the plan.
pub fn forget_deliverable(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
    let mut run = load(dir)?;
    if run.deliverables.remove(id).is_some() {
        save(dir, &run)?;
    }
    Ok(())
}

/// When the task leaves the plan.
pub fn forget(dir: &Path, task_id: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::RUN);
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
    fn a_merge_carries_every_reviewed_deliverable() {
        use super::{build_and_approve, mark_merged, start_deliverable};
        let dir = tmp_dir("merged");
        for id in ["D-1", "D-2", "D-3"] {
            start_deliverable(&dir, id, "base").unwrap();
        }
        build_and_approve(&dir, "D-1").unwrap();
        build_and_approve(&dir, "D-2").unwrap();
        assert_eq!(mark_merged(&dir).unwrap(), ["D-1", "D-2"]);
        build_and_approve(&dir, "D-3").unwrap();
        assert_eq!(mark_merged(&dir).unwrap(), ["D-3"]);
        let _ = std::fs::remove_dir_all(&dir);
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

    #[test]
    fn finishing_without_review_marks_done_not_reviewed() {
        let dir = tmp_dir("done-no-review");
        super::start_deliverable(&dir, "D-1", "base").unwrap();
        super::finish_deliverable(&dir, "D-1", false, "head").unwrap();
        assert!(!super::deliverable_run(&dir, "D-1").unwrap().status.is_finished());
        super::finish_without_review(&dir, "D-1").unwrap();
        let run = super::deliverable_run(&dir, "D-1").unwrap();
        assert_eq!(run.status, super::DeliverableStatus::Done);
        assert!(run.status.is_finished());
        assert_ne!(run.status, super::DeliverableStatus::Reviewed);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
