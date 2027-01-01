use super::checks::check_task_covers;
use super::mutations_deliverable::{
    deliverable_mut, ensure_plan_target, ensure_supersensible, id_max, mutation_locks,
};
use super::store::{load_deliverables, read_task, save_deliverables};
use super::types::{Deliverable, PlannedTask, TaskChange};
use crate::infra::harness::board::attempts;
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::{DeliverableStatus, TaskStatus};
use crate::infra::harness::lane::Actor;
use anyhow::{Result, bail};
use std::path::Path;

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
    if task.oracle.trim().is_empty() {
        bail!("`add_task` requires a non-empty `oracle`");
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
    let cover_errors = check_task_covers(
        deliverable,
        &task.covers,
        attempts::limits().max_covers_per_task,
        &format!("`add_task` for `{deliverable_id}`"),
    );
    if !cover_errors.is_empty() {
        bail!("{}", cover_errors.join("; "));
    }
    let id = run::allocate_task_id(dir, minimum, |id| {
        check_task_dependencies(dir, deliverable, id, &task.depends_on)
    })?;
    deliverable.tasks.push(PlannedTask {
        id: id.clone(),
        oracle: task.oracle.trim().to_string(),
        ..task
    });
    save_deliverables(dir, &deliverables)?;
    if plan_lane && status != DeliverableStatus::Drafting {
        run::set_deliverable_drafting(dir, deliverable_id)?;
    }
    Ok(id)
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
    bail!("Task `{task_id}` not found in `backlog.toml`")
}

fn validate_task_change(
    dir: &Path,
    deliverable: &Deliverable,
    task_id: &str,
    existing_depends_on: &[String],
    change: &TaskChange,
) -> Result<()> {
    if let Some(title) = change.title.as_deref()
        && title.trim().is_empty()
    {
        bail!("Task `{task_id}`: `title` cannot be empty");
    }
    if let Some(oracle) = change.oracle.as_deref()
        && oracle.trim().is_empty()
    {
        bail!("Task `{task_id}`: `oracle` cannot be empty");
    }
    if let Some(depends_on) = &change.depends_on
        && depends_on.as_slice() != existing_depends_on
    {
        check_task_dependencies(dir, deliverable, task_id, depends_on)?;
    }
    if let Some(covers) = &change.covers {
        let cover_errors = check_task_covers(
            deliverable,
            covers,
            attempts::limits().max_covers_per_task,
            &format!("Task `{task_id}`"),
        );
        if !cover_errors.is_empty() {
            bail!("{}", cover_errors.join("; "));
        }
    }
    Ok(())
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
    let mut deliverables = load_deliverables(dir)?;
    let (d, t) = locate(&deliverables, task_id)?;
    validate_task_change(
        dir,
        &deliverables[d],
        task_id,
        &deliverables[d].tasks[t].depends_on,
        &change,
    )?;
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
