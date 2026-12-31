//! Sequential background verification of committed tasks on isolated snapshot copies.
//!
//! When `code.async_oracle` is enabled, `report_task` skips synchronous `verify_task` (for
//! commands permitted by `CommandPolicy`) so `PenDev` can move on immediately after committing.
//! Each committed task is queued here, exported to its own reusable `oracle-{id}` copy (with an
//! isolated `.git` snapshot, preserved unchanged `mtime`s, and a separate `oracle-build-{id}`
//! target directory), and verified strictly sequentially. Completed results are streamed back so
//! `run_tasks` can poll and reopen failures before starting the next task, and any remaining checks
//! drain before deliverable acceptance.

use crate::base::{AbortSignal, create_abort_signal};
use crate::domain::config::settings::Settings;
use crate::domain::tools::output::truncate_tool_output_with;
use crate::domain::ui_port::say;
use crate::infra::harness::board::backlog::BacklogTask;
use crate::infra::harness::lane::{Lane, mark};
use crate::infra::harness::logs::activity::{HarnessEvent, log_event, with_subject};
use crate::infra::harness::sandbox::oracle::run_success_command_in;
use crate::infra::harness::sandbox::tester::OracleCopy;
use crate::infra::tools::snapshot::git_in;

use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Instant;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

pub(super) struct AsyncOracleJob {
    pub task: BacklogTask,
    pub commit: String,
}

pub(super) struct AsyncOracleFailure {
    pub task: BacklogTask,
    pub command: String,
    pub output: String,
}

#[derive(Default)]
pub(super) struct AsyncOracleOutcome {
    pub passed: Vec<String>,
    pub skipped: Vec<String>,
    pub failures: Vec<AsyncOracleFailure>,
}

impl AsyncOracleOutcome {
    pub(super) fn merge(&mut self, other: Self) {
        self.passed.extend(other.passed);
        self.skipped.extend(other.skipped);
        self.failures.extend(other.failures);
    }
}

enum AsyncOracleResult {
    Passed(String),
    Skipped(String),
    Failed(Box<AsyncOracleFailure>),
}

pub(super) struct AsyncOracleQueue {
    tx: Option<UnboundedSender<AsyncOracleJob>>,
    results_rx: UnboundedReceiver<AsyncOracleResult>,
    handle: Option<JoinHandle<Result<()>>>,
    worker_abort: AbortSignal,
    parent_abort: AbortSignal,
    queued: usize,
}

impl AsyncOracleQueue {
    /// Starts a dedicated single-threaded `Build`-lane worker that executes queued task oracles
    /// one at a time without blocking `PenDev` or contending on the project's `target/` directory.
    pub(super) fn start(
        settings: Settings,
        project: PathBuf,
        parent_abort: AbortSignal,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::unbounded_channel::<AsyncOracleJob>();
        let (results_tx, results_rx) = mpsc::unbounded_channel::<AsyncOracleResult>();
        let worker_abort = create_abort_signal();
        let signal = worker_abort.clone();
        let outer_abort = parent_abort.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<()>>(1);
        let handle = std::thread::Builder::new()
            .name("penpen-async-oracle".to_string())
            .spawn(move || {
                run_worker(
                    settings,
                    project,
                    rx,
                    results_tx,
                    signal,
                    outer_abort,
                    ready_tx,
                )
            })
            .context("Unable to spawn async oracle worker thread")?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx: Some(tx),
                results_rx,
                handle: Some(handle),
                worker_abort,
                parent_abort,
                queued: 0,
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                bail!("Async oracle worker exited during startup")
            }
        }
    }

    /// Captures the current `HEAD` commit and queues `task` for background verification.
    pub(super) fn enqueue(&mut self, project: &Path, task: &BacklogTask) -> Result<()> {
        if task.validation_only || task.success_command().trim().is_empty() {
            return Ok(());
        }
        let tx = self
            .tx
            .as_ref()
            .context("Async oracle queue is already closed")?;
        let commit = git_in(project, &["rev-parse", "HEAD"], None)
            .context("Unable to capture HEAD commit for async oracle")?;
        let commit = commit.trim().to_string();
        tx.send(AsyncOracleJob {
            task: task.clone(),
            commit,
        })
        .map_err(|_| anyhow!("Async oracle worker stopped before accepting `{}`", task.id))?;
        self.queued += 1;
        say!(Dim, "Queued async oracle for {}.", task.id);
        Ok(())
    }

    pub(super) fn queued(&self) -> usize {
        self.queued
    }

    /// Collects any oracle results that have already finished without blocking the worker.
    pub(super) fn poll_results(&mut self) -> AsyncOracleOutcome {
        let mut outcome = AsyncOracleOutcome::default();
        while let Ok(res) = self.results_rx.try_recv() {
            self.queued = self.queued.saturating_sub(1);
            match res {
                AsyncOracleResult::Passed(id) => outcome.passed.push(id),
                AsyncOracleResult::Skipped(id) => outcome.skipped.push(id),
                AsyncOracleResult::Failed(failure) => outcome.failures.push(*failure),
            }
        }
        outcome
    }

    /// Closes the queue, waits for all in-flight and pending checks to complete, and returns
    /// any remaining passed task IDs and failures not already returned by `poll_results`.
    /// Propagates startup/worker/cancellation errors.
    pub(super) async fn finish(mut self) -> Result<AsyncOracleOutcome> {
        drop(self.tx.take());
        let handle = self
            .handle
            .take()
            .context("Async oracle queue already finished")?;
        if self.queued > 0 {
            say!(Dim, "Waiting for {} async oracle check(s)...", self.queued);
        }
        if self.parent_abort.aborted() {
            self.worker_abort.set_ctrlc();
        }
        tokio::task::spawn_blocking(move || {
            handle
                .join()
                .map_err(|_| anyhow!("Async oracle worker panicked"))?
        })
        .await
        .context("Failed to join async oracle worker")??;
        if self.parent_abort.aborted() {
            bail!("interrupted (CTRL+C)");
        }
        Ok(self.poll_results())
    }
}

impl Drop for AsyncOracleQueue {
    fn drop(&mut self) {
        drop(self.tx.take());
        let Some(handle) = self.handle.take() else {
            return;
        };
        self.worker_abort.set_ctrlc();
        join_off_async(handle);
    }
}

fn join_off_async(handle: JoinHandle<Result<()>>) {
    // Avoid blocking an async runtime thread if dropped early.
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn_blocking(move || {
            let _ = handle.join();
        });
    } else {
        let _ = handle.join();
    }
}

fn run_worker(
    settings: Settings,
    project: PathBuf,
    mut rx: mpsc::UnboundedReceiver<AsyncOracleJob>,
    results_tx: UnboundedSender<AsyncOracleResult>,
    signal: AbortSignal,
    outer_abort: AbortSignal,
    ready_tx: std::sync::mpsc::SyncSender<Result<()>>,
) -> Result<()> {
    mark(Lane::Build);
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let msg = format!("Unable to start async oracle runtime: {err}");
            let _ = ready_tx.send(Err(anyhow!("{msg}")));
            return Err(anyhow!("{msg}"));
        }
    };
    let _ = ready_tx.send(Ok(()));
    rt.block_on(async move {
        while let Some(job) = rx.recv().await {
            if signal.aborted() || outer_abort.aborted() {
                bail!("interrupted (CTRL+C)");
            }
            let result = run_job(
                &settings,
                &project,
                job,
                signal.clone(),
                outer_abort.clone(),
            )
            .await?;
            if results_tx.send(result).is_err() {
                break;
            }
        }
        Ok(())
    })
}

fn spawn_abort_watcher(
    run_abort: AbortSignal,
    worker_abort: AbortSignal,
    parent_abort: AbortSignal,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while !run_abort.aborted() {
            if worker_abort.aborted() || parent_abort.aborted() {
                run_abort.set_ctrlc();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
}

fn fail_job(
    settings: &Settings,
    task: BacklogTask,
    command: String,
    raw_output: String,
    label: &str,
) -> AsyncOracleFailure {
    let max_chars = settings.tools.read().max_tool_output_chars;
    let output = truncate_tool_output_with(raw_output, max_chars);
    log_event(
        &settings.harness,
        &HarnessEvent {
            role: "PenOracle",
            event: "async_oracle_failed",
            tool: "run_oracle",
            detail: &output,
            ..Default::default()
        },
    );
    say!(Failed, "{label} for {}: `{command}`", task.id);
    AsyncOracleFailure {
        task,
        command,
        output,
    }
}

async fn run_job(
    settings: &Settings,
    project: &Path,
    job: AsyncOracleJob,
    worker_abort: AbortSignal,
    parent_abort: AbortSignal,
) -> Result<AsyncOracleResult> {
    let command = job.task.success_command().to_string();
    let subject = format!("{}/{}", job.task.deliverable, job.task.id);
    let task_id = job.task.id.clone();
    let start = Instant::now();

    with_subject(subject, async {
        if worker_abort.aborted() || parent_abort.aborted() {
            bail!("interrupted (CTRL+C)");
        }
        let copy = match OracleCopy::export_commit(project, &job.commit) {
            Ok(copy) => copy,
            Err(err) => {
                return Ok(AsyncOracleResult::Failed(Box::new(fail_job(
                    settings,
                    job.task,
                    command,
                    err.to_string(),
                    "Async oracle snapshot failed",
                ))));
            }
        };
        let run_abort = create_abort_signal();
        let watch = spawn_abort_watcher(
            run_abort.clone(),
            worker_abort.clone(),
            parent_abort.clone(),
        );
        let result = run_success_command_in(
            settings,
            copy.root(),
            &job.task,
            copy.env(),
            Some(run_abort.clone()),
        )
        .await;
        run_abort.set_ctrlc();
        watch.abort();
        if worker_abort.aborted() || parent_abort.aborted() {
            bail!("interrupted (CTRL+C)");
        }
        Ok(classify_oracle_result(
            settings, job.task, task_id, command, start, result,
        ))
    })
    .await
}

fn classify_oracle_result(
    settings: &Settings,
    task: BacklogTask,
    task_id: String,
    command: String,
    start: Instant,
    result: Result<Option<serde_json::Value>>,
) -> AsyncOracleResult {
    match result {
        Ok(None) => {
            let detail = format!("refused by command policy: {command}");
            log_event(
                &settings.harness,
                &HarnessEvent {
                    role: "PenOracle",
                    event: "async_oracle_skipped",
                    tool: "run_oracle",
                    detail: &detail,
                    ..Default::default()
                },
            );
            say!(
                Warning,
                "Async oracle skipped for {task_id}: `{command}` is not allowed without approval."
            );
            AsyncOracleResult::Skipped(task_id)
        }
        Ok(Some(value)) if value["exit_code"] == 0 => {
            let elapsed = format!("{}ms", start.elapsed().as_millis());
            log_event(
                &settings.harness,
                &HarnessEvent {
                    role: "PenOracle",
                    event: "async_oracle_passed",
                    tool: "run_oracle",
                    detail: &elapsed,
                    ..Default::default()
                },
            );
            say!(Dim, "Async oracle passed for {task_id} ({elapsed}).");
            AsyncOracleResult::Passed(task_id)
        }
        Ok(Some(value)) => AsyncOracleResult::Failed(Box::new(fail_job(
            settings,
            task,
            command,
            format_oracle_failure(&value),
            "Async oracle failed",
        ))),
        Err(err) => AsyncOracleResult::Failed(Box::new(fail_job(
            settings,
            task,
            command,
            err.to_string(),
            "Async oracle error",
        ))),
    }
}

fn format_oracle_failure(value: &serde_json::Value) -> String {
    let mut parts = Vec::new();
    if let Some(code) = value.get("exit_code") {
        parts.push(format!("exit_code={code}"));
    }
    for key in ["output", "stdout", "stderr"] {
        if let Some(text) = value.get(key).and_then(|v| v.as_str()) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
        }
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::config::settings::Settings;
    use crate::infra::harness::board::backlog::{BacklogTask, PlannedTask};

    #[test]
    fn format_oracle_failure_collects_code_and_output() {
        let val = serde_json::json!({
            "exit_code": 101,
            "stdout": "test foo ... FAILED",
            "stderr": "panicked at line 4"
        });
        let text = format_oracle_failure(&val);
        assert!(text.contains("exit_code=101"));
        assert!(text.contains("test foo ... FAILED"));
        assert!(text.contains("panicked at line 4"));
    }

    #[test]
    fn classify_oracle_result_skips_refused_command_without_marking_passed() {
        let settings = Settings::default();
        let task = BacklogTask {
            deliverable: "D-5".into(),
            plan: PlannedTask {
                id: "T-27".into(),
                title: "check".into(),
                oracle: "cargo check --bin penpen".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let result = classify_oracle_result(
            &settings,
            task,
            "T-27".into(),
            "cargo check --bin penpen".into(),
            Instant::now(),
            Ok(None),
        );
        assert!(matches!(result, AsyncOracleResult::Skipped(id) if id == "T-27"));
    }

    #[tokio::test]
    async fn async_oracle_queue_verifies_committed_snapshots_sequentially() {
        let dir = std::env::temp_dir().join(format!("penpen-async-oracle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| git_in(&dir, args, None).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(dir.join("ok.txt"), "pass\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "initial"]);

        let settings = Settings::default();
        let abort = create_abort_signal();
        let mut queue = AsyncOracleQueue::start(settings, dir.clone(), abort).unwrap();
        let pass_task = BacklogTask {
            deliverable: "D-1".into(),
            plan: PlannedTask {
                id: "T-1".into(),
                title: "ok".into(),
                oracle: "grep pass ok.txt".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let git_task = BacklogTask {
            deliverable: "D-1".into(),
            plan: PlannedTask {
                id: "T-2".into(),
                title: "git".into(),
                oracle: "git status --porcelain".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let fail_task = BacklogTask {
            deliverable: "D-1".into(),
            plan: PlannedTask {
                id: "T-3".into(),
                title: "fail".into(),
                oracle: "grep missing ok.txt".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        queue.enqueue(&dir, &pass_task).unwrap();
        queue.enqueue(&dir, &git_task).unwrap();
        queue.enqueue(&dir, &fail_task).unwrap();
        assert_eq!(queue.queued(), 3);

        // Mutating the live working tree after enqueue must not affect the exported commit snapshot.
        std::fs::write(dir.join("ok.txt"), "mutated\n").unwrap();

        let outcome = queue.finish().await.unwrap();
        assert_eq!(outcome.passed, vec!["T-1", "T-2"]);
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].task.id, "T-3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn poll_results_streams_outcomes_without_duplicating_on_finish() {
        let dir =
            std::env::temp_dir().join(format!("penpen-async-oracle-poll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| git_in(&dir, args, None).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        std::fs::write(dir.join("ok.txt"), "pass\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "initial"]);

        let settings = Settings::default();
        let abort = create_abort_signal();
        let mut queue = AsyncOracleQueue::start(settings, dir.clone(), abort).unwrap();
        let pass_task = BacklogTask {
            deliverable: "D-1".into(),
            plan: PlannedTask {
                id: "T-1".into(),
                title: "ok".into(),
                oracle: "grep pass ok.txt".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let fail_task = BacklogTask {
            deliverable: "D-1".into(),
            plan: PlannedTask {
                id: "T-2".into(),
                title: "fail".into(),
                oracle: "grep missing ok.txt".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        queue.enqueue(&dir, &pass_task).unwrap();
        queue.enqueue(&dir, &fail_task).unwrap();

        let (passed, failed) = collect_until_failed(&mut queue).await;
        assert_eq!(passed, vec!["T-1"]);
        assert_eq!(failed, vec!["T-2"]);
        assert_eq!(queue.queued(), 0);

        let remaining = queue.finish().await.unwrap();
        assert!(remaining.passed.is_empty());
        assert!(remaining.failures.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outcome_merge_preserves_all_entries() {
        let mut first = AsyncOracleOutcome {
            passed: vec!["T-1".into()],
            skipped: vec!["T-2".into()],
            failures: vec![AsyncOracleFailure {
                task: BacklogTask::default(),
                command: "cmd1".into(),
                output: "err1".into(),
            }],
        };
        let second = AsyncOracleOutcome {
            passed: vec!["T-3".into()],
            skipped: vec!["T-4".into()],
            failures: vec![AsyncOracleFailure {
                task: BacklogTask::default(),
                command: "cmd2".into(),
                output: "err2".into(),
            }],
        };
        first.merge(second);
        assert_eq!(first.passed, vec!["T-1", "T-3"]);
        assert_eq!(first.skipped, vec!["T-2", "T-4"]);
        assert_eq!(
            first
                .failures
                .iter()
                .map(|f| f.command.as_str())
                .collect::<Vec<_>>(),
            vec!["cmd1", "cmd2"]
        );
    }

    async fn collect_until_failed(queue: &mut AsyncOracleQueue) -> (Vec<String>, Vec<String>) {
        let mut passed = Vec::new();
        let mut failed = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while failed.is_empty() && std::time::Instant::now() < deadline {
            let polled = queue.poll_results();
            passed.extend(polled.passed);
            failed.extend(polled.failures.into_iter().map(|f| f.task.id.clone()));
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        (passed, failed)
    }
}
