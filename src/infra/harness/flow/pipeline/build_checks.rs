use super::queue::{handoff_lock, pending_build_wake_lock};
use crate::infra::chat::AppContext;
use crate::infra::harness::board::backlog::{has_pending_plan_deliverables, next_deliverable};
use crate::infra::harness::workspace::project::project_harness_dir;

/// Rechecks atomically under `handoff_lock` so a concurrent Plan start cannot
/// slip past `run_deliverables` into `finish_feature`.
pub(super) fn check_build_wait_for_plan(config: &AppContext) -> Option<bool> {
    let _handoff = handoff_lock();
    let Ok(dir) = project_harness_dir() else {
        return Some(false);
    };
    if next_deliverable(&dir).ok().flatten().is_some() {
        return None;
    }
    if crate::infra::harness::runtime::plan::is_running()
        || has_pending_plan_deliverables(&dir).unwrap_or(false)
    {
        *pending_build_wake_lock() = Some(config.clone());
        return Some(true);
    }
    Some(false)
}

/// Returns `true` if a ready deliverable appeared and the build loop should continue.
pub(super) fn recheck_build_after_pause(config: &AppContext) -> bool {
    let _handoff = handoff_lock();
    let dir = project_harness_dir().ok();
    let ready_now = dir
        .as_deref()
        .and_then(|d| next_deliverable(d).ok().flatten())
        .is_some();
    if ready_now {
        return true;
    }
    let waiting_for_plan = crate::infra::harness::runtime::plan::is_running()
        || dir
            .as_deref()
            .and_then(|d| has_pending_plan_deliverables(d).ok())
            .unwrap_or(false);
    if waiting_for_plan {
        *pending_build_wake_lock() = Some(config.clone());
        return false;
    }
    crate::infra::harness::runtime::build::step("waits — `:resume` goes on");
    false
}
