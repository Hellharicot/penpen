//! Work held until a lane is free: its state and readiness. It starts nothing.
use crate::base::AbortSignal;
use crate::infra::chat::AppContext;
use crate::infra::harness::board::specs::SpecsYaml;
use crate::infra::harness::flow::gate::Answer;

use anyhow::{Result, bail};

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// `build::is_running` also covers Review and the closing menu. This flag says specifically
/// that Exec finished its deliverables, which is when deferred work may start.
static EXEC_FINISHED: AtomicBool = AtomicBool::new(false);

static EXEC_FINISHED_GENERATION: AtomicU64 = AtomicU64::new(0);

pub(super) fn set_exec_finished(finished: bool) {
    EXEC_FINISHED.store(finished, Ordering::SeqCst);
    EXEC_FINISHED_GENERATION.store(
        if finished {
            crate::infra::harness::runtime::build::generation()
        } else {
            0
        },
        Ordering::SeqCst,
    );
}

pub(super) fn exec_finished() -> bool {
    EXEC_FINISHED.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WaitFor {
    Plan,
    Exec,
    Both,
}

/// A Plan request held until the selected lane generations finish. Validation and
/// `start_plan` share the SPECS lock, so Design cannot replace the specs before the snapshot.
#[derive(Clone)]
pub(super) struct DeferredPlan {
    pub(super) config: AppContext,
    pub(super) abort_signal: AbortSignal,
    pub(super) answer: Answer,
    pub(super) dir: PathBuf,
    pub(super) specs: SpecsYaml,
    pub(super) wait: WaitFor,
    pub(super) plan_generation: u64,
    pub(super) exec_generation: u64,
}

static DEFERRED_PLAN: Mutex<Option<DeferredPlan>> = Mutex::new(None);

/// Saved `AppContext` when Plan releases a deliverable while Build is finishing or paused on Plan.
static PENDING_BUILD_WAKE: Mutex<Option<AppContext>> = Mutex::new(None);

/// Serializes queue handoffs with explicit starts and feature closing. Reentrant because a
/// reset clears queues while the closing path already holds this lock.
static HANDOFF: parking_lot::ReentrantMutex<()> = parking_lot::ReentrantMutex::new(());

pub(super) fn handoff_lock() -> parking_lot::ReentrantMutexGuard<'static, ()> {
    HANDOFF.lock()
}

pub(super) fn deferred_plan_lock() -> std::sync::MutexGuard<'static, Option<DeferredPlan>> {
    DEFERRED_PLAN.lock().unwrap_or_else(|err| err.into_inner())
}

pub(super) fn pending_build_wake_lock() -> std::sync::MutexGuard<'static, Option<AppContext>> {
    PENDING_BUILD_WAKE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

pub(super) fn clear_deferred_plan() {
    let _handoff = handoff_lock();
    *deferred_plan_lock() = None;
}

pub(super) fn clear_pending_build_wake() {
    *pending_build_wake_lock() = None;
}

pub(super) fn reset_deferred_work() {
    let _handoff = handoff_lock();
    clear_deferred_plan();
    clear_pending_build_wake();
    set_exec_finished(false);
}

pub(super) fn validate_deferred_plan(
    plan: &DeferredPlan,
    current_dir: &Path,
    current_specs: &SpecsYaml,
) -> Result<()> {
    if plan.dir != current_dir {
        bail!("the project changed while Exec was running");
    }
    if plan.specs != *current_specs {
        bail!("the specs changed while Exec was running");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Readiness {
    NotReady,
    Ready,
    Stale,
}

fn exec_readiness_at(
    generation: u64,
    current_generation: u64,
    finished_generation: u64,
    finished: bool,
) -> Readiness {
    if finished && finished_generation == generation {
        return Readiness::Ready;
    }
    if current_generation != generation && finished_generation != generation {
        return Readiness::Stale;
    }
    Readiness::NotReady
}

fn exec_readiness(generation: u64) -> Readiness {
    exec_readiness_at(
        generation,
        crate::infra::harness::runtime::build::generation(),
        EXEC_FINISHED_GENERATION.load(Ordering::SeqCst),
        EXEC_FINISHED.load(Ordering::SeqCst),
    )
}

fn plan_slot_ready(plan: &DeferredPlan) -> bool {
    !crate::infra::harness::runtime::plan::is_running()
        && crate::infra::harness::runtime::plan::generation() > plan.plan_generation
}

pub(super) fn deferred_readiness(plan: &DeferredPlan) -> Readiness {
    match plan.wait {
        WaitFor::Plan => {
            if plan_slot_ready(plan) {
                Readiness::Ready
            } else {
                Readiness::NotReady
            }
        }
        WaitFor::Exec => exec_readiness(plan.exec_generation),
        WaitFor::Both => {
            let exec = exec_readiness(plan.exec_generation);
            if exec == Readiness::Stale {
                Readiness::Stale
            } else if exec == Readiness::Ready && plan_slot_ready(plan) {
                Readiness::Ready
            } else {
                Readiness::NotReady
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_generations_distinguish_ready_pending_and_stale_requests() {
        assert_eq!(exec_readiness_at(7, 7, 7, true), Readiness::Ready);
        assert_eq!(
            exec_readiness_at(7, 8, 7, true),
            Readiness::Ready,
            "the closing menu is still the generation that finished"
        );
        assert_eq!(exec_readiness_at(7, 7, 0, false), Readiness::NotReady);
        assert_eq!(
            exec_readiness_at(7, 8, 0, false),
            Readiness::Stale,
            "a newer lane invalidates the old request"
        );
        assert_eq!(exec_readiness_at(7, 9, 8, true), Readiness::Stale);
    }

    #[test]
    fn deferred_plan_refuses_another_project_or_changed_specs() {
        use crate::base::create_abort_signal;
        use crate::infra::chat::AppContext;
        use crate::infra::harness::board::specs::SpecsYaml;
        use crate::infra::harness::flow::gate::Answer;
        use std::path::PathBuf;

        let dir = PathBuf::from("/tmp/penpen-deferred/.penpen/harness");
        let plan = DeferredPlan {
            config: AppContext::default(),
            abort_signal: create_abort_signal(),
            answer: Answer::GoOn,
            dir: dir.clone(),
            specs: SpecsYaml::default(),
            wait: WaitFor::Exec,
            plan_generation: 0,
            exec_generation: 0,
        };
        validate_deferred_plan(&plan, &dir, &SpecsYaml::default()).unwrap();

        let other = PathBuf::from("/tmp/other/.penpen/harness");
        let err = validate_deferred_plan(&plan, &other, &SpecsYaml::default()).unwrap_err();
        assert!(err.to_string().contains("project changed"), "{err}");

        let changed = SpecsYaml {
            next_id: 2,
            ..SpecsYaml::default()
        };
        let err = validate_deferred_plan(&plan, &dir, &changed).unwrap_err();
        assert!(err.to_string().contains("specs changed"), "{err}");
    }
}
