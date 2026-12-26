//! The tasks of a deliverable, up to their commits.
use crate::base::AbortSignal;
use crate::base::icons::OK;
use crate::domain::config::settings::AskBefore;
use crate::domain::harness::decision::Decision;
use crate::domain::ui_port::{Eye, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead;
use crate::infra::harness::agents::lead::Route;
use crate::infra::harness::board::attempts;
use crate::infra::harness::board::backlog::{
    BacklogTask, accept_task, load_backlog, next_task_in, read_task, waiting_tasks,
};
use crate::infra::harness::board::run::TaskStatus;
use crate::infra::harness::runtime::approval::ask_commit;
use crate::infra::harness::runtime::routing::is_aborted;
use crate::infra::harness::workspace::commit::git_commit_task;
use crate::infra::harness::workspace::git::{
    CommitType, conventional_subject, is_git_dirty, repo_root,
};
use crate::infra::harness::workspace::project::project_harness_dir;

use anyhow::{Result, bail};
use serde_json::json;

use super::escalation::Next;
use super::escalation::ask_user;
use super::escalation::choose_route;
use super::escalation::follow_route;
use super::journal::about;
use super::journal::note;
use super::turn::ask_agent;
use std::path::Path;

/// Returns whether all the tasks, of `deliverable` when given, are closed. `route` is what
/// the lead chose for the first one, which then goes there before it goes to the developer.
pub async fn run_tasks(
    config: &AppContext,
    abort_signal: AbortSignal,
    route: &mut Option<Route>,
    deliverable: Option<&str>,
) -> Result<bool> {
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenBuild");
    let dir = project_harness_dir()?;
    let mut current_task: Option<String> = None;
    while let Some(task) = next_task_in(&dir, deliverable)? {
        if is_aborted(&abort_signal) {
            bail!("interrupted (CTRL+C)");
        }
        about(&format!("{}/{}", task.deliverable, task.id));
        say!(Next, "task {}: {}", task.id, task.title);
        attempts::use_limits(&config.settings.harness_limits());
        crate::infra::harness::workspace::stamp::use_settings(&config.settings.harness.read());
        if current_task.as_deref() != Some(task.id.as_str()) {
            crate::infra::harness::board::folders::clear_explorations(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
            );
            current_task = Some(task.id.clone());
        }
        let subject = lead::Subject::task(&task);
        if let Some(route) = route.take() {
            // Stopping forgot the attempts, and advice goes with one.
            if attempts::failure_count(&task.id) == 0 {
                attempts::record_failure(&task.id, "The user stopped the work, then resumed it.");
            }
            let failures = attempts::failure_count(&task.id);
            let next = follow_route(config, &dir, &subject, failures, route, &abort_signal).await?;
            if !settle(config, &dir, &task, next, &abort_signal).await? {
                return Ok(false);
            }
            continue;
        }
        let failures_before = attempts::failure_count(&task.id);
        let args = json!({"task_id": task.id});
        let reply = ask_agent(config, "dispatch_pendev", &args, &abort_signal).await?;
        // With the outline it got meanwhile.
        let task = read_task(&dir, &task.id)?;
        if task.status() == TaskStatus::Done {
            // What was changed after the report.
            if !commit_task(config, &task, CommitType::Chore).await? {
                return Ok(false);
            }
            attempts::forget_task(&task.id);
            note(
                config,
                "task_done",
                &format!("{} attempt(s) failed before", failures_before),
            );
            crate::domain::ui_port::mascot_say(Eye::Happy, OK, &format!("task {} done.", task.id));
            continue;
        }
        let is_new_failure = attempts::failure_count(&task.id) > failures_before;
        if !is_new_failure && let Some(gap) = attempts::scope_gap(&task.id) {
            note(config, "outline_gap", &gap);
            say!(Next, "the outline of {} misses something.", task.id);
            continue;
        }
        let unreported = format!("Nothing was reported with `report_task`. Last message:\n{reply}");
        if !is_new_failure {
            lead::tell(&dir, &task.id, &format!("PenDev failed. {unreported}"));
        }
        let failures = attempts::close_attempt(&task.id, failures_before, &unreported);
        note(config, "task_failed", &format!("attempt {failures}"));
        say!(Failed, "task {} failed (attempt {failures}).", task.id);
        let subject = lead::Subject::task(&task);
        let route = choose_route(config, &subject, failures, &abort_signal).await?;
        let next = follow_route(config, &dir, &subject, failures, route, &abort_signal).await?;
        if !settle(config, &dir, &task, next, &abort_signal).await? {
            return Ok(false);
        }
    }
    let tasks = load_backlog(&dir)?;
    let mut in_scope = tasks
        .iter()
        .filter(|t| deliverable.is_none_or(|id| t.deliverable == id));
    if in_scope.all(|t| t.status().is_closed()) {
        return Ok(true);
    }
    say!(Warning, "No task can start:");
    for (task, waits) in waiting_tasks(&dir)? {
        show!("  {task} waits for {}", waits.join(", "));
    }
    Ok(false)
}

/// Returns whether to go on with the tasks.
#[async_recursion::async_recursion]
async fn settle(
    config: &AppContext,
    dir: &Path,
    task: &BacklogTask,
    next: Next,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    match next {
        Next::Retry => Ok(true),
        Next::AskUser => {
            let next = ask_user(config, dir, task, abort_signal).await?;
            settle(config, dir, task, next, abort_signal).await
        }
        Next::Accept => {
            if !commit_task(config, task, CommitType::Feat).await? {
                attempts::forget_task(&task.id);
                return Ok(false);
            }
            accept_task(dir, &task.id)?;
            attempts::forget_task(&task.id);
            note(config, "task_accepted", "by the user, without its check");
            crate::domain::ui_port::mascot_say(
                Eye::Happy,
                OK,
                &format!("task {} accepted.", task.id),
            );
            Ok(true)
        }
        Next::Stop => {
            note(config, "user_decision", "stop");
            crate::infra::harness::runtime::build::stopped_on(&task.id);
            let event = format!("The user stopped the work on {} for now.", task.id);
            lead::tell(dir, &task.id, &event);
            // `:resume` starts again from the first attempt.
            attempts::forget_task(&task.id);
            say!(
                Paused,
                "stopped on {} — `:answer` tells PenBuild how to go on, or `:resume` tries \
                 again",
                task.id
            );
            Ok(false)
        }
    }
}

/// Returns whether to go on: the user may want to check first.
async fn commit_task(
    config: &AppContext,
    task: &BacklogTask,
    commit_type: CommitType,
) -> Result<bool> {
    let ask_before = config.settings.harness.read().ask_before;
    let mode = config.settings.auto_mode();
    if ask_before != AskBefore::Merge && !mode.auto_approves_commits() {
        let dir = project_harness_dir()?;
        let scope = crate::infra::harness::workspace::commit::task_scope(&dir, task);
        let message = conventional_subject(commit_type, &scope, &task.title);
        let decision = ask_commit(&config.settings, &repo_root()?, &message, false).await?;
        if !matches!(decision, Decision::Commit { .. }) {
            say!(Paused, "{} is not committed — `:resume` goes on.", task.id);
            return Ok(false);
        }
        crate::infra::harness::workspace::stamp::record_approval(
            &dir, &task.id, ask_before, &decision,
        )?;
    }
    let _worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
    if !is_git_dirty()? {
        return Ok(true);
    }
    if ask_before != AskBefore::Merge && mode.auto_approves_commits() {
        say!(Dim, "Auto-approved ({}): commit {}.", mode.badge(), task.id);
        note(
            config,
            "auto_approved",
            &format!("{}: commit {}", mode.name(), task.id),
        );
    }
    crate::infra::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    git_commit_task(
        &project_harness_dir()?,
        &task.id,
        commit_type,
        &task.title,
        "",
    )?;
    Ok(true)
}
