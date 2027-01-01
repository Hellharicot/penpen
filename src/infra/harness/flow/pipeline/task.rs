//! The tasks of a deliverable, up to their commits.
use crate::base::AbortSignal;
use crate::base::icons::OK;
use crate::domain::config::settings::AskBefore;
use crate::domain::harness::decision::Decision;
use crate::domain::ui_port::{Eye, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::outline_task;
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
use super::trace_ahead;
use super::turn::ask_agent;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Tracks reopened tasks from the same failed verification wave so their replacement oracles wait
/// until every failing task in the wave has committed a fix on the shared branch.
#[derive(Default)]
struct FixWave {
    pending: BTreeSet<String>,
    deferred: Vec<BacklogTask>,
}

impl FixWave {
    fn record_reopened(&mut self, ids: impl IntoIterator<Item = String>) {
        self.pending.extend(ids);
    }

    fn is_active(&self) -> bool {
        !self.pending.is_empty()
    }

    fn prune_closed(&mut self, tasks: &[BacklogTask]) {
        self.pending.retain(|id| {
            tasks
                .iter()
                .find(|t| &t.id == id)
                .is_some_and(|t| !t.status().is_closed())
        });
    }

    /// Marks `task` completed. While other tasks from the failed wave are still pending, holds
    /// back oracle verification so nothing is checked against a partially fixed `HEAD`.
    fn complete_task(&mut self, task: BacklogTask, needs_oracle: bool) -> Vec<BacklogTask> {
        self.pending.remove(&task.id);
        if needs_oracle {
            if self.is_active() || !self.deferred.is_empty() {
                self.deferred.retain(|t| t.id != task.id);
                self.deferred.push(task);
            } else {
                return vec![task];
            }
        } else {
            self.deferred.retain(|t| t.id != task.id);
        }
        self.take_deferred_if_ready()
    }

    fn take_deferred_if_ready(&mut self) -> Vec<BacklogTask> {
        if self.is_active() {
            Vec::new()
        } else {
            std::mem::take(&mut self.deferred)
        }
    }
}

struct OracleState {
    project: PathBuf,
    queue: Option<super::async_oracle::AsyncOracleQueue>,
    fix_wave: FixWave,
}

impl OracleState {
    fn enqueue_or_forget(&mut self, task: &BacklogTask) -> Result<()> {
        let Some(queue) = self.queue.as_mut() else {
            attempts::forget_task(&task.id);
            return Ok(());
        };
        let needs_oracle = !task.validation_only && !task.success_command().trim().is_empty();
        if !needs_oracle {
            attempts::forget_task(&task.id);
        }
        let to_enqueue = self.fix_wave.complete_task(task.clone(), needs_oracle);
        if needs_oracle && to_enqueue.is_empty() {
            say!(
                Dim,
                "Deferring async oracle for {} until the current fix wave finishes.",
                task.id
            );
        }
        for ready in to_enqueue {
            queue.enqueue(&self.project, &ready)?;
        }
        Ok(())
    }

    fn flush_after_close(&mut self, task: &BacklogTask) -> Result<()> {
        let to_enqueue = self.fix_wave.complete_task(task.clone(), false);
        if let Some(queue) = self.queue.as_mut() {
            for deferred in to_enqueue {
                queue.enqueue(&self.project, &deferred)?;
            }
        }
        Ok(())
    }
}

fn format_oracle_failure_reason(
    failure: &super::async_oracle::AsyncOracleFailure,
    peer_ids: &[&str],
) -> String {
    let mut reason = format!(
        "Deferred async oracle `{}` failed on the committed snapshot:\n{}",
        failure.command, failure.output
    );
    if !peer_ids.is_empty() {
        reason.push_str(&format!(
            "\n\nOther tasks in the same verification wave also failed ({}). \
             Keep their commits and changes untouched; fix only this task's own failures. \
             If this failure came from another task and a later commit has already fixed it \
             so no change is needed here, call `report_task` with `status: \"done\"` without \
             editing files so the harness re-runs this task's oracle; if `report_task` reports \
             files outside the outline, leave them untouched and report `blocked` with those \
             paths in `missing_scope`.",
            peer_ids.join(", ")
        ));
    }
    reason
}

/// Returns whether all the tasks, of `deliverable` when given, are closed. `route` is what
/// the lead chose for the first one, which then goes there before it goes to the developer.
struct DeferForgetGuard;
impl Drop for DeferForgetGuard {
    fn drop(&mut self) {
        attempts::set_defer_forget(false);
    }
}

enum DrainOutcome {
    Clear,
    Reopened,
    Paused,
}

async fn apply_oracle_outcome(
    config: &AppContext,
    dir: &Path,
    outcome: super::async_oracle::AsyncOracleOutcome,
    fix_wave: &mut FixWave,
    abort_signal: &AbortSignal,
) -> Result<DrainOutcome> {
    for id in &outcome.passed {
        attempts::forget_task(id);
    }
    if outcome.failures.is_empty() {
        return Ok(DrainOutcome::Clear);
    }
    if !reopen_failed_oracles(config, dir, outcome.failures, fix_wave, abort_signal).await? {
        return Ok(DrainOutcome::Paused);
    }
    Ok(DrainOutcome::Reopened)
}

async fn poll_oracle_queue(
    config: &AppContext,
    dir: &Path,
    oracle: &mut OracleState,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    let Some(queue) = oracle.queue.as_mut() else {
        return Ok(true);
    };
    let mut polled = queue.poll_results();
    if polled.passed.is_empty() && polled.failures.is_empty() {
        return Ok(true);
    }
    if !polled.failures.is_empty() && queue.queued() > 0 {
        say!(
            Next,
            "Draining {} remaining async oracle check(s) after failure...",
            queue.queued()
        );
        let queue = oracle.queue.take().expect("checked Some above");
        polled.merge(queue.finish().await?);
    }
    let outcome =
        apply_oracle_outcome(config, dir, polled, &mut oracle.fix_wave, abort_signal).await?;
    if matches!(outcome, DrainOutcome::Paused) {
        return Ok(false);
    }
    if oracle.queue.is_none() {
        oracle.queue = Some(start_oracle_queue(config, &oracle.project, abort_signal)?);
    }
    Ok(true)
}

async fn drain_oracle_queue(
    config: &AppContext,
    dir: &Path,
    queue: super::async_oracle::AsyncOracleQueue,
    fix_wave: &mut FixWave,
    abort_signal: &AbortSignal,
) -> Result<DrainOutcome> {
    let outcome = queue.finish().await?;
    apply_oracle_outcome(config, dir, outcome, fix_wave, abort_signal).await
}

/// `PenDev` builds the task from its outline, while `PenTrace` prepares the next ones. Returns
/// the last message.
async fn build_task(
    config: &AppContext,
    dir: &Path,
    task: &BacklogTask,
    abort_signal: &AbortSignal,
) -> Result<String> {
    let waited = trace_ahead::wait_for(&task.id).await;
    if waited.as_secs() > 0 {
        note(config, "trace_waited", &format!("{}s", waited.as_secs()));
    }
    let signal = Some(abort_signal.clone());
    if let Some(closed) = outline_task(config, &task.id, &signal).await? {
        say!(Done, "{closed}");
        return Ok(closed);
    }
    trace_ahead::start(config, dir, &task.id, abort_signal);
    let args = json!({"task_id": task.id});
    ask_agent(config, "dispatch_pendev", &args, abort_signal).await
}

async fn run_one_task(
    config: &AppContext,
    dir: &Path,
    task: &BacklogTask,
    route: &mut Option<Route>,
    oracle: &mut OracleState,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    about(&format!("{}/{}", task.deliverable, task.id));
    say!(Next, "task {}: {}", task.id, task.title);
    attempts::use_limits(&config.settings.harness_limits());
    crate::infra::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    let subject = lead::Subject::task(task);
    if let Some(route) = route.take() {
        // Stopping forgot the attempts, and advice goes with one.
        if attempts::failure_count(&task.id) == 0 {
            attempts::record_failure(&task.id, "The user stopped the work, then resumed it.");
        }
        let failures = attempts::failure_count(&task.id);
        let next = follow_route(config, dir, &subject, failures, route, abort_signal).await?;
        let keep_going = settle(config, dir, task, next, abort_signal).await?;
        if keep_going && read_task(dir, &task.id)?.status().is_closed() {
            oracle.flush_after_close(task)?;
        }
        return Ok(keep_going);
    }
    let failures_before = attempts::failure_count(&task.id);
    let reply = build_task(config, dir, task, abort_signal).await?;
    // With the outline it got meanwhile.
    let task = read_task(dir, &task.id)?;
    if task.status() == TaskStatus::Done {
        // What was changed after the report.
        if !commit_task(config, &task, CommitType::Chore).await? {
            return Ok(false);
        }
        oracle.enqueue_or_forget(&task)?;
        note(
            config,
            "task_done",
            &format!("{} attempt(s) failed before", failures_before),
        );
        crate::domain::ui_port::mascot_say(Eye::Happy, OK, &format!("task {} done.", task.id));
        return Ok(true);
    }
    let is_new_failure = attempts::failure_count(&task.id) > failures_before;
    if !is_new_failure && let Some(gap) = attempts::scope_gap(&task.id) {
        note(config, "outline_gap", &gap);
        say!(Next, "the outline of {} misses something.", task.id);
        return Ok(true);
    }
    let unreported = format!("Nothing was reported with `report_task`. Last message:\n{reply}");
    if !is_new_failure {
        lead::tell(dir, &task.id, &format!("PenDev failed. {unreported}"));
    }
    let failures = attempts::close_attempt(&task.id, failures_before, &unreported);
    note(config, "task_failed", &format!("attempt {failures}"));
    say!(Failed, "task {} failed (attempt {failures}).", task.id);
    let subject = lead::Subject::task(&task);
    let chosen = choose_route(config, &subject, failures, abort_signal).await?;
    let next = follow_route(config, dir, &subject, failures, chosen, abort_signal).await?;
    let keep_going = settle(config, dir, &task, next, abort_signal).await?;
    if keep_going && read_task(dir, &task.id)?.status().is_closed() {
        oracle.flush_after_close(&task)?;
    }
    Ok(keep_going)
}

fn start_oracle_queue(
    config: &AppContext,
    project: &Path,
    abort_signal: &AbortSignal,
) -> Result<super::async_oracle::AsyncOracleQueue> {
    super::async_oracle::AsyncOracleQueue::start(
        config.settings.clone(),
        project.to_path_buf(),
        abort_signal.clone(),
    )
}

pub async fn run_tasks(
    config: &AppContext,
    abort_signal: AbortSignal,
    route: &mut Option<Route>,
    deliverable: Option<&str>,
) -> Result<bool> {
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenBuild");
    let dir = project_harness_dir()?;
    let project = std::env::current_dir()?;
    let async_oracle = config.settings.harness.read().async_oracle;
    attempts::set_defer_forget(async_oracle);
    let _defer_guard = DeferForgetGuard;
    let queue = if async_oracle {
        Some(start_oracle_queue(config, &project, &abort_signal)?)
    } else {
        None
    };
    let mut oracle = OracleState {
        project,
        queue,
        fix_wave: FixWave::default(),
    };
    loop {
        // Keep ready tasks flowing while `OracleCopy` verifies committed snapshots in the
        // background; poll completed results before each task so failures reopen early (draining
        // in-flight checks on failure), and drain any remaining checks at the end of the deliverable.
        loop {
            if is_aborted(&abort_signal) {
                bail!("interrupted (CTRL+C)");
            }
            if !poll_oracle_queue(config, &dir, &mut oracle, &abort_signal).await? {
                return Ok(false);
            }
            let Some(task) = next_task_in(&dir, deliverable)? else {
                break;
            };
            if !run_one_task(config, &dir, &task, route, &mut oracle, &abort_signal).await? {
                return Ok(false);
            }
        }
        let Some(mut queue) = oracle.queue.take() else {
            break;
        };
        let backlog = load_backlog(&dir)?;
        oracle.fix_wave.prune_closed(&backlog);
        for deferred in oracle.fix_wave.take_deferred_if_ready() {
            queue.enqueue(&oracle.project, &deferred)?;
        }
        let drain = drain_oracle_queue(config, &dir, queue, &mut oracle.fix_wave, &abort_signal);
        match drain.await? {
            DrainOutcome::Clear => break,
            DrainOutcome::Paused => return Ok(false),
            DrainOutcome::Reopened => {
                oracle.queue = Some(start_oracle_queue(config, &oracle.project, &abort_signal)?);
            }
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
    if !oracle.fix_wave.deferred.is_empty() {
        let ids: Vec<&str> = oracle
            .fix_wave
            .deferred
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        say!(
            Warning,
            "Deferred async oracle(s) waiting for blocked fix-wave tasks: {}",
            ids.join(", ")
        );
    }
    Ok(false)
}

fn reopen_if_done(dir: &Path, task_id: &str) -> Result<bool> {
    if read_task(dir, task_id)?.status() == TaskStatus::Done {
        crate::infra::harness::board::backlog::reopen_task(dir, task_id)?;
        return Ok(true);
    }
    Ok(false)
}

/// The output of the command is often enough for the first new try. From this failure on,
/// `PenBuild` chooses who goes on, such as `PenFix` to find the cause.
const FIRST_ROUTED_FAILURE: usize = 2;

fn is_routed(failures: usize, limit: usize) -> bool {
    failures >= limit.min(FIRST_ROUTED_FAILURE)
}

/// Returns whether to go on, and whether the task is open again.
async fn route_oracle_failure(
    config: &AppContext,
    dir: &Path,
    failure: &super::async_oracle::AsyncOracleFailure,
    count: usize,
    abort_signal: &AbortSignal,
) -> Result<(bool, bool)> {
    let task_id = &failure.task.id;
    // First, as neither a helper nor the user can do anything with a task that is done.
    reopen_if_done(dir, task_id)?;
    let task = read_task(dir, task_id)?;
    let subject = lead::Subject::task(&task);
    let route = choose_route(config, &subject, count, abort_signal).await?;
    let next = follow_route(config, dir, &subject, count, route, abort_signal).await?;
    let keep_going = settle(config, dir, &task, next, abort_signal).await?;
    let reopened = !read_task(dir, task_id)?.status().is_closed();
    Ok((keep_going, reopened))
}

async fn reopen_failed_oracles(
    config: &AppContext,
    dir: &Path,
    mut failures: Vec<super::async_oracle::AsyncOracleFailure>,
    fix_wave: &mut FixWave,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    let limit = config.settings.harness_limits().task_failures;
    let all_ids: Vec<String> = failures.iter().map(|f| f.task.id.clone()).collect();
    // Reopen the tasks that are simply tried again before those that someone decides on, so that
    // a `Stop` never leaves another failed task marked `Done`.
    failures.sort_by_key(|f| is_routed(attempts::failure_count(&f.task.id) + 1, limit));
    let mut reopened = Vec::new();
    let mut paused = false;
    for failure in failures {
        let task_id = &failure.task.id;
        let peer_ids: Vec<&str> = all_ids
            .iter()
            .filter(|id| id.as_str() != task_id.as_str())
            .map(String::as_str)
            .collect();
        let reason = format_oracle_failure_reason(&failure, &peer_ids);
        about(&format!("{}/{}", failure.task.deliverable, task_id));
        attempts::record_failure(task_id, &reason);
        lead::tell(dir, task_id, &reason);
        let count = attempts::failure_count(task_id);
        if paused {
            if reopen_if_done(dir, task_id)? {
                reopened.push(task_id.clone());
            }
            continue;
        }
        if is_routed(count, limit) {
            let (keep_going, did_reopen) =
                route_oracle_failure(config, dir, &failure, count, abort_signal).await?;
            if did_reopen {
                reopened.push(task_id.clone());
            }
            paused = !keep_going;
        } else {
            crate::infra::harness::board::backlog::reopen_task(dir, task_id)?;
            reopened.push(task_id.clone());
            note(config, "async_oracle_reopened", &failure.command);
            say!(
                Warning,
                "Reopening {task_id} after deferred oracle failure ({count}/{limit})."
            );
        }
    }
    fix_wave.record_reopened(reopened);
    Ok(!paused)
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
    let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::harness::board::backlog::PlannedTask;
    use crate::infra::harness::flow::pipeline::async_oracle::AsyncOracleFailure;

    fn sample_task(id: &str) -> BacklogTask {
        BacklogTask {
            deliverable: "D-3".into(),
            plan: PlannedTask {
                id: id.into(),
                title: format!("task {id}"),
                oracle: "cargo test".into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn the_lead_routes_from_the_second_failure_or_the_last_one() {
        let routed = |limit| (1..=4).map(|v| is_routed(v, limit)).collect::<Vec<_>>();
        assert_eq!(routed(1), [true, true, true, true]);
        assert_eq!(routed(2), [false, true, true, true]);
        assert_eq!(routed(3), [false, true, true, true]);
    }

    #[test]
    fn fix_wave_enqueues_immediately_when_idle() {
        let mut wave = FixWave::default();
        let ready = wave.complete_task(sample_task("T-1"), true);
        assert_eq!(
            ready.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["T-1"]
        );
        assert!(!wave.is_active());
    }

    #[test]
    fn fix_wave_holds_oracles_until_all_reopened_tasks_finish() {
        let mut wave = FixWave::default();
        wave.record_reopened(["T-18".into(), "T-19".into()]);

        // First reopened task and unrelated task both wait for T-19.
        assert!(wave.complete_task(sample_task("T-18"), true).is_empty());
        assert!(wave.complete_task(sample_task("T-20"), true).is_empty());
        assert!(wave.is_active());

        // Completing T-19 flushes all deferred tasks in order against the fixed HEAD.
        let ready = wave.complete_task(sample_task("T-19"), true);
        assert_eq!(
            ready.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["T-18", "T-20", "T-19"]
        );
        assert!(!wave.is_active());
    }

    #[test]
    fn fix_wave_closing_without_oracle_still_flushes_peers() {
        let mut wave = FixWave::default();
        wave.record_reopened(["T-18".into(), "T-19".into()]);
        assert!(wave.complete_task(sample_task("T-18"), true).is_empty());

        let ready = wave.complete_task(sample_task("T-19"), false);
        assert_eq!(
            ready.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["T-18"]
        );
        assert!(!wave.is_active());
    }

    #[test]
    fn format_oracle_failure_reason_mentions_peers_only_when_present() {
        let failure = AsyncOracleFailure {
            task: sample_task("T-18"),
            command: "cargo test view".into(),
            output: "exit_code=101".into(),
        };
        let solo = format_oracle_failure_reason(&failure, &[]);
        assert!(!solo.contains("Other tasks in the same verification wave"));

        let shared = format_oracle_failure_reason(&failure, &["T-19"]);
        assert!(shared.contains("Other tasks in the same verification wave also failed (T-19)"));
        assert!(shared.contains("Keep their commits and changes untouched"));
        assert!(shared.contains("status: \"done\""));
        assert!(shared.contains("missing_scope"));
    }

    #[test]
    fn fix_wave_does_not_flush_deferred_while_pending_task_remains() {
        let mut wave = FixWave::default();
        wave.record_reopened(["T-18".into(), "T-19".into()]);
        assert!(wave.complete_task(sample_task("T-18"), true).is_empty());

        // While T-19 is still pending (e.g. blocked), deferred oracles must not run on a partial HEAD.
        assert!(wave.take_deferred_if_ready().is_empty());
        assert!(wave.is_active());

        // Once T-19 is closed externally, pruning unlocks the deferred oracle.
        let mut t19_closed = sample_task("T-19");
        t19_closed.run.status = TaskStatus::Done;
        wave.prune_closed(&[t19_closed]);
        let ready = wave.take_deferred_if_ready();
        assert_eq!(
            ready.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            ["T-18"]
        );
        assert!(!wave.is_active());
    }
}
