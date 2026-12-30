#[cfg(test)]
use super::types::PlannedTask;
use super::types::{BACKLOG_FILE, BacklogTask, Deliverable};
use crate::domain::harness::document::Document;
use crate::infra::harness::board::copies::{self, write_document};
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::{DeliverableStatus, TaskStatus};
use crate::infra::harness::board::state::record_checksum;
use anyhow::{Context, Result};
use std::fs::{create_dir_all, read_to_string};
use std::path::Path;

pub fn backlog_path(dir: &Path) -> std::path::PathBuf {
    dir.join(BACKLOG_FILE)
}

/// The field of a deliverable whose items get a table each.
const TASKS: &str = "tasks";

/// Parses the deliverables of `backlog.toml`, or the only one of a copy.
pub(crate) fn parse_deliverables(text: &str) -> Result<Vec<Deliverable>> {
    Ok(Document::parse(text, Some(TASKS))?.items)
}

/// As in `backlog.toml`.
pub(crate) fn deliverables_text(deliverables: &[Deliverable]) -> Result<String> {
    let document = Document {
        next_id: None,
        items: deliverables.to_vec(),
    };
    document.to_toml(Some(TASKS))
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
    let before = read_to_string(backlog_path(dir)).ok();
    let text = deliverables_text(deliverables)?;
    write_document(dir, BACKLOG_FILE, &text)?;
    copies::refresh(dir, copies::DELIVERABLE_COPY, |known| {
        refreshed_deliverable(known, before.as_deref()?, &text)
    })?;
    record_checksum(dir, BACKLOG_FILE)?;
    Ok(())
}

/// The new copy of the deliverable that `known` holds, if it was as in `before`.
fn refreshed_deliverable(known: &str, before: &str, after: &str) -> Option<String> {
    let id = parse_deliverables(known).ok()?.pop()?.id;
    let as_copy = |text| {
        let deliverables = parse_deliverables(text).ok()?;
        let deliverable = deliverables.into_iter().find(|d| d.id == id)?;
        deliverables_text(&[deliverable]).ok()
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

pub fn read_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    load_backlog(dir)?
        .into_iter()
        .find(|t| t.id == task_id)
        .ok_or_else(|| anyhow::anyhow!("Task `{task_id}` not found in `backlog.toml`"))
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

/// Reopens a task after a deferred verification failure so `PenBuild` runs it again.
pub fn reopen_task(dir: &Path, task_id: &str) -> Result<()> {
    read_task(dir, task_id)?;
    run::reopen(dir, task_id)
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
