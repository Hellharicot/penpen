use super::store::{load_backlog, load_deliverables};
use super::types::{BacklogTask, Deliverable};
use crate::infra::harness::board::attempts;
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::{DeliverableRun, DeliverableStatus, TaskRun, TaskStatus};
use anyhow::{Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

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
    Ok(next_of(&load_deliverables(dir)?, &runs).cloned())
}

fn next_of<'a>(
    deliverables: &'a [Deliverable],
    runs: &BTreeMap<String, DeliverableRun>,
) -> Option<&'a Deliverable> {
    let status = |d: &Deliverable| runs.get(&d.id).map(|v| v.status).unwrap_or_default();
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
        return Some(current);
    }
    deliverables.iter().find(|d| {
        status(d) == DeliverableStatus::Planned && unfinished(&d.depends_on, runs).is_empty()
    })
}

/// The next tasks after `current`, if all goes well, up to `count` that need an outline: those
/// that only check the code come along without being counted. Those of the next deliverables too
/// when `crosses`.
pub fn tasks_ahead(
    dir: &Path,
    current: &str,
    count: usize,
    crosses: bool,
) -> Result<Vec<BacklogTask>> {
    let deliverables = load_deliverables(dir)?;
    let mut runs = run::load_deliverable_runs(dir)?;
    let mut tasks = load_backlog(dir)?;
    let mut ahead = vec![];
    let Some(task) = tasks.iter_mut().find(|t| t.id == current) else {
        return Ok(ahead);
    };
    task.run.status = TaskStatus::Done;
    let mut deliverable = task.deliverable.clone();
    let mut left = count;
    while left > 0 {
        let is_open = |t: &BacklogTask| t.deliverable == deliverable && !t.status().is_closed();
        let next = tasks
            .iter()
            .position(|t| is_open(t) && waits_for(t, &tasks, &deliverables, &runs).is_empty());
        if let Some(index) = next {
            if !tasks[index].validation_only {
                left -= 1;
            }
            ahead.push(tasks[index].clone());
            tasks[index].run.status = TaskStatus::Done;
            continue;
        }
        // What is left waits for something that nobody builds.
        if !crosses || tasks.iter().any(is_open) {
            break;
        }
        runs.entry(deliverable).or_default().status = DeliverableStatus::Done;
        let Some(next) = next_of(&deliverables, &runs) else {
            break;
        };
        deliverable = next.id.clone();
    }
    Ok(ahead)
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

/// What keeps the plan from being locked, each as a sentence. Empty when it can be.
#[cfg(test)]
pub fn check_plan(deliverables: &[Deliverable], objectives: &[String]) -> Vec<String> {
    check_plan_with_status(deliverables, objectives, &BTreeMap::new(), &BTreeMap::new())
}

/// Validates a task's `covers` against its deliverable and `code.limits.max_covers_per_task`.
pub(super) fn check_task_covers(
    deliverable: &Deliverable,
    covers: &[String],
    max_covers_per_task: usize,
    task_label: &str,
) -> Vec<String> {
    let id = &deliverable.id;
    let mut errors = Vec::new();
    if covers.is_empty() {
        errors.push(format!(
            "{task_label} covers no objective: set `covers` to 1..={max_covers_per_task} OBJ-x from {id}"
        ));
    }
    let mut seen = BTreeSet::new();
    let unique: Vec<&str> = covers
        .iter()
        .map(String::as_str)
        .filter(|v| seen.insert(*v))
        .collect();
    if unique.len() > max_covers_per_task {
        errors.push(format!(
            "{task_label} covers {} objectives ({}), exceeding `code.limits.max_covers_per_task` ({max_covers_per_task}): split it into smaller tasks",
            unique.len(),
            unique.join(", "),
        ));
    }
    let outside: Vec<&str> = unique
        .into_iter()
        .filter(|v| {
            !deliverable.covers.iter().any(|d| d == v)
                && !deliverable.removes.iter().any(|d| d == v)
        })
        .collect();
    if !outside.is_empty() {
        errors.push(format!(
            "{task_label} covers {}, which {id} does not",
            outside.join(", ")
        ));
    }
    errors
}

/// As `check_plan`, with execution statuses so superseded work does not count as coverage.
fn check_deliverable_fields(
    deliverable: &Deliverable,
    known: &BTreeSet<&str>,
    deliverable_runs: &BTreeMap<String, DeliverableRun>,
    task_runs: &BTreeMap<String, TaskRun>,
    max_covers_per_task: usize,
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
        if task.oracle.trim().is_empty() {
            errors.push(format!("{} has no `oracle` command", task.id));
        }
        errors.extend(check_task_covers(
            deliverable,
            &task.covers,
            max_covers_per_task,
            &task.id,
        ));
    }
    for objective in deliverable.covers.iter().chain(&deliverable.removes) {
        let is_covered = deliverable.tasks.iter().any(|t| {
            !task_runs
                .get(&t.id)
                .is_some_and(|run| run.status.is_superseded())
                && t.covers.contains(objective)
        });
        if !is_covered {
            errors.push(format!("no task of {id} covers {objective}"));
        }
    }
}

pub(super) fn check_deliverable_ready(
    deliverables: &[Deliverable],
    deliverable: &Deliverable,
    deliverable_runs: &BTreeMap<String, DeliverableRun>,
    task_runs: &BTreeMap<String, TaskRun>,
) -> Vec<String> {
    let known: BTreeSet<&str> = deliverables.iter().map(|d| d.id.as_str()).collect();
    let max_covers_per_task = attempts::limits().max_covers_per_task;
    let mut errors = Vec::new();
    check_deliverable_fields(
        deliverable,
        &known,
        deliverable_runs,
        task_runs,
        max_covers_per_task,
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
    let max_covers_per_task = attempts::limits().max_covers_per_task;
    for deliverable in &active {
        check_deliverable_fields(
            deliverable,
            &known,
            deliverable_runs,
            task_runs,
            max_covers_per_task,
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

/// The task must be pending, with its dependencies and earlier deliverables finished.
pub fn validate_dispatch_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    if task_id.trim().is_empty() {
        bail!("a non-empty `task_id` is required for delegation");
    }
    let deliverables = load_deliverables(dir)?;
    let runs = run::load_deliverable_runs(dir)?;
    let tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter().find(|t| t.id == task_id) else {
        bail!("Task `{task_id}` not found in `backlog.toml`");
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
