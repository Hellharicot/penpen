//! The last checks of a deliverable change no code when they pass, so `PenTrace` can trace the
//! first task of the next deliverable meanwhile. The outline holds as long as `HEAD` does.
use super::closing::defers_closing;
use crate::base::{AbortSignal, create_abort_signal, wait_abort_signal};
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::trace_ahead;
use crate::infra::harness::agents::outline::changed_between;
use crate::infra::harness::board::backlog::{
    BacklogTask, has_pending_plan_deliverables, load_deliverables, task_after,
};
use crate::infra::harness::board::run;
use crate::infra::harness::runtime::lanes::lane_context;
use crate::infra::harness::workspace::git::head_commit;

use anyhow::Result;

use std::future::Future;
use std::path::Path;

/// The result of `work`, which checks `deliverable`. `passed` says whether the code stays as
/// it is: otherwise the outline is forgotten, and written again in its turn.
pub(super) async fn trace_next_during<T>(
    config: &AppContext,
    dir: &Path,
    deliverable: Option<&str>,
    abort_signal: &AbortSignal,
    work: impl Future<Output = Result<T>>,
    passed: impl Fn(&T) -> bool,
) -> Result<T> {
    let Some(task) = next_task(config, dir, deliverable)? else {
        return work.await;
    };
    let stop = create_abort_signal();
    // It has its own pilot, and the work may start agents too.
    let context = lane_context(config);
    let trace = async {
        let forward = async {
            wait_abort_signal(abort_signal).await;
            stop.set_ctrlc();
            std::future::pending::<()>().await
        };
        tokio::select! {
            traced = trace_ahead(&context, dir, &task, stop.clone()) => traced,
            () = forward => unreachable!(),
        }
    };
    tokio::pin!(work, trace);
    let mut traced = None;
    let result = loop {
        tokio::select! {
            result = &mut work => break result,
            done = &mut trace, if traced.is_none() => traced = Some(done),
        }
    };
    let is_kept = result.as_ref().is_ok_and(&passed);
    if !is_kept {
        stop.set_ctrlc();
    }
    let traced = match traced {
        Some(traced) => traced,
        None => trace.await,
    };
    if let Err(err) = &traced
        && is_kept
    {
        say!(Dim, "{} will be traced in its turn: {err:#}", task.id);
    }
    if !is_kept || traced.is_err() {
        run::forget_outline(dir, &task.id)?;
    }
    result
}

/// `None` when something else comes before it: a review, a merge, or the plan, which cannot
/// change a task that has an outline.
fn next_task(
    config: &AppContext,
    dir: &Path,
    deliverable: Option<&str>,
) -> Result<Option<BacklogTask>> {
    let Some(current) = deliverable else {
        return Ok(None);
    };
    if crate::infra::harness::runtime::plan::is_running()
        || has_pending_plan_deliverables(dir)?
        || !defers_closing(config, dir)?
    {
        return Ok(None);
    }
    let next = task_after(dir, current)?;
    let Some(task) = next.filter(|v| !v.validation_only && v.run.outline.is_none()) else {
        return Ok(None);
    };
    let deliverables = load_deliverables(dir)?;
    if let Some(next) = deliverables.iter().find(|d| d.id == task.deliverable) {
        let changed = changed_between(&next.planned_at, &head_commit());
        run::set_changed_since_plan(dir, &next.id, &changed)?;
    }
    Ok(Some(task))
}
