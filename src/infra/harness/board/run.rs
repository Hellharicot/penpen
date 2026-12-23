//! `run.yaml`: what happened to each deliverable and task of the backlog. Only the harness
//! writes it, from the events it handles: an agent never sets a status. `backlog.yaml`
//! holds the plan.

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
    /// A newer increment replaced it before it started. Kept visible, never forgotten.
    Superseded,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Accepted => "accepted",
            Self::Superseded => "superseded",
        }
    }

    /// Done, accepted or superseded: nothing more runs for it.
    pub fn is_closed(self) -> bool {
        self != Self::Pending
    }

    pub fn is_superseded(self) -> bool {
        self == Self::Superseded
    }

    /// Only successful work satisfies another task's dependency.
    pub fn is_successful(self) -> bool {
        matches!(self, Self::Done | Self::Accepted)
    }
}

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
    /// Being drafted or replanned by Plan: invisible to Exec until `release_deliverable`.
    Drafting,
    #[default]
    Planned,
    /// Planned, but an objective it covers changed since: the planner plans it again.
    Stale,
    /// A newer increment replaced it before it started. Kept visible, never forgotten.
    Superseded,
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
            Self::Drafting => "drafting",
            Self::Planned => "planned",
            Self::Stale => "stale",
            Self::Superseded => "superseded",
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

    pub fn is_superseded(self) -> bool {
        self == Self::Superseded
    }

    /// Finished or deliberately skipped: nothing more runs for it.
    pub fn is_closed(self) -> bool {
        self.is_finished() || self.is_superseded()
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

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Run {
    /// High-water marks: IDs are never reused, even after supersession.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    deliverable_serial: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    task_serial: u64,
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

fn id_number(prefix: &str, id: &str) -> u64 {
    id.strip_prefix(prefix)
        .and_then(|rest| rest.parse::<u64>().ok())
        .unwrap_or(0)
}

/// Allocates a deliverable ID above both the persistent serial and every retained ID.
pub fn allocate_deliverable_id(
    dir: &Path,
    minimum: u64,
    validate: impl FnOnce(&str) -> Result<()>,
) -> Result<String> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let retained = run
        .deliverables
        .keys()
        .map(|id| id_number("D-", id))
        .max()
        .unwrap_or(0);
    run.deliverable_serial = run.deliverable_serial.max(minimum).max(retained) + 1;
    let id = format!("D-{}", run.deliverable_serial);
    validate(&id)?;
    save(dir, &run)?;
    Ok(id)
}

/// Allocates a task ID above both the persistent serial and every retained ID.
pub fn allocate_task_id(
    dir: &Path,
    minimum: u64,
    validate: impl FnOnce(&str) -> Result<()>,
) -> Result<String> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let retained = run
        .tasks
        .keys()
        .map(|id| id_number("T-", id))
        .max()
        .unwrap_or(0);
    run.task_serial = run.task_serial.max(minimum).max(retained) + 1;
    let id = format!("T-{}", run.task_serial);
    validate(&id)?;
    save(dir, &run)?;
    Ok(id)
}

/// Marks a not-started deliverable as replaced, preserving its plan and history.
pub fn supersede_deliverable(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.status == DeliverableStatus::Superseded {
        return Ok(());
    }
    if !matches!(
        deliverable.status,
        DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
    ) {
        bail!(
            "Deliverable `{id}` is {}: only drafting, planned, or stale work can be superseded",
            deliverable.status.as_str()
        );
    }
    deliverable.status = DeliverableStatus::Superseded;
    deliverable.history.push("superseded".to_string());
    save(dir, &run)
}

/// Marks a deliverable as drafting so Exec cannot pick it up while Plan edits it.
pub fn set_deliverable_drafting(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if deliverable.status == DeliverableStatus::Drafting {
        return Ok(());
    }
    if !matches!(
        deliverable.status,
        DeliverableStatus::Planned | DeliverableStatus::Stale
    ) {
        bail!(
            "Deliverable `{id}` is {}: only planned or stale work can return to drafting",
            deliverable.status.as_str()
        );
    }
    deliverable.status = DeliverableStatus::Drafting;
    deliverable.history.push("status -> drafting".to_string());
    save(dir, &run)
}

/// Releases a drafted deliverable to Exec (`drafting` -> `planned`).
pub fn release_deliverable(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let Some(deliverable) = run.deliverables.get_mut(id) else {
        bail!("Deliverable `{id}` has no run entry to release");
    };
    match deliverable.status {
        DeliverableStatus::Planned => Ok(()),
        DeliverableStatus::Drafting => {
            deliverable.status = DeliverableStatus::Planned;
            deliverable.history.push("status -> planned".to_string());
            save(dir, &run)
        }
        other => bail!(
            "Deliverable `{id}` is {}: only a drafting deliverable can be released",
            other.as_str()
        ),
    }
}

/// Marks a pending task as replaced, preserving its plan and history.
pub fn supersede_task(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let task = run.tasks.entry(id.to_string()).or_default();
    if task.status == TaskStatus::Superseded {
        return Ok(());
    }
    if task.status != TaskStatus::Pending {
        bail!(
            "Task `{id}` is {}: only pending work can be superseded",
            task.status.as_str()
        );
    }
    task.status = TaskStatus::Superseded;
    task.history.push("superseded".to_string());
    save(dir, &run)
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
    let text = crate::domain::harness::yaml_text::to_spaced_yaml(run, RUN_FILE)?;
    crate::infra::harness::board::lock::write_whole(&run_path(dir), &text)
}

fn update(dir: &Path, task_id: &str, change: impl FnOnce(&mut TaskRun)) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    change(run.tasks.entry(task_id.to_string()).or_default());
    save(dir, &run)
}

/// Every task, by id. A task the harness never touched is missing, and is pending.
pub fn load_runs(dir: &Path) -> Result<BTreeMap<String, TaskRun>> {
    Ok(load(dir)?.tasks)
}

pub fn task_run(dir: &Path, id: &str) -> Result<TaskRun> {
    Ok(load(dir)?.tasks.remove(id).unwrap_or_default())
}

/// Closing a task twice changes nothing: the loop closes it again after `report_task`.
pub fn set_status(dir: &Path, task_id: &str, status: TaskStatus) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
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

/// A planned or drafting deliverable whose objectives changed in a new increment: it is planned again.
pub fn mark_stale(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    if !matches!(
        deliverable.status,
        DeliverableStatus::Drafting | DeliverableStatus::Planned
    ) {
        return Ok(());
    }
    deliverable.status = DeliverableStatus::Stale;
    deliverable.history.push("status -> stale".to_string());
    save(dir, &run)
}

/// Planned again, from the current increment.
pub fn set_changed_since_plan(dir: &Path, id: &str, files: &[String]) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.changed_since_plan = files.to_vec();
    save(dir, &run)
}

pub fn refresh(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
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

/// Starts it from `base` unless Plan reclaimed/superseded it before Build locked `RUN`.
/// Returns `Ok(false)` when Plan moved it to `drafting`/`stale`/`superseded` in the meantime.
pub fn try_start_deliverable(dir: &Path, id: &str, base: &str) -> Result<bool> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    match deliverable.status {
        DeliverableStatus::Building => return Ok(true),
        DeliverableStatus::Planned => {}
        DeliverableStatus::Drafting | DeliverableStatus::Stale | DeliverableStatus::Superseded => {
            return Ok(false);
        }
        finished => bail!("Deliverable `{id}` is already {}", finished.as_str()),
    }
    deliverable.status = DeliverableStatus::Building;
    deliverable.base = base.to_string();
    deliverable.history.push("status -> building".to_string());
    save(dir, &run)?;
    Ok(true)
}

/// Starts it from `base`, unless it had already started: its changes go on from there.
#[cfg(test)]
pub fn start_deliverable(dir: &Path, id: &str, base: &str) -> Result<()> {
    if !try_start_deliverable(dir, id, base)? {
        let status = deliverable_run(dir, id)?.status;
        bail!("Deliverable `{id}` is already {}", status.as_str());
    }
    Ok(())
}

fn set_deliverable_status(
    dir: &Path,
    id: &str,
    from: DeliverableStatus,
    to: DeliverableStatus,
    change: impl FnOnce(&mut DeliverableRun),
) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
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
/// Records correction metadata while the deliverable stays planned for a future lease.
pub fn plan_corrections(dir: &Path, id: &str, base: &str, defects: &[String]) -> Result<usize> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.final_rejections += 1;
    let deliverable = run.deliverables.entry(id.to_string()).or_default();
    deliverable.base = base.to_string();
    deliverable.defects = defects.to_vec();
    save(dir, &run)?;
    Ok(run.final_rejections)
}

pub fn integrated(dir: &Path) -> Result<String> {
    Ok(load(dir)?.integrated)
}

pub fn set_integrated(dir: &Path, commit: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.integrated = commit.to_string();
    save(dir, &run)
}

/// The fields a merge changes, saved without freezing unrelated task/deliverable updates.
pub struct IntegrationBackup {
    integrated: String,
    merged: BTreeMap<String, bool>,
}

pub fn backup_integration(dir: &Path) -> Result<IntegrationBackup> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let run = load(dir)?;
    Ok(IntegrationBackup {
        integrated: run.integrated,
        merged: run
            .deliverables
            .into_iter()
            .map(|(id, deliverable)| (id, deliverable.merged))
            .collect(),
    })
}

/// Restores only the merge fields, under RUN, preserving updates made while Git was busy.
pub fn restore_integration(dir: &Path, backup: &IntegrationBackup) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.integrated = backup.integrated.clone();
    for (id, merged) in &backup.merged {
        if let Some(deliverable) = run.deliverables.get_mut(id) {
            deliverable.merged = *merged;
        }
    }
    save(dir, &run)
}

/// Each reviewed deliverable not merged yet: a merge carries them all. Returns them.
pub fn mark_merged(dir: &Path) -> Result<Vec<String>> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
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
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    run.final_defects = defects.to_vec();
    save(dir, &run)
}

/// Forgets them too.
pub fn take_final_defects(dir: &Path) -> Result<Vec<(String, String)>> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let defects = std::mem::take(&mut run.final_defects);
    if !defects.is_empty() {
        save(dir, &run)?;
    }
    Ok(defects)
}

/// Once corrective tasks are asked for.
pub fn clear_defects(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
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
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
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

#[cfg(test)]
mod tests {
    use super::{TaskStatus, load_runs, record, set_lead_notes, set_status};
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-run-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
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
    fn superseding_a_task_preserves_its_run() {
        let dir = tmp_dir("supersede");
        set_lead_notes(&dir, "T-1", "  look in src/a.rs \n").unwrap();
        record(&dir, "T-1", "oracle `a` -> `b`").unwrap();
        set_status(&dir, "T-2", TaskStatus::Accepted).unwrap();
        super::supersede_task(&dir, "T-1").unwrap();
        let runs = load_runs(&dir).unwrap();
        assert_eq!(runs["T-1"].lead_notes, "look in src/a.rs");
        assert_eq!(runs["T-1"].status, TaskStatus::Superseded);
        assert_eq!(runs["T-1"].history, ["oracle `a` -> `b`", "superseded"]);
        assert_eq!(runs["T-2"].status, TaskStatus::Accepted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_integration_preserves_unrelated_updates() {
        let dir = tmp_dir("restore-integration");
        super::start_deliverable(&dir, "D-1", "base").unwrap();
        super::build_and_approve(&dir, "D-1").unwrap();
        super::set_integrated(&dir, "before").unwrap();
        let backup = super::backup_integration(&dir).unwrap();

        super::mark_merged(&dir).unwrap();
        super::set_integrated(&dir, "during").unwrap();
        record(&dir, "T-1", "concurrent update").unwrap();
        super::restore_integration(&dir, &backup).unwrap();

        assert_eq!(super::integrated(&dir).unwrap(), "before");
        assert!(!super::deliverable_run(&dir, "D-1").unwrap().merged);
        assert_eq!(
            load_runs(&dir).unwrap()["T-1"].history,
            ["concurrent update"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finishing_without_review_marks_done_not_reviewed() {
        let dir = tmp_dir("done-no-review");
        super::start_deliverable(&dir, "D-1", "base").unwrap();
        super::finish_deliverable(&dir, "D-1", false, "head").unwrap();
        assert!(
            !super::deliverable_run(&dir, "D-1")
                .unwrap()
                .status
                .is_finished()
        );
        super::finish_without_review(&dir, "D-1").unwrap();
        let run = super::deliverable_run(&dir, "D-1").unwrap();
        assert_eq!(run.status, super::DeliverableStatus::Done);
        assert!(run.status.is_finished());
        assert_ne!(run.status, super::DeliverableStatus::Reviewed);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
