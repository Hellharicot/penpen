use super::types::{BlockingResult, TaskReport, TaskStatus, is_valid_task_id};
use crate::infra::harness::board::attempts::{forget_task_if_verified, record_failure};
use crate::infra::harness::runtime::approval::UserPrompter;
use crate::infra::harness::workspace::commit::git_commit_task;
use crate::infra::harness::workspace::git::CommitType;
use anyhow::{Context, Result, bail};
use std::path::Path;

/// `done` commits the working tree if it is dirty. `blocked` leaves the task pending, and
/// keeps the reason for the next attempt.
pub fn report_task(
    dir: &Path,
    task_id: &str,
    status: &str,
    commit_type: &str,
    title: &str,
    summary: &str,
) -> Result<TaskReport> {
    if !is_valid_task_id(task_id) {
        bail!("Invalid task_id `{task_id}` (expected `^T-\\d+$`, e.g. T-1)");
    }
    let status = TaskStatus::parse(status)?;
    match status {
        TaskStatus::Done => {
            let commit_type = CommitType::parse(commit_type)?;
            crate::infra::harness::board::backlog::mark_task_done(dir, task_id)?;
            let tasks = crate::infra::harness::board::backlog::load_backlog(dir)?;
            let task = tasks
                .into_iter()
                .find(|t| t.id == task_id)
                .ok_or_else(|| anyhow::anyhow!("Task `{task_id}` not found in `backlog.toml`"))?;
            let title = match title.trim() {
                "" => &task.title,
                title => title,
            };
            let scope = crate::infra::harness::workspace::commit::task_scope(dir, &task);
            let commit_message = crate::infra::harness::workspace::git::conventional_subject(
                commit_type,
                &scope,
                title,
            );
            let prev_head = crate::infra::harness::workspace::git::head_commit();
            let committed = git_commit_task(dir, task_id, commit_type, title, summary)?;
            if committed {
                let new_head = crate::infra::harness::workspace::git::head_commit();
                crate::infra::harness::board::run::advance_outline_commits(
                    dir, &prev_head, &new_head,
                )?;
            }
            forget_task_if_verified(task_id);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed,
                commit_message: committed.then_some(commit_message),
                failures: 0,
            })
        }
        TaskStatus::Blocked => {
            let failures = record_failure(task_id, summary);
            let event = format!("PenDev reported {task_id} as blocked:\n\n{summary}");
            crate::infra::harness::agents::lead::tell(dir, task_id, &event);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed: false,
                commit_message: None,
                failures,
            })
        }
    }
}

pub(super) fn escalate_user(
    prompter: &mut dyn UserPrompter,
    message: &str,
    question: &str,
) -> Result<BlockingResult> {
    if message.trim().is_empty() || question.trim().is_empty() {
        bail!("`escalate_user` requires a non-empty `message` and `question`");
    }
    let answer = prompter
        .prompt(&format!("{message}\n{question}"))
        .context("`escalate_user`: user prompt failed")?;
    Ok(BlockingResult {
        message: message.to_string(),
        answer,
    })
}

pub(super) fn request_info(
    prompter: &mut dyn UserPrompter,
    question: &str,
) -> Result<BlockingResult> {
    if question.trim().is_empty() {
        bail!("`request_info` requires a non-empty `question`");
    }
    let answer = prompter
        .prompt(question)
        .context("`request_info`: user prompt failed")?;
    Ok(BlockingResult {
        message: question.to_string(),
        answer,
    })
}
