//! `backlog.yaml`: the plan, as atomic tasks `T-x`. The planner and the backlogger write it,
//! and every write also records its checksum in `state.yaml`, which `changed_files`
//! compares. What happens to each task is in `run.yaml`, which only the harness writes.

use crate::domain::harness::yaml_text::to_spaced_yaml;
use crate::infra::harness::board::copies::{self, write_document};
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::{DeliverableRun, DeliverableStatus, TaskRun, TaskStatus};
use crate::infra::harness::board::state::record_checksum;
use crate::infra::harness::lane::Actor;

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
    /// Durable exploration file names (from `explorations/pinned/`) attached as context for
    /// this deliverable's execution tasks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explorations: Vec<String>,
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

/// Returns true when `name` is a safe plain file stem inside `explorations/pinned/`.
pub(crate) fn is_plain_exploration_name(name: &str) -> bool {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
        || name.contains("..")
    {
        return false;
    }
    let mut components = std::path::Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

/// Normalizes and validates a single exploration name from tool input.
/// Strips an optional leading `pinned/` and a single trailing `.md`.
pub(crate) fn normalize_exploration_name(raw: &str) -> Result<Option<String>> {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix("pinned/").unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix(".md").unwrap_or(trimmed).trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !is_plain_exploration_name(trimmed) {
        bail!(
            "Invalid exploration name `{raw}`: expected a plain file name without path separators or `..`"
        );
    }
    Ok(Some(trimmed.to_string()))
}

/// Validates and deduplicates exploration names attached to a deliverable.
pub(crate) fn clean_exploration_names(names: Vec<String>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for raw in names {
        let Some(name) = normalize_exploration_name(&raw)? else {
            continue;
        };
        if !out.iter().any(|v| v == &name) {
            out.push(name);
        }
    }
    Ok(out)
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
    /// True when the task only validates existing behavior via its `oracle` and is not expected
    /// to edit code unless the oracle fails.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub validation_only: bool,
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

/// Parses the deliverables section from `backlog.yaml` text.
pub(crate) fn parse_deliverables(text: &str) -> Result<Vec<Deliverable>> {
    let backlog: Backlog = serde_yaml_ng::from_str(text)?;
    Ok(backlog.deliverables)
}

/// The plan alone, to change it.
pub fn load_deliverables(dir: &Path) -> Result<Vec<Deliverable>> {
    let path = backlog_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    parse_deliverables(&text).with_context(|| format!("Malformed `{}`", path.display()))
}

pub fn save_deliverables(dir: &Path, deliverables: &[Deliverable]) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let backlog = Backlog {
        deliverables: deliverables.to_vec(),
    };
    let before = read_to_string(backlog_path(dir)).ok();
    let text = to_spaced_yaml(&backlog, BACKLOG_FILE)?;
    write_document(dir, BACKLOG_FILE, &text)?;
    copies::refresh(dir, copies::DELIVERABLE_COPY, |known| {
        refreshed_deliverable(known, before.as_deref()?, &text)
    })?;
    record_checksum(dir, BACKLOG_FILE)?;
    Ok(())
}

/// The new copy of the deliverable that `known` holds, if it was as in `before`.
fn refreshed_deliverable(known: &str, before: &str, after: &str) -> Option<String> {
    let id = serde_yaml_ng::from_str::<Deliverable>(known).ok()?.id;
    let as_copy = |text| {
        let deliverables = parse_deliverables(text).ok()?;
        let deliverable = deliverables.iter().find(|d| d.id == id)?;
        serde_yaml_ng::to_string(deliverable).ok()
    };
    if as_copy(before)? != known {
        return None;
    }
    as_copy(after)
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
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::BACKLOG);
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
    let is_finished = |d: &Deliverable| runs.get(&d.id).is_some_and(|v| v.status.is_closed());
    Ok(!deliverables.is_empty() && deliverables.iter().all(is_finished))
}

/// Whether Plan still has unreleased (`drafting`) or invalidated (`stale`) deliverables.
pub fn has_pending_plan_deliverables(dir: &Path) -> Result<bool> {
    let deliverables = load_deliverables(dir)?;
    let runs = run::load_deliverable_runs(dir)?;
    Ok(deliverables.iter().any(|d| {
        runs.get(&d.id).is_some_and(|r| {
            matches!(
                r.status,
                DeliverableStatus::Drafting | DeliverableStatus::Stale
            )
        })
    }))
}

fn is_successful(id: &str, tasks: &[BacklogTask]) -> bool {
    tasks
        .iter()
        .any(|o| o.id == id && o.status().is_successful())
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
        .filter(|dep| !is_successful(dep, tasks))
        .cloned()
        .collect();
    if let Some(deliverable) = deliverables.iter().find(|d| d.id == task.deliverable) {
        let earlier = unfinished(&deliverable.depends_on, runs);
        waits.extend(earlier.into_iter().map(String::from));
    }
    waits
}

/// The deliverable to work on: the one being built or reviewed, or else the first one
/// released (`planned`) whose dependencies are finished.
pub fn next_deliverable(dir: &Path) -> Result<Option<Deliverable>> {
    let runs = run::load_deliverable_runs(dir)?;
    let status = |d: &Deliverable| runs.get(&d.id).map(|v| v.status).unwrap_or_default();
    let deliverables = load_deliverables(dir)?;
    let in_progress = |d: &&Deliverable| {
        let status = status(d);
        !matches!(
            status,
            DeliverableStatus::Drafting
                | DeliverableStatus::Planned
                | DeliverableStatus::Stale
                | DeliverableStatus::Superseded
        ) && !status.is_finished()
    };
    if let Some(current) = deliverables.iter().find(in_progress) {
        return Ok(Some(current.clone()));
    }
    let ready = deliverables.iter().find(|d| {
        status(d) == DeliverableStatus::Planned && unfinished(&d.depends_on, &runs).is_empty()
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
            && runs.get(&t.deliverable).is_none_or(|run| {
                !matches!(
                    run.status,
                    DeliverableStatus::Drafting
                        | DeliverableStatus::Stale
                        | DeliverableStatus::Superseded
                )
            })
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

fn id_max(prefix: &str, ids: impl Iterator<Item = String>) -> u64 {
    ids.filter_map(|id| id.strip_prefix(prefix).and_then(|r| r.parse::<u64>().ok()))
        .max()
        .unwrap_or(0)
}

struct MutationLocks {
    _backlog: crate::infra::harness::board::lock::Guard,
    _state: crate::infra::harness::board::lock::Guard,
    _increments: crate::infra::harness::board::lock::Guard,
    _run: crate::infra::harness::board::lock::Guard,
}

/// One consistent order for plan mutation and checksum/increment/run updates.
fn mutation_locks() -> MutationLocks {
    let backlog =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::BACKLOG);
    let state =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
    let increments =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INCREMENTS);
    let run = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    MutationLocks {
        _backlog: backlog,
        _state: state,
        _increments: increments,
        _run: run,
    }
}

fn ensure_plan_target(
    actor: &Actor,
    dir: &Path,
    id: &str,
    status: crate::infra::harness::board::run::DeliverableStatus,
) -> Result<()> {
    match actor.lane {
        crate::infra::harness::lane::Lane::Plan => {
            if !matches!(
                status,
                DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
            ) {
                bail!(
                    "Deliverable `{id}` is {}: active or completed EXEC work is frozen; create follow-up work in the new increment",
                    status.as_str()
                );
            }
        }
        crate::infra::harness::lane::Lane::Build => {
            if matches!(
                status,
                DeliverableStatus::Drafting
                    | DeliverableStatus::Stale
                    | DeliverableStatus::Superseded
            ) {
                bail!(
                    "Deliverable `{id}` is {}: Exec cannot mutate deliverables owned by Plan",
                    status.as_str()
                );
            }
            if let Some(active) = crate::infra::harness::board::run::building_deliverable(dir)?
                && active != id
            {
                bail!("Deliverable `{id}` is not the active Exec deliverable (`{active}`)");
            }
        }
        crate::infra::harness::lane::Lane::Design => {}
    }
    Ok(())
}

fn ensure_supersensible(
    actor: &Actor,
    dir: &Path,
    id: &str,
    status: crate::infra::harness::board::run::DeliverableStatus,
) -> Result<()> {
    if status == DeliverableStatus::Superseded
        && actor.lane != crate::infra::harness::lane::Lane::Build
    {
        return Ok(());
    }
    ensure_plan_target(actor, dir, id, status)?;
    if !matches!(
        status,
        DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
    ) {
        bail!(
            "Deliverable `{id}` is {}: only drafting, planned, or stale work can be superseded",
            status.as_str()
        );
    }
    Ok(())
}

fn ensure_new_increment(actor: &Actor, increment: &str) -> Result<()> {
    if actor.lane == crate::infra::harness::lane::Lane::Plan
        && let Some(active) = actor.planning.as_deref()
        && active != increment
    {
        bail!("New deliverables belong to {active}, not {increment}");
    }
    Ok(())
}

fn deliverable_mut<'a>(
    deliverables: &'a mut [Deliverable],
    id: &str,
) -> Result<&'a mut Deliverable> {
    let found = deliverables.iter_mut().find(|d| d.id == id);
    found.ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.yaml`"))
}

fn check_deliverable_dependencies(
    dir: &Path,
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
        if run::deliverable_run(dir, dep)?.status.is_superseded() {
            bail!("Deliverable `{dep}` is superseded and cannot satisfy a dependency");
        }
    }
    Ok(())
}

/// Returns the id it gets. `deliverable.id` and `deliverable.tasks` are ignored: the
/// backlogger adds the tasks.
pub fn add_deliverable(actor: &Actor, dir: &Path, deliverable: Deliverable) -> Result<String> {
    add_deliverable_inner(actor, dir, deliverable, true)
}

/// Harness-owned follow-up work, assigned explicitly to its new increment.
pub fn add_followup_deliverable(
    actor: &Actor,
    dir: &Path,
    mut deliverable: Deliverable,
    increment: String,
) -> Result<String> {
    deliverable.increment = increment;
    add_deliverable_inner(actor, dir, deliverable, false)
}

fn add_deliverable_inner(
    actor: &Actor,
    dir: &Path,
    deliverable: Deliverable,
    check_owner: bool,
) -> Result<String> {
    let _locks = mutation_locks();
    if deliverable.title.trim().is_empty() {
        bail!("`add_deliverable` requires a non-empty `title`");
    }
    if deliverable.acceptance_command().is_empty() {
        bail!("`add_deliverable` requires an `acceptance` command");
    }
    let commit_type = match deliverable.commit_type.trim() {
        "" => default_commit_type(),
        value => crate::domain::harness::commit::CommitType::parse(value)?
            .as_str()
            .to_string(),
    };
    // The increment being planned, unless the harness gives one: agents cannot.
    let increment = match deliverable.increment.is_empty() {
        true => {
            crate::infra::harness::board::increments::planning_id(actor, dir)?.unwrap_or_default()
        }
        false => deliverable.increment.clone(),
    };
    if check_owner {
        ensure_new_increment(actor, &increment)?;
    }
    let deliverable = Deliverable {
        commit_type,
        scope: deliverable.scope.trim().to_string(),
        explorations: clean_exploration_names(deliverable.explorations)?,
        increment,
        planned_at: crate::infra::sys::git::head_commit(),
        ..deliverable
    };
    let mut deliverables = load_deliverables(dir)?;
    let id = run::allocate_deliverable_id(
        dir,
        id_max("D-", deliverables.iter().map(|d| d.id.clone())),
        |id| check_deliverable_dependencies(dir, &deliverables, id, &deliverable.depends_on),
    )?;
    deliverables.push(Deliverable {
        id: id.clone(),
        tasks: Vec::new(),
        ..deliverable
    });
    save_deliverables(dir, &deliverables)?;
    if actor.lane == crate::infra::harness::lane::Lane::Plan {
        run::set_deliverable_drafting(dir, &id)?;
    }
    Ok(id)
}

#[derive(Debug, Default)]
pub struct DeliverableChange {
    pub title: Option<String>,
    pub description: Option<String>,
    pub covers: Option<Vec<String>>,
    pub depends_on: Option<Vec<String>>,
    pub explorations: Option<Vec<String>>,
    pub acceptance: Option<String>,
    pub commit_type: Option<String>,
    pub scope: Option<String>,
    pub removes: Option<Vec<String>>,
}

pub fn update_deliverable(
    actor: &Actor,
    dir: &Path,
    id: &str,
    change: DeliverableChange,
) -> Result<()> {
    let _locks = mutation_locks();
    let status = run::deliverable_run(dir, id)?.status;
    ensure_plan_target(actor, dir, id, status)?;
    let mut deliverables = load_deliverables(dir)?;
    if let Some(depends_on) = &change.depends_on {
        check_deliverable_dependencies(dir, &deliverables, id, depends_on)?;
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
    if let Some(explorations) = change.explorations {
        deliverable.explorations = clean_exploration_names(explorations)?;
    }
    if let Some(value) = change.commit_type.filter(|v| !v.trim().is_empty()) {
        deliverable.commit_type = crate::domain::harness::commit::CommitType::parse(value.trim())?
            .as_str()
            .to_string();
    }
    if let Some(scope) = change.scope {
        deliverable.scope = scope.trim().to_string();
    }
    if let Some(removes) = change.removes {
        deliverable.removes = removes;
    }
    // Plan and direct planning callers replan; Build preserves ownership.
    if matches!(
        status,
        DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
    ) && actor.lane != crate::infra::harness::lane::Lane::Build
    {
        let increment = crate::infra::harness::board::increments::planning_id(actor, dir)?;
        deliverable.increment = increment.unwrap_or_default();
        deliverable.planned_at = crate::infra::sys::git::head_commit();
        if actor.lane == crate::infra::harness::lane::Lane::Plan {
            run::set_deliverable_drafting(dir, id)?;
        } else {
            run::refresh(dir, id)?;
        }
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

/// Releases a drafted deliverable so Exec can pick it up immediately without waiting for
/// the rest of the increment's deliverables.
pub fn release_deliverable(dir: &Path, id: &str, build_running: &dyn Fn() -> bool) -> Result<()> {
    let _locks = mutation_locks();
    let mut deliverables = load_deliverables(dir)?;
    let deliverable_runs = run::load_deliverable_runs(dir)?;
    let task_runs = run::load_runs(dir)?;
    let deliverable = deliverables
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.yaml`"))?;
    let status = deliverable_runs
        .get(id)
        .map(|v| v.status)
        .unwrap_or_default();
    if status == DeliverableStatus::Planned {
        return Ok(());
    }
    if status != DeliverableStatus::Drafting {
        bail!(
            "Deliverable `{id}` is {}: only a drafting deliverable can be released (call `update_deliverable` first if it is stale)",
            status.as_str()
        );
    }
    let errors = check_deliverable_ready(&deliverables, deliverable, &deliverable_runs, &task_runs);
    if !errors.is_empty() {
        bail!(
            "`release_deliverable` rejected for `{id}`:\n- {}",
            errors.join("\n- ")
        );
    }
    let deliverable = deliverable_mut(&mut deliverables, id)?;
    deliverable.planned_at = crate::infra::sys::git::head_commit();
    save_deliverables(dir, &deliverables)?;
    run::release_deliverable(dir, id)?;
    if !build_running()
        && dir.join("review.md").exists()
        && crate::infra::harness::board::state::simple_state(dir, "review.md")?.verdict
            != Some(crate::infra::harness::board::state::Verdict::Pending)
    {
        crate::infra::harness::board::state::set_state(
            dir,
            "review.md",
            &[("verdict", "PENDING")],
        )?;
    }
    Ok(())
}

/// Supersedes a not-started deliverable and its pending tasks, preserving every entry.
pub fn remove_deliverable(actor: &Actor, dir: &Path, id: &str) -> Result<()> {
    let _locks = mutation_locks();
    let deliverables = load_deliverables(dir)?;
    let deliverable = deliverables
        .iter()
        .find(|d| d.id == id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.yaml`"))?;
    let status = run::deliverable_run(dir, id)?.status;
    ensure_supersensible(actor, dir, id, status)?;
    let tasks = load_backlog(dir)?;
    if let Some(task) = tasks
        .iter()
        .find(|t| t.deliverable == id && t.status().is_closed() && !t.status().is_superseded())
    {
        bail!(
            "Deliverable `{id}` locked: its task `{}` is `{}`, supersession forbidden",
            task.id,
            task.status().as_str()
        );
    }
    for task in &deliverable.tasks {
        if run::task_run(dir, &task.id)?.status == TaskStatus::Pending {
            run::supersede_task(dir, &task.id)?;
        }
    }
    run::supersede_deliverable(dir, id)
}

fn check_task_dependencies(
    dir: &Path,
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
        if run::task_run(dir, dep)?.status.is_superseded() {
            bail!("Task `{dep}` is superseded and cannot satisfy a dependency");
        }
    }
    Ok(())
}

/// Returns the id it gets, unique across deliverables. `task.id` is ignored.
pub fn add_task(
    actor: &Actor,
    dir: &Path,
    deliverable_id: &str,
    task: PlannedTask,
) -> Result<String> {
    let _locks = mutation_locks();
    if task.title.trim().is_empty() {
        bail!("`add_task` requires a non-empty `title`");
    }
    let status = run::deliverable_run(dir, deliverable_id)?.status;
    ensure_plan_target(actor, dir, deliverable_id, status)?;
    let plan_lane = actor.lane == crate::infra::harness::lane::Lane::Plan;
    let allowed = matches!(
        (plan_lane, status),
        (
            true,
            DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
        ) | (
            false,
            DeliverableStatus::Planned | DeliverableStatus::Building
        )
    );
    if !allowed {
        bail!(
            "Deliverable `{deliverable_id}` is {}: it cannot take a task in this lane and state",
            status.as_str()
        );
    }
    let mut deliverables = load_deliverables(dir)?;
    let all_ids = deliverables
        .iter()
        .flat_map(|d| d.tasks.iter().map(|t| t.id.clone()));
    let minimum = id_max("T-", all_ids);
    let deliverable = deliverable_mut(&mut deliverables, deliverable_id)?;
    let id = run::allocate_task_id(dir, minimum, |id| {
        check_task_dependencies(dir, deliverable, id, &task.depends_on)
    })?;
    deliverable.tasks.push(PlannedTask {
        id: id.clone(),
        ..task
    });
    save_deliverables(dir, &deliverables)?;
    if plan_lane && status != DeliverableStatus::Drafting {
        run::set_deliverable_drafting(dir, deliverable_id)?;
    }
    Ok(id)
}

#[derive(Debug, Default)]
pub struct TaskChange {
    pub title: Option<String>,
    pub description: Option<String>,
    pub depends_on: Option<Vec<String>>,
    pub covers: Option<Vec<String>>,
    pub notes: Option<String>,
    pub oracle: Option<String>,
    pub validation_only: Option<bool>,
}

/// Explicit user action to replace a pending task's success command (even after the task started).
/// Returns `true` when the command actually changed.
pub fn change_success_command(
    actor: &Actor,
    dir: &Path,
    task_id: &str,
    command: &str,
) -> Result<bool> {
    let command = command.trim();
    if command.is_empty() {
        bail!("Task `{task_id}`: success command cannot be empty");
    }
    let _locks = mutation_locks();
    let task = read_task(dir, task_id)?;
    let live = run::task_run(dir, task_id)?;
    if live.status != TaskStatus::Pending {
        bail!(
            "Task `{task_id}` is `{}`: only a pending task can be updated",
            live.status.as_str()
        );
    }
    let status = run::deliverable_run(dir, &task.deliverable)?.status;
    ensure_plan_target(actor, dir, &task.deliverable, status)?;
    let mut deliverables = load_deliverables(dir)?;
    let (d, t) = locate(&deliverables, task_id)?;
    let task_entry = &mut deliverables[d].tasks[t];
    if command == task_entry.oracle {
        return Ok(false);
    }
    let event = format!("oracle `{}` -> `{command}`", task_entry.oracle);
    task_entry.oracle = command.to_string();
    save_deliverables(dir, &deliverables)?;
    if actor.lane == crate::infra::harness::lane::Lane::Plan
        && status != DeliverableStatus::Drafting
    {
        run::set_deliverable_drafting(dir, &task.deliverable)?;
    }
    run::record(dir, task_id, &event)?;
    Ok(true)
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

/// Updates a pending, unstarted task and returns the names of the fields that actually changed.
pub fn update_task(
    actor: &Actor,
    dir: &Path,
    task_id: &str,
    change: TaskChange,
) -> Result<Vec<&'static str>> {
    let _locks = mutation_locks();
    let task = read_task(dir, task_id)?;
    let live = run::task_run(dir, task_id)?;
    if live.status != TaskStatus::Pending {
        bail!(
            "Task `{task_id}` is `{}`: only a pending task can be updated",
            live.status.as_str()
        );
    }
    if live.outline.is_some() {
        bail!("Task `{task_id}` has already started: a started task cannot be updated");
    }
    let status = run::deliverable_run(dir, &task.deliverable)?.status;
    ensure_plan_target(actor, dir, &task.deliverable, status)?;
    if let Some(title) = change.title.as_deref()
        && title.trim().is_empty()
    {
        bail!("Task `{task_id}`: `title` cannot be empty");
    }
    let mut deliverables = load_deliverables(dir)?;
    let (d, t) = locate(&deliverables, task_id)?;
    if let Some(depends_on) = &change.depends_on
        && *depends_on != deliverables[d].tasks[t].depends_on
    {
        check_task_dependencies(dir, &deliverables[d], task_id, depends_on)?;
    }
    let task_entry = &mut deliverables[d].tasks[t];
    let mut changed = Vec::new();
    if let Some(title) = change.title.as_deref().map(str::trim)
        && title != task_entry.title
    {
        task_entry.title = title.to_string();
        changed.push("title");
    }
    if let Some(description) = change.description
        && description != task_entry.description
    {
        task_entry.description = description;
        changed.push("description");
    }
    if let Some(depends_on) = change.depends_on
        && depends_on != task_entry.depends_on
    {
        task_entry.depends_on = depends_on;
        changed.push("depends_on");
    }
    if let Some(covers) = change.covers
        && covers != task_entry.covers
    {
        task_entry.covers = covers;
        changed.push("covers");
    }
    if let Some(notes) = change.notes
        && !notes.trim().is_empty()
        && notes != task_entry.notes
    {
        task_entry.notes = notes;
        changed.push("notes");
    }
    if let Some(validation_only) = change.validation_only
        && validation_only != task_entry.validation_only
    {
        task_entry.validation_only = validation_only;
        changed.push("validation_only");
    }
    let mut event = None;
    if let Some(oracle) = change
        .oracle
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != task_entry.oracle)
    {
        event = Some(format!("oracle `{}` -> `{oracle}`", task_entry.oracle));
        task_entry.oracle = oracle.to_string();
        changed.push("oracle");
    }
    if changed.is_empty() {
        return Ok(changed);
    }
    save_deliverables(dir, &deliverables)?;
    if actor.lane == crate::infra::harness::lane::Lane::Plan
        && status != DeliverableStatus::Drafting
    {
        run::set_deliverable_drafting(dir, &task.deliverable)?;
    }
    if let Some(event) = event {
        run::record(dir, task_id, &event)?;
    }
    Ok(changed)
}

/// Supersedes a pending task without removing it or its execution history.
pub fn remove_task(actor: &Actor, dir: &Path, task_id: &str) -> Result<()> {
    let _locks = mutation_locks();
    let task = read_task(dir, task_id)?;
    let live_status = run::task_run(dir, task_id)?.status;
    if live_status.is_closed() && !live_status.is_superseded() {
        bail!(
            "Task `{task_id}` locked: status `{}`, supersession forbidden",
            live_status.as_str()
        );
    }
    let status = run::deliverable_run(dir, &task.deliverable)?.status;
    if actor.lane == crate::infra::harness::lane::Lane::Build {
        if status != DeliverableStatus::Building {
            ensure_supersensible(actor, dir, &task.deliverable, status)?;
        }
    } else {
        ensure_supersensible(actor, dir, &task.deliverable, status)?;
        if actor.lane == crate::infra::harness::lane::Lane::Plan
            && !matches!(
                status,
                DeliverableStatus::Drafting | DeliverableStatus::Superseded
            )
        {
            run::set_deliverable_drafting(dir, &task.deliverable)?;
        }
    }
    run::supersede_task(dir, task_id)
}

/// What keeps the plan from being locked, each as a sentence. Empty when it can be.
#[cfg(test)]
pub fn check_plan(deliverables: &[Deliverable], objectives: &[String]) -> Vec<String> {
    check_plan_with_status(deliverables, objectives, &BTreeMap::new(), &BTreeMap::new())
}

/// As `check_plan`, with execution statuses so superseded work does not count as coverage.
fn check_deliverable_fields(
    deliverable: &Deliverable,
    known: &BTreeSet<&str>,
    deliverable_runs: &BTreeMap<String, DeliverableRun>,
    task_runs: &BTreeMap<String, TaskRun>,
    errors: &mut Vec<String>,
) {
    let id = &deliverable.id;
    if !deliverable.tasks.iter().any(|task| {
        !task_runs
            .get(&task.id)
            .is_some_and(|run| run.status.is_superseded())
    }) {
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
        if deliverable_runs
            .get(dep)
            .is_some_and(|run| run.status.is_superseded())
        {
            errors.push(format!("{id} depends on superseded `{dep}`"));
        }
    }
    let ids: BTreeSet<&str> = deliverable.tasks.iter().map(|t| t.id.as_str()).collect();
    for task in deliverable.tasks.iter().filter(|task| {
        !task_runs
            .get(&task.id)
            .is_some_and(|run| run.status.is_superseded())
    }) {
        for dep in task.depends_on.iter().filter(|v| !ids.contains(v.as_str())) {
            errors.push(format!(
                "{} depends on `{dep}`, which is not a task of {id}",
                task.id
            ));
        }
        for dep in &task.depends_on {
            if task_runs
                .get(dep)
                .is_some_and(|run| run.status.is_superseded())
            {
                errors.push(format!("{} depends on superseded `{dep}`", task.id));
            }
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
        let is_covered = deliverable.tasks.iter().any(|t| {
            !task_runs
                .get(&t.id)
                .is_some_and(|run| run.status.is_superseded())
                && t.covers.contains(objective)
                && t.covers.len() <= MAX_COVERS_PER_TASK
        });
        if !is_covered {
            errors.push(format!("no task of {id} covers {objective}"));
        }
    }
}

fn check_deliverable_ready(
    deliverables: &[Deliverable],
    deliverable: &Deliverable,
    deliverable_runs: &BTreeMap<String, DeliverableRun>,
    task_runs: &BTreeMap<String, TaskRun>,
) -> Vec<String> {
    let known: BTreeSet<&str> = deliverables.iter().map(|d| d.id.as_str()).collect();
    let mut errors = Vec::new();
    check_deliverable_fields(
        deliverable,
        &known,
        deliverable_runs,
        task_runs,
        &mut errors,
    );
    if let Some(cycle) = dependency_cycle(deliverables) {
        errors.push(format!("the deliverables depend on each other: {cycle}"));
    }
    errors
}

/// As `check_plan`, with execution statuses so superseded work does not count as coverage.
pub fn check_plan_with_status(
    deliverables: &[Deliverable],
    objectives: &[String],
    deliverable_runs: &BTreeMap<String, DeliverableRun>,
    task_runs: &BTreeMap<String, TaskRun>,
) -> Vec<String> {
    let active: Vec<&Deliverable> = deliverables
        .iter()
        .filter(|d| {
            !deliverable_runs
                .get(&d.id)
                .is_some_and(|run| run.status.is_superseded())
        })
        .collect();
    let mut errors = Vec::new();
    if active.is_empty() {
        errors.push("there is no deliverable: add them with `add_deliverable`".to_string());
    }
    let known: BTreeSet<&str> = deliverables.iter().map(|d| d.id.as_str()).collect();
    for deliverable in &active {
        check_deliverable_fields(
            deliverable,
            &known,
            deliverable_runs,
            task_runs,
            &mut errors,
        );
    }
    if let Some(cycle) = dependency_cycle(deliverables) {
        errors.push(format!("the deliverables depend on each other: {cycle}"));
    }
    for objective in objectives {
        if !active.iter().any(|d| d.covers.contains(objective)) {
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
    increment: &crate::infra::harness::board::increments::Increment,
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
             `update_deliverable` (then `release_deliverable`), or remove it",
            deliverable.id, increment.id
        ));
    }
    for deliverable in deliverables
        .iter()
        .filter(|d| d.increment == increment.id && status(d) == DeliverableStatus::Drafting)
    {
        errors.push(format!(
            "{} is still drafting: call `release_deliverable` once its tasks are ready",
            deliverable.id
        ));
    }
    let of_it: Vec<&Deliverable> = deliverables
        .iter()
        .filter(|d| {
            d.increment == increment.id
                && !runs
                    .get(&d.id)
                    .is_some_and(|run| run.status.is_superseded())
        })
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
        !status(d).is_superseded()
            && !matches!(
                status(d),
                DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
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

/// The planned or drafting deliverables whose objectives `increment` changed or removed.
pub fn outdated_by(
    deliverables: &[Deliverable],
    increment: &crate::infra::harness::board::increments::Increment,
    runs: &BTreeMap<String, DeliverableRun>,
) -> Vec<String> {
    let touched = |d: &&Deliverable| {
        let changed = increment.changed.iter().chain(&increment.removed);
        changed.into_iter().any(|v| d.covers.contains(v))
    };
    let not_started = |d: &&Deliverable| {
        matches!(
            runs.get(&d.id).map(|v| v.status).unwrap_or_default(),
            DeliverableStatus::Drafting | DeliverableStatus::Planned
        )
    };
    deliverables
        .iter()
        .filter(not_started)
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
    if runs.get(&task.deliverable).is_some_and(|run| {
        matches!(
            run.status,
            DeliverableStatus::Drafting | DeliverableStatus::Stale | DeliverableStatus::Superseded
        )
    }) {
        bail!(
            "Task `{task_id}` belongs to {} deliverable `{}` — not dispatchable",
            runs[&task.deliverable].status.as_str(),
            task.deliverable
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
    if !deliverable.explorations.is_empty() {
        let refs = deliverable.explorations.join(", ");
        text += &format!("\n**Explorations**: {refs}\n");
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
        all_deliverables_finished, all_tasks_done, build_task_context, check_plan,
        has_pending_plan_deliverables, load_backlog, load_deliverables, mark_task_done,
        next_deliverable, next_pending_task, planned, release_deliverable, remove_deliverable,
        remove_task, seed_backlog, update_deliverable, update_task, validate_dispatch_task,
    };
    use crate::infra::harness::board::run;
    use crate::infra::harness::board::run::TaskStatus;
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!(
            "penpen-backlog-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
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
        assert!(
            remove_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "T-1"
            )
            .is_err()
        );
        remove_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-2",
        )
        .unwrap();
        let tasks = load_backlog(&dir).unwrap();
        assert_eq!(tasks.len(), 2, "supersession retains the plan entry");
        assert_eq!(tasks[0].status(), TaskStatus::Done);
        assert_eq!(tasks[1].status(), TaskStatus::Superseded);
        let run = fs::read_to_string(dir.join("run.yaml")).unwrap();
        assert!(run.contains("superseded"), "{run}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn plan_cannot_mutate_active_exec_work_and_supersession_retains_ids() {
        struct ResetLane;
        impl Drop for ResetLane {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
            }
        }

        let dir = tmp_dir("active-mutation");
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("active", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("pending", &["OBJ-2"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("active task", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-2",
            covering("pending task", &["OBJ-2"], &[]),
        )
        .unwrap();
        run::start_deliverable(&dir, "D-1", "base").unwrap();

        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
        let _reset = ResetLane;
        let change = super::DeliverableChange {
            title: Some("changed by I-2".into()),
            ..Default::default()
        };
        assert!(
            update_deliverable(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1",
                change
            )
            .is_err()
        );
        assert!(
            update_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "T-1",
                super::TaskChange {
                    covers: Some(vec!["OBJ-2".into()]),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            add_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1",
                covering("late", &["OBJ-1"], &[])
            )
            .is_err()
        );
        assert!(
            remove_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "T-1"
            )
            .is_err()
        );
        assert!(
            remove_deliverable(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1"
            )
            .is_err()
        );
        assert_eq!(load_deliverables(&dir).unwrap()[0].title, "active");

        remove_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-2",
        )
        .unwrap();
        remove_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-2",
        )
        .unwrap();
        remove_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-2",
        )
        .unwrap();
        assert_eq!(
            run::deliverable_run(&dir, "D-2").unwrap().status,
            run::DeliverableStatus::Superseded
        );
        assert_eq!(
            load_backlog(&dir).unwrap()[1].status(),
            TaskStatus::Superseded
        );
        assert_eq!(
            run::deliverable_run(&dir, "D-2")
                .unwrap()
                .history
                .iter()
                .filter(|event| event.as_str() == "superseded")
                .count(),
            1
        );
        assert!(validate_dispatch_task(&dir, "T-2").is_err());
        assert_eq!(load_deliverables(&dir).unwrap().len(), 2);

        let deliverable_runs = run::load_deliverable_runs(&dir).unwrap();
        let task_runs = run::load_runs(&dir).unwrap();
        let objectives = vec!["OBJ-1".to_string(), "OBJ-2".to_string()];
        let errors = super::check_plan_with_status(
            &load_deliverables(&dir).unwrap(),
            &objectives,
            &deliverable_runs,
            &task_runs,
        );
        assert!(
            errors.iter().any(|error| error.contains("OBJ-2")),
            "{errors:?}"
        );

        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("replacement", &["OBJ-2"], &[]),
        )
        .unwrap();
        assert_eq!(
            add_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-3",
                covering("replacement task", &["OBJ-2"], &[])
            )
            .unwrap(),
            "T-3",
            "failed mutations and supersession never reuse or burn IDs"
        );
        run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
        run::start_review(&dir, "D-1").unwrap();
        run::approve_deliverable(&dir, "D-1").unwrap();
        assert!(next_deliverable(&dir).unwrap().is_none(), "D-3 is drafting");
        release_deliverable(
            &dir,
            "D-3",
            &crate::infra::harness::runtime::build::is_running,
        )
        .unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-3");

        let deliverable_runs = run::load_deliverable_runs(&dir).unwrap();
        let task_runs = run::load_runs(&dir).unwrap();
        let errors = super::check_plan_with_status(
            &load_deliverables(&dir).unwrap(),
            &objectives,
            &deliverable_runs,
            &task_runs,
        );
        assert!(errors.is_empty(), "{errors:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drafting_deliverables_wait_for_release_then_start_while_plan_continues() {
        struct ResetLanes;
        impl Drop for ResetLanes {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
                crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
            }
        }

        let dir = tmp_dir("early-release");
        crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[])
            .unwrap();
        crate::infra::harness::board::specs::add_spec(&dir, "two", "g", "w", "t", &[], &[])
            .unwrap();
        crate::infra::harness::board::increments::lock(&dir).unwrap();
        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
        crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-1".into()));
        let _reset = ResetLanes;

        // D-1 starts in Drafting and cannot be released until it has a covering task.
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        assert_eq!(
            run::deliverable_run(&dir, "D-1").unwrap().status,
            run::DeliverableStatus::Drafting
        );
        assert!(next_deliverable(&dir).unwrap().is_none());
        assert!(has_pending_plan_deliverables(&dir).unwrap());
        assert!(
            release_deliverable(
                &dir,
                "D-1",
                &crate::infra::harness::runtime::build::is_running
            )
            .is_err()
        );

        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("task one", &["OBJ-1"], &[]),
        )
        .unwrap();
        release_deliverable(
            &dir,
            "D-1",
            &crate::infra::harness::runtime::build::is_running,
        )
        .unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");

        // D-2 is still drafting while Exec starts D-1.
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("second", &["OBJ-2"], &[]),
        )
        .unwrap();
        assert!(has_pending_plan_deliverables(&dir).unwrap());
        run::start_deliverable(&dir, "D-1", "base").unwrap();
        assert!(
            update_deliverable(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1",
                super::DeliverableChange {
                    title: Some("frozen".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );

        run::build_and_approve(&dir, "D-1").unwrap();
        // D-1 finished while D-2 is still drafting: Exec must wait, not run D-2.
        assert!(next_deliverable(&dir).unwrap().is_none());
        assert!(!all_deliverables_finished(&dir).unwrap());
        assert!(has_pending_plan_deliverables(&dir).unwrap());

        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-2",
            covering("task two", &["OBJ-2"], &[]),
        )
        .unwrap();
        release_deliverable(
            &dir,
            "D-2",
            &crate::infra::harness::runtime::build::is_running,
        )
        .unwrap();
        assert!(!has_pending_plan_deliverables(&dir).unwrap());
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn replanning_or_editing_a_released_deliverable_in_plan_returns_it_to_drafting() {
        struct ResetLanes;
        impl Drop for ResetLanes {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
                crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
            }
        }

        let dir = tmp_dir("replan-drafting");
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("original", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("t1", &["OBJ-1"], &[]),
        )
        .unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");

        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
        let _reset = ResetLanes;
        update_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            super::DeliverableChange {
                title: Some("updated".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            run::deliverable_run(&dir, "D-1").unwrap().status,
            run::DeliverableStatus::Drafting
        );
        assert!(next_deliverable(&dir).unwrap().is_none());

        release_deliverable(
            &dir,
            "D-1",
            &crate::infra::harness::runtime::build::is_running,
        )
        .unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn superseded_dependencies_never_satisfy_dependents() {
        let dir = tmp_dir("superseded-dependency");
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("first task", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("dependent", &["OBJ-1"], &["T-1"]),
        )
        .unwrap();
        remove_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
        )
        .unwrap();

        assert!(next_pending_task(&dir).unwrap().is_none());
        assert!(validate_dispatch_task(&dir, "T-2").is_err());
        let err = add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("another dependent", &["OBJ-1"], &["T-1"]),
        )
        .unwrap_err();
        assert!(err.to_string().contains("superseded"), "{err}");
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
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("second", &["OBJ-2"], &["D-1"]),
        )
        .unwrap();
        assert_eq!(
            add_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-2",
                covering("b", &["OBJ-2"], &[])
            )
            .unwrap(),
            "T-1"
        );
        assert_eq!(
            add_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1",
                covering("a", &["OBJ-1"], &[])
            )
            .unwrap(),
            "T-2"
        );
        let crossing = add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-2",
            covering("c", &["OBJ-2"], &["T-2"]),
        );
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
        assert!(
            remove_deliverable(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1"
            )
            .is_err()
        );
        run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
        assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
        run::start_review(&dir, "D-1").unwrap();
        assert!(
            add_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1",
                covering("late", &["OBJ-1"], &[])
            )
            .is_err()
        );
        assert_eq!(
            run::reopen_deliverable(&dir, "D-1", &["OBJ-1: wrong".into()]).unwrap(),
            1
        );
        assert_eq!(
            add_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1",
                covering("fix", &["OBJ-1"], &[])
            )
            .unwrap(),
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
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("second", &["OBJ-2"], &["D-1"]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("a", &["OBJ-1"], &[]),
        )
        .unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        remove_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-2",
        )
        .unwrap();
        assert!(
            remove_deliverable(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "D-1"
            )
            .unwrap_err()
            .to_string()
            .contains("done")
        );
        let retained = load_deliverables(&dir).unwrap();
        assert_eq!(retained.len(), 2, "supersession retains the deliverable");
        assert_eq!(
            run::deliverable_run(&dir, "D-2").unwrap().status,
            run::DeliverableStatus::Superseded
        );
        let missing = Deliverable {
            acceptance: " ".into(),
            ..deliverable("third", &["OBJ-3"], &[])
        };
        assert!(
            add_deliverable(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                missing
            )
            .is_err()
        );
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
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        let typed = Deliverable {
            commit_type: "refactor".into(),
            scope: " cart ".into(),
            ..deliverable("second", &["OBJ-2"], &[])
        };
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            typed,
        )
        .unwrap();
        let wrong = Deliverable {
            commit_type: "feature".into(),
            ..deliverable("third", &["OBJ-3"], &[])
        };
        assert!(
            add_deliverable(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                wrong
            )
            .is_err()
        );
        let change = DeliverableChange {
            commit_type: Some("fix".into()),
            ..Default::default()
        };
        update_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            change,
        )
        .unwrap();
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
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("second", &["OBJ-2"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("a", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("b", &["OBJ-1"], &[]),
        )
        .unwrap();
        let text = fs::read_to_string(dir.join("backlog.yaml")).unwrap();
        assert!(text.contains("\n\n- id: D-2"), "{text}");
        assert!(text.contains("\n\n  - id: T-2"), "{text}");
        assert!(text.contains("tasks:\n  - id: T-1"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn release_deliverable_rejects_unknown_id_and_try_start_skips_reclaimed_work() {
        let dir = tmp_dir("unknown-release");
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        let err = release_deliverable(
            &dir,
            "D-999",
            &crate::infra::harness::runtime::build::is_running,
        )
        .unwrap_err();
        assert!(err.to_string().contains("D-999"), "{err}");
        let run_err = run::release_deliverable(&dir, "D-999").unwrap_err();
        assert!(run_err.to_string().contains("D-999"), "{run_err}");

        run::set_deliverable_drafting(&dir, "D-1").unwrap();
        assert!(!run::try_start_deliverable(&dir, "D-1", "base").unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_task_supports_title_description_and_skips_noop_drafting() {
        struct ResetLane;
        impl Drop for ResetLane {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
            }
        }

        let dir = tmp_dir("update-task-noop");
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("initial title", &["OBJ-1"], &[]),
        )
        .unwrap();
        assert_eq!(
            run::deliverable_run(&dir, "D-1").unwrap().status,
            run::DeliverableStatus::Planned
        );

        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
        let _reset = ResetLane;

        // No-op update must not return a planned deliverable to drafting.
        let changed = update_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
            super::TaskChange {
                title: Some("initial title".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(changed.is_empty(), "{changed:?}");
        assert_eq!(
            run::deliverable_run(&dir, "D-1").unwrap().status,
            run::DeliverableStatus::Planned
        );

        // Effective title + description change updates only those fields and moves to drafting.
        let changed = update_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
            super::TaskChange {
                title: Some("new title".into()),
                description: Some("line one\n\nline two".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(changed, vec!["title", "description"]);
        let task = super::read_task(&dir, "T-1").unwrap();
        assert_eq!(task.title, "new title");
        assert_eq!(task.description, "line one\n\nline two");
        assert_eq!(
            run::deliverable_run(&dir, "D-1").unwrap().status,
            run::DeliverableStatus::Drafting
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn update_task_freezes_closed_and_started_task_fields() {
        let dir = tmp_dir("update-task-frozen");
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("task one", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("task two", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("task three", &["OBJ-1"], &[]),
        )
        .unwrap();

        // Started task (has an outline): update_task rejects every change.
        run::save_outline(
            &dir,
            "T-1",
            crate::infra::harness::board::run::Outline {
                files: vec!["src/lib.rs".into()],
                body: "plan".into(),
                already_done: false,
                commit: "abc".into(),
            },
        )
        .unwrap();
        for change in [
            super::TaskChange {
                title: Some("renamed".into()),
                ..Default::default()
            },
            super::TaskChange {
                description: Some("rewritten".into()),
                ..Default::default()
            },
            super::TaskChange {
                depends_on: Some(vec!["T-2".into()]),
                ..Default::default()
            },
            super::TaskChange {
                covers: Some(vec![]),
                ..Default::default()
            },
            super::TaskChange {
                oracle: Some("cargo test fixed".into()),
                ..Default::default()
            },
            super::TaskChange {
                notes: Some("keep edge case".into()),
                ..Default::default()
            },
        ] {
            let err = update_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "T-1",
                change,
            )
            .unwrap_err();
            assert!(err.to_string().contains("already started"), "{err}");
        }
        // Explicit user oracle recovery still works on a pending started task.
        assert!(
            super::change_success_command(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "T-1",
                "   "
            )
            .is_err()
        );
        assert!(
            super::change_success_command(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "T-1",
                "cargo test fixed"
            )
            .unwrap()
        );
        assert!(
            !super::change_success_command(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "T-1",
                "cargo test fixed"
            )
            .unwrap()
        );
        assert_eq!(
            super::read_task(&dir, "T-1").unwrap().oracle,
            "cargo test fixed"
        );

        // Closed tasks (done / accepted / superseded) cannot be updated at all.
        run::set_status(&dir, "T-1", TaskStatus::Done).unwrap();
        run::set_status(&dir, "T-2", TaskStatus::Accepted).unwrap();
        run::supersede_task(&dir, "T-3").unwrap();
        for id in ["T-1", "T-2", "T-3"] {
            let err = update_task(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                id,
                super::TaskChange {
                    oracle: Some("true".into()),
                    ..Default::default()
                },
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("only a pending task"),
                "{id}: {err}"
            );
            assert!(
                super::change_success_command(
                    &crate::infra::harness::runtime::actor::capture(),
                    &dir,
                    id,
                    "true"
                )
                .is_err()
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_task_rejects_empty_title_and_keeps_unchanged_superseded_dep_noop() {
        let dir = tmp_dir("update-task-edge");
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable("first", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("prereq", &["OBJ-1"], &[]),
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("dependent", &["OBJ-1"], &["T-1"]),
        )
        .unwrap();

        let err = update_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-2",
            super::TaskChange {
                title: Some("   ".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("cannot be empty"), "{err}");

        run::supersede_task(&dir, "T-1").unwrap();
        let changed = update_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-2",
            super::TaskChange {
                depends_on: Some(vec!["T-1".into()]),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(changed.is_empty(), "{changed:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
