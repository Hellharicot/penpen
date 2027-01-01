//! `PenTrace` prepares the next tasks while `PenDev` builds one, and while the last checks of a
//! deliverable run. One task at a time, on the lane of the build, so that it shares its language
//! servers. What was built meanwhile is only looked at when the task starts: see `trace_renewal`.
use super::closing::defers_closing;
use crate::base::{AbortSignal, create_abort_signal, wait_abort_signal};
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::trace_ahead;
use crate::infra::harness::agents::outline::changed_between;
use crate::infra::harness::board::backlog::{
    BacklogTask, has_pending_plan_deliverables, load_deliverables, read_task, tasks_ahead,
};
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::DeliverableStatus;
use crate::infra::harness::runtime::lanes::lane_context;
use crate::infra::harness::workspace::git::head_commit;

use anyhow::Result;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
struct Tracer {
    /// The task that `PenDev` works on. `None` until its own outline is ready, so that only one
    /// trace starts at a time.
    building: Option<String>,
    /// The one that is traced before its turn.
    tracing: Option<String>,
}

static TRACER: LazyLock<watch::Sender<Tracer>> =
    LazyLock::new(|| watch::channel(Tracer::default()).0);
static WORKER: Mutex<Option<(AbortSignal, JoinHandle<()>)>> = Mutex::new(None);

/// However the trace ends, nobody waits for it any longer.
struct TracingGuard;

impl Drop for TracingGuard {
    fn drop(&mut self) {
        TRACER.send_modify(|v| v.tracing = None);
    }
}

/// `task_id` starts: from now on, it is not traced ahead. Returns how long it took to finish its
/// trace, if it was in progress.
pub(super) async fn wait_for(task_id: &str) -> Duration {
    let start = Instant::now();
    TRACER.send_modify(|v| v.building = None);
    let mut tracer = TRACER.subscribe();
    // The sender is never dropped.
    let _ = tracer
        .wait_for(|v| v.tracing.as_deref() != Some(task_id))
        .await;
    start.elapsed()
}

/// `task_id` is being built. Does nothing when the tracer still works: it goes on from there.
pub(super) fn start(config: &AppContext, dir: &Path, task_id: &str, abort_signal: &AbortSignal) {
    TRACER.send_modify(|v| v.building = Some(task_id.to_string()));
    if config.settings.harness.read().trace_ahead == 0 {
        return;
    }
    let mut worker = WORKER.lock().unwrap_or_else(|err| err.into_inner());
    if worker.as_ref().is_some_and(|(_, v)| !v.is_finished()) {
        return;
    }
    let stop = create_abort_signal();
    // It has its own pilot.
    let context = lane_context(config);
    let (dir, signal, outer) = (dir.to_path_buf(), stop.clone(), abort_signal.clone());
    let handle = tokio::spawn(async move {
        let forward = async {
            wait_abort_signal(&outer).await;
            signal.set_ctrlc();
            std::future::pending::<()>().await
        };
        tokio::select! {
            () = trace_all(&context, &dir, &signal) => {}
            () = forward => unreachable!(),
        }
    });
    *worker = Some((stop, handle));
}

/// When the build pauses or ends.
pub(super) async fn stop() {
    let worker = WORKER.lock().unwrap_or_else(|err| err.into_inner()).take();
    if let Some((stop, handle)) = worker {
        stop.set_ctrlc();
        let _ = handle.await;
    }
}

async fn trace_all(config: &AppContext, dir: &Path, stop: &AbortSignal) {
    // Those are traced in their turn.
    let mut failed = HashSet::new();
    while !stop.aborted() {
        let (task, before) = match next(config, dir, &failed) {
            Ok(Some(found)) => found,
            Ok(None) => return,
            Err(err) => return say!(Dim, "The next tasks will be traced in their turn: {err:#}"),
        };
        let _guard = TracingGuard;
        if let Err(err) = trace_ahead(config, dir, &task, &before, stop.clone()).await {
            if !stop.aborted() {
                say!(Dim, "{} will be traced in its turn: {err:#}", task.id);
            }
            failed.insert(task.id.clone());
        }
    }
}

/// The next task to trace, marked as such, and those that come before it.
fn next(
    config: &AppContext,
    dir: &Path,
    failed: &HashSet<String>,
) -> Result<Option<(BacklogTask, Vec<BacklogTask>)>> {
    let Some(building) = TRACER.borrow().building.clone() else {
        return Ok(None);
    };
    let count = config.settings.harness.read().trace_ahead;
    let mut ahead = tasks_ahead(dir, &building, count, can_cross(config, dir)?)?;
    let is_untraced =
        |v: &BacklogTask| v.run.outline.is_none() && !v.validation_only && !failed.contains(&v.id);
    let Some(index) = ahead.iter().position(is_untraced) else {
        return Ok(None);
    };
    ahead.truncate(index + 1);
    let Some(task) = ahead.pop() else {
        return Ok(None);
    };
    note_changes_since_plan(dir, &task)?;
    // Those that only check the code change nothing to expect.
    ahead.retain(|v| !v.validation_only);
    let mut before = vec![read_task(dir, &building)?];
    before.append(&mut ahead);
    TRACER.send_modify(|v| v.tracing = Some(task.id.clone()));
    Ok(Some((task, before)))
}

/// Not when something else comes before the next deliverable: its plan, a review or a merge.
fn can_cross(config: &AppContext, dir: &Path) -> Result<bool> {
    Ok(!crate::infra::harness::runtime::plan::is_running()
        && !has_pending_plan_deliverables(dir)?
        && defers_closing(config, dir)?)
}

/// As when the deliverable starts, which is still to come.
fn note_changes_since_plan(dir: &Path, task: &BacklogTask) -> Result<()> {
    if run::deliverable_run(dir, &task.deliverable)?.status != DeliverableStatus::Planned {
        return Ok(());
    }
    let deliverables = load_deliverables(dir)?;
    if let Some(next) = deliverables.iter().find(|d| d.id == task.deliverable) {
        let changed = changed_between(&next.planned_at, &head_commit());
        run::set_changed_since_plan(dir, &next.id, &changed)?;
    }
    Ok(())
}
