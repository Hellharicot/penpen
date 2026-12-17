//! `backlog.yaml`: the plan, as atomic tasks `T-x`. The planner and the backlogger write it,
//! and every write also records its checksum in `state.yaml`, which `changed_files`
//! compares. What happens to each task is in `run.yaml`, which only the harness writes.

use crate::harness::run::{self, DeliverableRun, DeliverableStatus, TaskRun, TaskStatus};
use crate::harness::seen::write_document;
use crate::harness::state::record_checksum;
use crate::harness::yaml_text::to_spaced_yaml;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{create_dir_all, read_to_string};
use std::ops::Deref;
use std::path::Path;

pub const BACKLOG_FILE: &str = "backlog.yaml";

/// A task covering more objectives is a catch-all, and does not count as coverage.
pub const MAX_COVERS_PER_TASK: usize = 5;

/// A slice of the feature that can be tested and reviewed on its own: the objectives it
/// covers, the tasks that build them, and the command that accepts it as a whole.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deliverable {
    pub id: String,
    pub title: String,
    /// The increment it is planned from: its build reads the specs and the architecture
    /// of that one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub increment: String,
    #[serde(default)]
    pub description: String,
    /// `OBJ-x` objectives of `specs.yaml` that it delivers.
    #[serde(default)]
    pub covers: Vec<String>,
    /// Objectives that its increment removed from the specs, while an earlier deliverable
    /// had delivered them: it takes their behavior out, and never changes that deliverable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removes: Vec<String>,
    /// Deliverables that must be finished before it starts.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Succeeds (exit code 0) only when the whole deliverable works.
    #[serde(default)]
    pub acceptance: String,
    /// The Conventional Commits type of its commit, such as `feat`.
    #[serde(default = "default_commit_type", rename = "type")]
    pub commit_type: String,
    /// The part of the code it changes, for its commit: `feat(cart): …`. Empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    /// The commit of the work branch when it was planned: what the build changed since may
    /// not be in its plan. Set by PenPen, never by an agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub planned_at: String,
    #[serde(default)]
    pub tasks: Vec<PlannedTask>,
}

fn default_commit_type() -> String {
    "feat".to_string()
}

impl Deliverable {
    pub fn acceptance_command(&self) -> &str {
        self.acceptance.trim().trim_matches('`').trim()
    }
}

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
    /// Tasks of the same deliverable only: a deliverable is built on its own.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// `OBJ-x` objectives of its deliverable that this task covers.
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
/// the plan with the functions below, the run with those of [`run`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BacklogTask {
    pub plan: PlannedTask,
    pub run: TaskRun,
    /// The id of its deliverable.
    pub deliverable: String,
}

impl Deref for BacklogTask {
    type Target = PlannedTask;

    fn deref(&self) -> &PlannedTask {
        &self.plan
    }
}

/// A task the harness has not touched yet, outside of any deliverable.
impl From<PlannedTask> for BacklogTask {
    fn from(plan: PlannedTask) -> Self {
        Self {
            plan,
            ..Default::default()
        }
    }
}

impl BacklogTask {
    pub fn status(&self) -> TaskStatus {
        self.run.status
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Backlog {
    #[serde(default)]
    deliverables: Vec<Deliverable>,
}

pub fn backlog_path(dir: &Path) -> std::path::PathBuf {
    dir.join(BACKLOG_FILE)
}

/// The plan alone, to change it.
pub fn load_deliverables(dir: &Path) -> Result<Vec<Deliverable>> {
    let path = backlog_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let backlog: Backlog = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(backlog.deliverables)
}

pub fn save_deliverables(dir: &Path, deliverables: &[Deliverable]) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let backlog = Backlog {
        deliverables: deliverables.to_vec(),
    };
    write_document(dir, BACKLOG_FILE, &to_spaced_yaml(&backlog, BACKLOG_FILE)?)?;
    record_checksum(dir, BACKLOG_FILE)?;
    Ok(())
}

/// Every task of the plan, deliverable after deliverable, with what happened to it.
pub fn load_backlog(dir: &Path) -> Result<Vec<BacklogTask>> {
    let mut runs = run::load_runs(dir)?;
    let mut tasks = Vec::new();
    for deliverable in load_deliverables(dir)? {
        for plan in deliverable.tasks {
            tasks.push(BacklogTask {
                run: runs.remove(&plan.id).unwrap_or_default(),
                plan,
                deliverable: deliverable.id.clone(),
            });
        }
    }
    Ok(tasks)
}

pub fn ensure_backlog_file(dir: &Path) -> Result<bool> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::BACKLOG);
    let path = backlog_path(dir);
    if path.exists() {
        return Ok(false);
    }
    save_deliverables(dir, &[])?;
    Ok(true)
}

/// Done or accepted, each one.
#[cfg(test)]
pub fn all_tasks_done(dir: &Path) -> Result<bool> {
    let tasks = load_backlog(dir)?;
    Ok(!tasks.is_empty() && tasks.iter().all(|t| t.status().is_closed()))
}

/// Built or accepted, each one.
pub fn all_deliverables_finished(dir: &Path) -> Result<bool> {
    let deliverables = load_deliverables(dir)?;
    let runs = run::load_deliverable_runs(dir)?;
    let is_finished = |d: &Deliverable| runs.get(&d.id).is_some_and(|v| v.status.is_finished());
    Ok(!deliverables.is_empty() && deliverables.iter().all(is_finished))
}

fn is_closed(id: &str, tasks: &[BacklogTask]) -> bool {
    tasks.iter().any(|o| o.id == id && o.status().is_closed())
}

/// The deliverables, among `ids`, that are neither built nor accepted.
fn unfinished<'a>(ids: &'a [String], runs: &BTreeMap<String, DeliverableRun>) -> Vec<&'a str> {
    let is_finished = |id: &&String| runs.get(*id).is_some_and(|v| v.status.is_finished());
    ids.iter()
        .filter(|id| !is_finished(id))
        .map(String::as_str)
        .collect()
}

/// What `task` still waits for: tasks of its deliverable, or earlier deliverables.
fn waits_for(
    task: &BacklogTask,
    tasks: &[BacklogTask],
    deliverables: &[Deliverable],
    runs: &BTreeMap<String, DeliverableRun>,
) -> Vec<String> {
    let mut waits: Vec<String> = task
        .depends_on
        .iter()
        .filter(|dep| !is_closed(dep, tasks))
        .cloned()
        .collect();
    if let Some(deliverable) = deliverables.iter().find(|d| d.id == task.deliverable) {
        let earlier = unfinished(&deliverable.depends_on, runs);
        waits.extend(earlier.into_iter().map(String::from));
    }
    waits
}

/// The deliverable to work on: the one being built or reviewed, or else the first one
/// planned whose deliverables are reviewed.
pub fn next_deliverable(dir: &Path) -> Result<Option<Deliverable>> {
    let runs = run::load_deliverable_runs(dir)?;
    let status = |d: &Deliverable| runs.get(&d.id).map(|v| v.status).unwrap_or_default();
    let deliverables = load_deliverables(dir)?;
    let in_progress = |d: &&Deliverable| {
        let status = status(d);
        status != DeliverableStatus::Planned && !status.is_finished()
    };
    if let Some(current) = deliverables.iter().find(in_progress) {
        return Ok(Some(current.clone()));
    }
    // Only what an approved plan has: the planner may be at work on the next increment.
    let planned: Vec<String> = crate::harness::increments::load_increments(dir)?
        .into_iter()
        .filter(|v| v.planned)
        .map(|v| v.id)
        .collect();
    let ready = deliverables.iter().find(|d| {
        status(d) == DeliverableStatus::Planned
            && (d.increment.is_empty() || planned.contains(&d.increment))
            && unfinished(&d.depends_on, &runs).is_empty()
    });
    Ok(ready.cloned())
}

/// The next task to run, in `deliverable` when given.
pub fn next_task_in(dir: &Path, deliverable: Option<&str>) -> Result<Option<BacklogTask>> {
    let deliverables = load_deliverables(dir)?;
    let runs = run::load_deliverable_runs(dir)?;
    let tasks = load_backlog(dir)?;
    let next = tasks.iter().find(|t| {
        deliverable.is_none_or(|id| t.deliverable == id)
            && t.status() == TaskStatus::Pending
            && waits_for(t, &tasks, &deliverables, &runs).is_empty()
    });
    Ok(next.cloned())
}

pub fn next_pending_task(dir: &Path) -> Result<Option<BacklogTask>> {
    next_task_in(dir, None)
}

/// What each task that cannot start waits for.
pub fn waiting_tasks(dir: &Path) -> Result<Vec<(String, Vec<String>)>> {
    let deliverables = load_deliverables(dir)?;
    let runs = run::load_deliverable_runs(dir)?;
    let tasks = load_backlog(dir)?;
    let waiting = tasks
        .iter()
        .filter(|t| !t.status().is_closed())
        .map(|t| (t.id.clone(), waits_for(t, &tasks, &deliverables, &runs)));
    Ok(waiting.collect())
}

fn next_id(prefix: &str, ids: impl Iterator<Item = String>) -> String {
    let max = ids
        .filter_map(|id| id.strip_prefix(prefix).and_then(|r| r.parse::<u64>().ok()))
        .max()
        .unwrap_or(0);
    format!("{prefix}{}", max + 1)
}

fn deliverable_mut<'a>(
    deliverables: &'a mut [Deliverable],
    id: &str,
) -> Result<&'a mut Deliverable> {
    let found = deliverables.iter_mut().find(|d| d.id == id);
    found.ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.yaml`"))
}

fn check_deliverable_dependencies(
    deliverables: &[Deliverable],
    id: &str,
    depends_on: &[String],
) -> Result<()> {
    for dep in depends_on {
        if dep == id {
            bail!("Deliverable `{id}` cannot depend on itself");
        }
        if !deliverables.iter().any(|d| d.id == *dep) {
            bail!("Deliverable `{dep}` not found in `backlog.yaml`");
        }
    }
    Ok(())
}

/// Returns the id it gets. `deliverable.id` and `deliverable.tasks` are ignored: the
/// backlogger adds the tasks.
pub fn add_deliverable(dir: &Path, deliverable: Deliverable) -> Result<String> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::BACKLOG);
    if deliverable.title.trim().is_empty() {
        bail!("`add_deliverable` requires a non-empty `title`");
    }
    if deliverable.acceptance_command().is_empty() {
        bail!("`add_deliverable` requires an `acceptance` command");
    }
    let commit_type = match deliverable.commit_type.trim() {
        "" => default_commit_type(),
        value => crate::harness::CommitType::parse(value)?
            .as_str()
            .to_string(),
    };
    // The increment being planned, unless the harness gives one: agents cannot.
    let increment = match deliverable.increment.is_empty() {
        true => crate::harness::increments::current(dir)?
            .map(|v| v.id)
            .unwrap_or_default(),
        false => deliverable.increment.clone(),
    };
    let deliverable = Deliverable {
        commit_type,
        scope: deliverable.scope.trim().to_string(),
        increment,
        planned_at: crate::harness::outline::head_commit(),
        ..deliverable
    };
    let mut deliverables = load_deliverables(dir)?;
    let id = next_id("D-", deliverables.iter().map(|d| d.id.clone()));
    check_deliverable_dependencies(&deliverables, &id, &deliverable.depends_on)?;
    deliverables.push(Deliverable {
        id: id.clone(),
        tasks: Vec::new(),
        ..deliverable
    });
    save_deliverables(dir, &deliverables)?;
    Ok(id)
}

#[derive(Debug, Default)]
pub struct DeliverableChange {
    pub title: Option<String>,
    pub description: Option<String>,
    pub covers: Option<Vec<String>>,
    pub depends_on: Option<Vec<String>>,
    pub acceptance: Option<String>,
    pub commit_type: Option<String>,
    pub scope: Option<String>,
    pub removes: Option<Vec<String>>,
}

pub fn update_deliverable(dir: &Path, id: &str, change: DeliverableChange) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::BACKLOG);
    let mut deliverables = load_deliverables(dir)?;
    if let Some(depends_on) = &change.depends_on {
        check_deliverable_dependencies(&deliverables, id, depends_on)?;
    }
    let deliverable = deliverable_mut(&mut deliverables, id)?;
    if let Some(title) = change.title.filter(|v| !v.trim().is_empty()) {
        deliverable.title = title;
    }
    if let Some(description) = change.description {
        deliverable.description = description;
    }
    if let Some(covers) = change.covers {
        deliverable.covers = covers;
    }
    if let Some(depends_on) = change.depends_on {
        deliverable.depends_on = depends_on;
    }
    if let Some(value) = change.commit_type.filter(|v| !v.trim().is_empty()) {
        deliverable.commit_type = crate::harness::CommitType::parse(value.trim())?
            .as_str()
            .to_string();
    }
    if let Some(scope) = change.scope {
        deliverable.scope = scope.trim().to_string();
    }
    if let Some(removes) = change.removes {
        deliverable.removes = removes;
    }
    // Planned again: from the increment being designed.
    let status = run::deliverable_run(dir, id)?.status;
    if matches!(
        status,
        DeliverableStatus::Planned | DeliverableStatus::Stale
    ) {
        let increment = crate::harness::increments::current(dir)?;
        deliverable.increment = increment.map(|v| v.id).unwrap_or_default();
        deliverable.planned_at = crate::harness::outline::head_commit();
        run::refresh(dir, id)?;
    }
    let mut event = None;
    let acceptance = change.acceptance.map(|v| v.trim().to_string());
    if let Some(acceptance) = acceptance.filter(|v| !v.is_empty() && *v != deliverable.acceptance) {
        event = Some(format!(
            "acceptance `{}` -> `{acceptance}`",
            deliverable.acceptance
        ));
        deliverable.acceptance = acceptance;
    }
    save_deliverables(dir, &deliverables)?;
    match event {
        Some(event) => run::record_deliverable(dir, id, &event),
        None => Ok(()),
    }
}

/// Refused once one of its tasks is closed, or while another deliverable depends on it.
pub fn remove_deliverable(dir: &Path, id: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::BACKLOG);
    let mut deliverables = load_deliverables(dir)?;
    let deliverable = deliverable_mut(&mut deliverables, id)?.clone();
    let status = run::deliverable_run(dir, id)?.status;
    if !matches!(
        status,
        DeliverableStatus::Planned | DeliverableStatus::Stale
    ) {
        bail!(
            "Deliverable `{id}` locked: it is {}, removal forbidden",
            status.as_str()
        );
    }
    let tasks = load_backlog(dir)?;
    if let Some(task) = tasks
        .iter()
        .find(|t| t.deliverable == id && t.status().is_closed())
    {
        bail!(
            "Deliverable `{id}` locked: its task `{}` is `{}`, removal forbidden",
            task.id,
            task.status().as_str()
        );
    }
    if let Some(other) = deliverables
        .iter()
        .find(|d| d.depends_on.iter().any(|v| v == id))
    {
        bail!(
            "Deliverable `{id}` referenced in the `depends_on` of `{}`, removal forbidden",
            other.id
        );
    }
    deliverables.retain(|d| d.id != id);
    save_deliverables(dir, &deliverables)?;
    for task in &deliverable.tasks {
        run::forget(dir, &task.id)?;
        crate::harness::lead::forget(dir, &task.id);
    }
    run::forget_deliverable(dir, id)
}

fn check_task_dependencies(
    deliverable: &Deliverable,
    task_id: &str,
    depends_on: &[String],
) -> Result<()> {
    for dep in depends_on {
        if dep == task_id {
            bail!("Task `{task_id}` cannot depend on itself");
        }
        if !deliverable.tasks.iter().any(|t| t.id == *dep) {
            bail!(
                "Task `{dep}` is not a task of `{}`: a task depends only on tasks of its own \
                 deliverable, and the deliverable on other deliverables",
                deliverable.id
            );
        }
    }
    Ok(())
}

/// Returns the id it gets, unique across deliverables. `task.id` is ignored.
pub fn add_task(dir: &Path, deliverable_id: &str, task: PlannedTask) -> Result<String> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::BACKLOG);
    if task.title.trim().is_empty() {
        bail!("`add_task` requires a non-empty `title`");
    }
    let mut deliverables = load_deliverables(dir)?;
    let all_ids = deliverables
        .iter()
        .flat_map(|d| d.tasks.iter().map(|t| t.id.clone()));
    let id = next_id("T-", all_ids.collect::<Vec<_>>().into_iter());
    let status = run::deliverable_run(dir, deliverable_id)?.status;
    if !matches!(
        status,
        DeliverableStatus::Planned | DeliverableStatus::Building
    ) {
        bail!(
            "Deliverable `{deliverable_id}` is {}: it takes a task only while planned or \
             building, as a review that asks for changes reopens it",
            status.as_str()
        );
    }
    let deliverable = deliverable_mut(&mut deliverables, deliverable_id)?;
    check_task_dependencies(deliverable, &id, &task.depends_on)?;
    deliverable.tasks.push(PlannedTask {
        id: id.clone(),
        ..task
    });
    save_deliverables(dir, &deliverables)?;
    Ok(id)
}

pub fn change_success_command(dir: &Path, task_id: &str, command: &str) -> Result<()> {
    update_task(dir, task_id, None, None, None, Some(command))
}

/// The deliverable that holds the task, and its position there.
fn locate(deliverables: &[Deliverable], task_id: &str) -> Result<(usize, usize)> {
    for (d, deliverable) in deliverables.iter().enumerate() {
        if let Some(t) = deliverable.tasks.iter().position(|t| t.id == task_id) {
            return Ok((d, t));
        }
    }
    bail!("Task `{task_id}` not found in `backlog.yaml`")
}

pub fn update_task(
    dir: &Path,
    task_id: &str,
    depends_on: Option<&[String]>,
    covers: Option<&[String]>,
    notes: Option<&str>,
    oracle: Option<&str>,
) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::BACKLOG);
    let mut deliverables = load_deliverables(dir)?;
    let (d, t) = locate(&deliverables, task_id)?;
    if let Some(depends_on) = depends_on {
        check_task_dependencies(&deliverables[d], task_id, depends_on)?;
    }
    let task = &mut deliverables[d].tasks[t];
    if let Some(depends_on) = depends_on {
        task.depends_on = depends_on.to_vec();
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
    save_deliverables(dir, &deliverables)?;
    match event {
        Some(event) => run::record(dir, task_id, &event),
        None => Ok(()),
    }
}

/// Refused for a closed task, or one that another task depends on.
pub fn remove_task(dir: &Path, task_id: &str) -> Result<()> {
    let _lock = crate::harness::lock::hold(&crate::harness::lock::BACKLOG);
    let task = read_task(dir, task_id)?;
    if task.status().is_closed() {
        bail!(
            "Task `{task_id}` locked: status `{}`, removal forbidden",
            task.status().as_str()
        );
    }
    let mut deliverables = load_deliverables(dir)?;
    let (d, _) = locate(&deliverables, task_id)?;
    let tasks = &mut deliverables[d].tasks;
    if tasks
        .iter()
        .any(|t| t.id != task_id && t.depends_on.iter().any(|v| v == task_id))
    {
        bail!("Task `{task_id}` referenced in the `depends_on` of another task, removal forbidden");
    }
    tasks.retain(|t| t.id != task_id);
    save_deliverables(dir, &deliverables)?;
    run::forget(dir, task_id)?;
    crate::harness::lead::forget(dir, task_id);
    Ok(())
}

/// What keeps the plan from being locked, each as a sentence. Empty when it can be.
pub fn check_plan(deliverables: &[Deliverable], objectives: &[String]) -> Vec<String> {
    let mut errors = Vec::new();
    if deliverables.is_empty() {
        errors.push("there is no deliverable: add them with `add_deliverable`".to_string());
    }
    let known: BTreeSet<&str> = deliverables.iter().map(|d| d.id.as_str()).collect();
    for deliverable in deliverables {
        let id = &deliverable.id;
        if deliverable.tasks.is_empty() {
            errors.push(format!("{id} has no task"));
        }
        if deliverable.acceptance_command().is_empty() {
            errors.push(format!("{id} has no `acceptance` command"));
        }
        if deliverable.covers.is_empty() && deliverable.removes.is_empty() {
            errors.push(format!("{id} covers no objective"));
        }
        for dep in &deliverable.depends_on {
            if !known.contains(dep.as_str()) {
                errors.push(format!("{id} depends on `{dep}`, which does not exist"));
            }
        }
        let ids: BTreeSet<&str> = deliverable.tasks.iter().map(|t| t.id.as_str()).collect();
        for task in &deliverable.tasks {
            for dep in task.depends_on.iter().filter(|v| !ids.contains(v.as_str())) {
                errors.push(format!(
                    "{} depends on `{dep}`, which is not a task of {id}",
                    task.id
                ));
            }
            let outside: Vec<&str> = task
                .covers
                .iter()
                .filter(|v| !deliverable.covers.contains(v) && !deliverable.removes.contains(v))
                .map(String::as_str)
                .collect();
            if !outside.is_empty() {
                errors.push(format!(
                    "{} covers {}, which {id} does not",
                    task.id,
                    outside.join(", ")
                ));
            }
        }
        for objective in deliverable.covers.iter().chain(&deliverable.removes) {
            let is_covered = deliverable
                .tasks
                .iter()
                .any(|t| t.covers.contains(objective) && t.covers.len() <= MAX_COVERS_PER_TASK);
            if !is_covered {
                errors.push(format!("no task of {id} covers {objective}"));
            }
        }
    }
    if let Some(cycle) = dependency_cycle(deliverables) {
        errors.push(format!("the deliverables depend on each other: {cycle}"));
    }
    for objective in objectives {
        if !deliverables.iter().any(|d| d.covers.contains(objective)) {
            errors.push(format!("no deliverable covers {objective}"));
        }
    }
    errors
}

/// What keeps the plan of `increment` from being locked: each objective it adds or changes is
/// planned from it, as older deliverables were planned from older specs, and each one it
/// removes that a started deliverable delivered is taken out by one of its deliverables.
pub fn check_increment(
    deliverables: &[Deliverable],
    increment: &crate::harness::increments::Increment,
    runs: &BTreeMap<String, DeliverableRun>,
) -> Vec<String> {
    let status = |d: &Deliverable| runs.get(&d.id).map(|v| v.status).unwrap_or_default();
    let mut errors = vec![];
    for deliverable in deliverables
        .iter()
        .filter(|d| status(d) == DeliverableStatus::Stale)
    {
        errors.push(format!(
            "{} is stale, as {} changed some of its objectives: plan it again with \
             `update_deliverable`, or remove it",
            deliverable.id, increment.id
        ));
    }
    let of_it: Vec<&Deliverable> = deliverables
        .iter()
        .filter(|d| d.increment == increment.id)
        .collect();
    for objective in increment.added.iter().chain(&increment.changed) {
        if !of_it.iter().any(|d| d.covers.contains(objective)) {
            errors.push(format!(
                "{objective} is new or changed in {}, and no deliverable planned from it \
                 covers it",
                increment.id
            ));
        }
    }
    let started = |d: &&Deliverable| {
        !matches!(
            status(d),
            DeliverableStatus::Planned | DeliverableStatus::Stale
        )
    };
    for objective in &increment.removed {
        let delivered = deliverables
            .iter()
            .filter(started)
            .any(|d| d.covers.contains(objective));
        if delivered && !of_it.iter().any(|d| d.removes.contains(objective)) {
            errors.push(format!(
                "{objective} was removed in {}, but a deliverable already built it: add a \
                 deliverable that `removes` it",
                increment.id
            ));
        }
    }
    errors
}

/// The planned deliverables whose objectives `increment` changed or removed.
pub fn outdated_by(
    deliverables: &[Deliverable],
    increment: &crate::harness::increments::Increment,
    runs: &BTreeMap<String, DeliverableRun>,
) -> Vec<String> {
    let touched = |d: &&Deliverable| {
        let changed = increment.changed.iter().chain(&increment.removed);
        changed.into_iter().any(|v| d.covers.contains(v))
    };
    let planned = |d: &&Deliverable| {
        runs.get(&d.id).map(|v| v.status).unwrap_or_default() == DeliverableStatus::Planned
    };
    deliverables
        .iter()
        .filter(planned)
        .filter(touched)
        .map(|d| d.id.clone())
        .collect()
}

/// A deliverable that ends up depending on itself, as `D-1 -> D-2 -> D-1`.
fn dependency_cycle(deliverables: &[Deliverable]) -> Option<String> {
    fn visit<'a>(
        id: &'a str,
        deliverables: &'a [Deliverable],
        path: &mut Vec<&'a str>,
        done: &mut BTreeSet<&'a str>,
    ) -> Option<String> {
        if let Some(start) = path.iter().position(|v| *v == id) {
            let mut cycle = path[start..].to_vec();
            cycle.push(id);
            return Some(cycle.join(" -> "));
        }
        if !done.insert(id) {
            return None;
        }
        path.push(id);
        let deliverable = deliverables.iter().find(|d| d.id == id)?;
        for dep in &deliverable.depends_on {
            if let Some(cycle) = visit(dep, deliverables, path, done) {
                return Some(cycle);
            }
        }
        path.pop();
        None
    }
    let mut done = BTreeSet::new();
    for deliverable in deliverables {
        let mut path = Vec::new();
        if let Some(cycle) = visit(&deliverable.id, deliverables, &mut path, &mut done) {
            return Some(cycle);
        }
    }
    None
}

pub fn read_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    load_backlog(dir)?
        .into_iter()
        .find(|t| t.id == task_id)
        .ok_or_else(|| anyhow::anyhow!("Task `{task_id}` not found in `backlog.yaml`"))
}

/// The task must be pending, with its dependencies and earlier deliverables finished.
pub fn validate_dispatch_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    if task_id.trim().is_empty() {
        bail!("a non-empty `task_id` is required for delegation");
    }
    let deliverables = load_deliverables(dir)?;
    let runs = run::load_deliverable_runs(dir)?;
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
    let unresolved = waits_for(task, &tasks, &deliverables, &runs);
    if !unresolved.is_empty() {
        bail!(
            "Task `{task_id}` not dispatchable: unresolved dependencies ({})",
            unresolved.join(", ")
        );
    }
    Ok(task.clone())
}

/// What the backlogger is given: the deliverable it works on, and the tasks it already has.
pub fn describe_deliverable(deliverable: &Deliverable, tasks: &[BacklogTask]) -> String {
    let id = &deliverable.id;
    let mut text = format!("## Deliverable {id}: {}\n", deliverable.title);
    if !deliverable.description.trim().is_empty() {
        text += &format!("\n{}\n", deliverable.description.trim());
    }
    text += &format!("\n**Covers**: {}\n", deliverable.covers.join(", "));
    text += &format!("\n**Acceptance command**: {}\n", deliverable.acceptance);
    if !deliverable.depends_on.is_empty() {
        let earlier = deliverable.depends_on.join(", ");
        text += &format!("\n**Built after**: {earlier}\n");
    }
    text += "\n**Its tasks**:";
    let of_it: Vec<&BacklogTask> = tasks.iter().filter(|t| t.deliverable == *id).collect();
    if of_it.is_empty() {
        text += " none yet\n";
    }
    for task in of_it {
        let covers = task.covers.join(", ");
        let status = task.status().as_str();
        text += &format!(
            "\n- {} ({status}, covers {covers}): {}",
            task.id, task.title
        );
    }
    text + "\n"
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

/// Puts `tasks` in a single deliverable `D-1`, which covers what they cover and accepts
/// with `true`.
#[cfg(test)]
pub fn save_tasks(dir: &Path, tasks: &[PlannedTask]) -> Result<()> {
    let mut covers: Vec<String> = tasks.iter().flat_map(|t| t.covers.clone()).collect();
    covers.sort();
    covers.dedup();
    let deliverable = Deliverable {
        id: "D-1".to_string(),
        title: "everything".to_string(),
        covers,
        acceptance: "true".to_string(),
        tasks: tasks.to_vec(),
        ..Default::default()
    };
    save_deliverables(dir, &[deliverable])
}

/// [`save_tasks`], then the statuses, as the harness would have set them.
#[cfg(test)]
pub fn seed_backlog(dir: &Path, tasks: &[(PlannedTask, TaskStatus)]) -> Result<()> {
    let plan: Vec<PlannedTask> = tasks.iter().map(|(v, _)| v.clone()).collect();
    save_tasks(dir, &plan)?;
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
        Deliverable, PlannedTask, accept_task, add_deliverable, add_task,
        all_deliverables_finished, all_tasks_done, build_task_context, check_plan, load_backlog,
        load_deliverables, mark_task_done, next_deliverable, next_pending_task, planned,
        remove_deliverable, remove_task, seed_backlog, validate_dispatch_task,
    };
    use crate::harness::run::{self, TaskStatus};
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

    fn deliverable(title: &str, covers: &[&str], depends_on: &[&str]) -> Deliverable {
        Deliverable {
            title: title.into(),
            covers: covers.iter().map(|v| v.to_string()).collect(),
            depends_on: depends_on.iter().map(|v| v.to_string()).collect(),
            acceptance: "cargo test".into(),
            ..Default::default()
        }
    }

    fn covering(title: &str, covers: &[&str], depends_on: &[&str]) -> PlannedTask {
        PlannedTask {
            covers: covers.iter().map(|v| v.to_string()).collect(),
            ..planned("", title, depends_on)
        }
    }

    #[test]
    fn a_deliverable_is_built_after_those_it_depends_on() {
        let dir = tmp_dir("order");
        add_deliverable(&dir, deliverable("first", &["OBJ-1"], &[])).unwrap();
        add_deliverable(&dir, deliverable("second", &["OBJ-2"], &["D-1"])).unwrap();
        assert_eq!(
            add_task(&dir, "D-2", covering("b", &["OBJ-2"], &[])).unwrap(),
            "T-1"
        );
        assert_eq!(
            add_task(&dir, "D-1", covering("a", &["OBJ-1"], &[])).unwrap(),
            "T-2"
        );
        let crossing = add_task(&dir, "D-2", covering("c", &["OBJ-2"], &["T-2"]));
        assert!(crossing.unwrap_err().to_string().contains("own"));
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-2");
        let err = validate_dispatch_task(&dir, "T-1").unwrap_err();
        assert!(err.to_string().contains("D-1"), "{err}");
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
        run::start_deliverable(&dir, "D-1", "base").unwrap();
        mark_task_done(&dir, "T-2").unwrap();
        // Its tasks are closed, but its acceptance has not passed yet.
        assert!(next_pending_task(&dir).unwrap().is_none());
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
        assert!(remove_deliverable(&dir, "D-1").is_err());
        run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
        run::start_review(&dir, "D-1").unwrap();
        assert!(add_task(&dir, "D-1", covering("late", &["OBJ-1"], &[])).is_err());
        assert_eq!(
            run::reopen_deliverable(&dir, "D-1", &["OBJ-1: wrong".into()]).unwrap(),
            1
        );
        assert_eq!(
            add_task(&dir, "D-1", covering("fix", &["OBJ-1"], &[])).unwrap(),
            "T-3"
        );
        mark_task_done(&dir, "T-3").unwrap();
        run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
        run::start_review(&dir, "D-1").unwrap();
        run::approve_deliverable(&dir, "D-1").unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-2");
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-1");
        let tasks = load_backlog(&dir).unwrap();
        assert_eq!(tasks[0].deliverable, "D-1");
        assert!(!all_deliverables_finished(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deliverable_goes_only_while_nothing_of_it_is_done_or_needed() {
        let dir = tmp_dir("remove");
        add_deliverable(&dir, deliverable("first", &["OBJ-1"], &[])).unwrap();
        add_deliverable(&dir, deliverable("second", &["OBJ-2"], &["D-1"])).unwrap();
        add_task(&dir, "D-1", covering("a", &["OBJ-1"], &[])).unwrap();
        assert!(
            remove_deliverable(&dir, "D-1")
                .unwrap_err()
                .to_string()
                .contains("D-2")
        );
        mark_task_done(&dir, "T-1").unwrap();
        remove_deliverable(&dir, "D-2").unwrap();
        assert!(
            remove_deliverable(&dir, "D-1")
                .unwrap_err()
                .to_string()
                .contains("done")
        );
        assert_eq!(load_deliverables(&dir).unwrap().len(), 1);
        let missing = Deliverable {
            acceptance: " ".into(),
            ..deliverable("third", &["OBJ-3"], &[])
        };
        assert!(add_deliverable(&dir, missing).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_plan_is_locked_only_when_complete() {
        let objectives = [
            "OBJ-1".to_string(),
            "OBJ-2".to_string(),
            "OBJ-3".to_string(),
        ];
        let mut first = deliverable("first", &["OBJ-1", "OBJ-2"], &["D-2"]);
        first.id = "D-1".into();
        first.tasks = vec![PlannedTask {
            id: "T-1".into(),
            ..covering("a", &["OBJ-1", "OBJ-9"], &["T-7"])
        }];
        let mut second = deliverable("second", &["OBJ-3"], &["D-1"]);
        second.id = "D-2".into();
        second.acceptance = String::new();
        let errors = check_plan(&[first.clone(), second.clone()], &objectives);
        for expected in [
            "D-2 has no task",
            "D-2 has no `acceptance` command",
            "T-1 depends on `T-7`, which is not a task of D-1",
            "T-1 covers OBJ-9, which D-1 does not",
            "no task of D-1 covers OBJ-2",
            "the deliverables depend on each other: D-1 -> D-2 -> D-1",
        ] {
            assert!(
                errors.iter().any(|v| v == expected),
                "{expected}: {errors:#?}"
            );
        }
        first.depends_on.clear();
        first.covers = vec!["OBJ-1".into()];
        first.tasks[0] = PlannedTask {
            id: "T-1".into(),
            ..covering("a", &["OBJ-1"], &[])
        };
        let errors = check_plan(&[first.clone()], &objectives);
        assert_eq!(
            errors,
            ["no deliverable covers OBJ-2", "no deliverable covers OBJ-3"]
        );
        assert!(check_plan(&[first], &objectives[..1]).is_empty());
        assert!(!check_plan(&[], &[]).is_empty());
    }

    #[test]
    fn a_deliverable_says_the_type_and_scope_of_its_commit() {
        use super::{DeliverableChange, update_deliverable};
        let dir = tmp_dir("commit-type");
        add_deliverable(&dir, deliverable("first", &["OBJ-1"], &[])).unwrap();
        let typed = Deliverable {
            commit_type: "refactor".into(),
            scope: " cart ".into(),
            ..deliverable("second", &["OBJ-2"], &[])
        };
        add_deliverable(&dir, typed).unwrap();
        let wrong = Deliverable {
            commit_type: "feature".into(),
            ..deliverable("third", &["OBJ-3"], &[])
        };
        assert!(add_deliverable(&dir, wrong).is_err());
        let change = DeliverableChange {
            commit_type: Some("fix".into()),
            ..Default::default()
        };
        update_deliverable(&dir, "D-1", change).unwrap();
        let deliverables = load_deliverables(&dir).unwrap();
        assert_eq!(deliverables[0].commit_type, "fix");
        assert_eq!(
            (
                deliverables[1].commit_type.as_str(),
                deliverables[1].scope.as_str()
            ),
            ("refactor", "cart")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_backlog_reads_well_in_an_editor() {
        let dir = tmp_dir("spaced");
        add_deliverable(&dir, deliverable("first", &["OBJ-1"], &[])).unwrap();
        add_deliverable(&dir, deliverable("second", &["OBJ-2"], &[])).unwrap();
        add_task(&dir, "D-1", covering("a", &["OBJ-1"], &[])).unwrap();
        add_task(&dir, "D-1", covering("b", &["OBJ-1"], &[])).unwrap();
        let text = fs::read_to_string(dir.join("backlog.yaml")).unwrap();
        assert!(text.contains("\n\n- id: D-2"), "{text}");
        assert!(text.contains("\n\n  - id: T-2"), "{text}");
        assert!(text.contains("tasks:\n  - id: T-1"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }
}
