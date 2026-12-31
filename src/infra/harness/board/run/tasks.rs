use super::types::{Outline, ReportedTest, TaskRun, TaskStatus, id_number, load, save};
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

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

/// Reopens a task closed as `done` back to `pending` (for example after a deferred oracle
/// failure). Unlike `set_status`, this is intentionally narrow and rejects other closed states.
pub fn reopen(dir: &Path, task_id: &str) -> Result<()> {
    let _lock = crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::RUN);
    let mut run = load(dir)?;
    let task = run.tasks.entry(task_id.to_string()).or_default();
    if task.status == TaskStatus::Pending {
        return Ok(());
    }
    if task.status != TaskStatus::Done {
        bail!(
            "Task `{task_id}` is {}: only a done task can be reopened",
            task.status.as_str()
        );
    }
    task.history
        .push("status -> pending (reopened)".to_string());
    task.status = TaskStatus::Pending;
    save(dir, &run)
}

pub fn record(dir: &Path, task_id: &str, event: &str) -> Result<()> {
    update(dir, task_id, |task| task.history.push(event.to_string()))
}

pub fn save_outline(dir: &Path, task_id: &str, outline: Outline) -> Result<()> {
    update(dir, task_id, |task| task.outline = Some(outline))
}

/// The task is as if it had never been traced.
pub fn forget_outline(dir: &Path, task_id: &str) -> Result<()> {
    update(dir, task_id, |task| task.outline = None)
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

/// Records the tests declared when reporting a task done (replacing any previous report).
pub fn set_task_tests(dir: &Path, task_id: &str, tests: Vec<ReportedTest>) -> Result<()> {
    update(dir, task_id, |task| task.tests = tests)
}
