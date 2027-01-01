//! Work held until a lane is free: its state and readiness. It starts nothing.
use crate::base::AbortSignal;
use crate::infra::chat::AppContext;
use crate::infra::harness::board::specs::Specs;
use crate::infra::harness::board::stories::Stories;
use crate::infra::harness::flow::gate::Answer;

use anyhow::{Result, bail};

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// `build::is_running` also covers Review and the closing menu. This flag says specifically
/// that Build finished its deliverables, which is when deferred work may start.
static BUILD_FINISHED: AtomicBool = AtomicBool::new(false);

static BUILD_FINISHED_GENERATION: AtomicU64 = AtomicU64::new(0);

pub(super) fn set_build_finished(finished: bool) {
    BUILD_FINISHED.store(finished, Ordering::SeqCst);
    BUILD_FINISHED_GENERATION.store(
        if finished {
            crate::infra::harness::runtime::build::generation()
        } else {
            0
        },
        Ordering::SeqCst,
    );
}

pub(super) fn build_finished() -> bool {
    BUILD_FINISHED.load(Ordering::SeqCst)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WaitFor {
    Plan,
    Build,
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
    pub(super) specs: Specs,
    pub(super) stories: Stories,
    pub(super) wait: WaitFor,
    pub(super) plan_generation: u64,
    pub(super) build_generation: u64,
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
    super::closing::reset_tags();
    if let Ok(project) = crate::infra::harness::workspace::project::project_root()
        && let Err(err) = crate::infra::harness::sandbox::suite::clear_suite(&project)
    {
        log::warn!("Unable to clear temporary PenTest suite: {err}");
        crate::domain::ui_port::say!(Warning, "Unable to clear temporary PenTest suite: {err}");
    }
    set_build_finished(false);
}

pub(super) fn validate_deferred_plan(
    plan: &DeferredPlan,
    current_dir: &Path,
    current_specs: &Specs,
    current_stories: &Stories,
) -> Result<()> {
    if plan.dir != current_dir {
        bail!("the project changed while Build was running");
    }
    if plan.specs != *current_specs {
        bail!("the specs changed while Build was running");
    }
    if plan.stories != *current_stories {
        bail!("the user stories changed while Build was running");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Readiness {
    NotReady,
    Ready,
    Stale,
}

fn build_readiness_at(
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

fn build_readiness(generation: u64) -> Readiness {
    build_readiness_at(
        generation,
        crate::infra::harness::runtime::build::generation(),
        BUILD_FINISHED_GENERATION.load(Ordering::SeqCst),
        BUILD_FINISHED.load(Ordering::SeqCst),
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
        WaitFor::Build => build_readiness(plan.build_generation),
        WaitFor::Both => {
            let build = build_readiness(plan.build_generation);
            if build == Readiness::Stale {
                Readiness::Stale
            } else if build == Readiness::Ready && plan_slot_ready(plan) {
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
    fn build_generations_distinguish_ready_pending_and_stale_requests() {
        assert_eq!(build_readiness_at(7, 7, 7, true), Readiness::Ready);
        assert_eq!(
            build_readiness_at(7, 8, 7, true),
            Readiness::Ready,
            "the closing menu is still the generation that finished"
        );
        assert_eq!(build_readiness_at(7, 7, 0, false), Readiness::NotReady);
        assert_eq!(
            build_readiness_at(7, 8, 0, false),
            Readiness::Stale,
            "a newer lane invalidates the old request"
        );
        assert_eq!(build_readiness_at(7, 9, 8, true), Readiness::Stale);
    }

    #[test]
    fn deferred_plan_refuses_another_project_or_changed_specs() {
        use crate::base::create_abort_signal;
        use crate::infra::chat::AppContext;
        use crate::infra::harness::board::specs::Specs;
        use crate::infra::harness::flow::gate::Answer;
        use std::path::PathBuf;

        let dir = PathBuf::from("/tmp/penpen-deferred/.penpen/harness");
        let plan = DeferredPlan {
            config: AppContext::default(),
            abort_signal: create_abort_signal(),
            answer: Answer::GoOn,
            dir: dir.clone(),
            specs: Specs::default(),
            stories: Stories::default(),
            wait: WaitFor::Build,
            plan_generation: 0,
            build_generation: 0,
        };
        validate_deferred_plan(&plan, &dir, &Specs::default(), &Stories::default()).unwrap();

        let other = PathBuf::from("/tmp/other/.penpen/harness");
        let err = validate_deferred_plan(&plan, &other, &Specs::default(), &Stories::default())
            .unwrap_err();
        assert!(err.to_string().contains("project changed"), "{err}");

        let changed = Specs {
            next_id: 2,
            ..Specs::default()
        };
        let err = validate_deferred_plan(&plan, &dir, &changed, &Stories::default()).unwrap_err();
        assert!(err.to_string().contains("specs changed"), "{err}");

        let changed_stories = Stories {
            next_id: 2,
            ..Stories::default()
        };
        let err =
            validate_deferred_plan(&plan, &dir, &Specs::default(), &changed_stories).unwrap_err();
        assert!(err.to_string().contains("user stories changed"), "{err}");
    }
}
