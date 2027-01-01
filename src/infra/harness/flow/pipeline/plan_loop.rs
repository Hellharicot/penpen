use super::build_loop::{maybe_wake_build_on_exit, start_build};
use super::journal::{about, log_new_increment};
use super::plan_steps::{
    await_plan_audit_gate, fresh_start_phase, run_plan_audit, run_plan_planner,
};
use super::queue::{
    DeferredPlan, Readiness, WaitFor, clear_deferred_plan, deferred_plan_lock, deferred_readiness,
    handoff_lock, pending_build_wake_lock, validate_deferred_plan,
};
use crate::base::AbortSignal;
use crate::domain::config::settings::AuditMode;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::board::backlog::{
    all_deliverables_finished, has_pending_plan_deliverables, next_deliverable,
};
use crate::infra::harness::board::specs::{load_specs, read_specs};
use crate::infra::harness::board::state::Verdict;
use crate::infra::harness::flow::gate::Answer;
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::{Result, bail};
use std::path::Path;

pub(super) fn defer_plan(
    config: &AppContext,
    abort_signal: AbortSignal,
    answer: Answer,
    wait: WaitFor,
    plan_generation: u64,
    build_generation: u64,
) -> Result<()> {
    let _handoff = handoff_lock();
    let dir = project_harness_dir()?;
    let specs = load_specs(&dir)?;
    let stories = crate::infra::harness::board::stories::load_stories(&dir)?;
    let already_idle = match wait {
        WaitFor::Plan => !crate::infra::harness::runtime::plan::is_running(),
        WaitFor::Build => !crate::infra::harness::runtime::build::is_running(),
        WaitFor::Both => {
            !crate::infra::harness::runtime::plan::is_running()
                && !crate::infra::harness::runtime::build::is_running()
        }
    };
    if already_idle {
        clear_deferred_plan();
        if abort_signal.aborted() {
            say!(Paused, "The deferred Plan request was cancelled.");
            return Ok(());
        }
        return launch_plan_from_specs(config, &dir, answer);
    }
    *deferred_plan_lock() = Some(DeferredPlan {
        config: config.clone(),
        abort_signal,
        answer,
        dir,
        specs,
        stories,
        wait,
        plan_generation,
        build_generation,
    });
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    match wait {
        WaitFor::Plan => say!(Next, "The current specs are queued for the next Plan slot."),
        WaitFor::Build => say!(
            Next,
            "Build is still working. The current specs will be sent to the Plan lane when Build finishes."
        ),
        WaitFor::Both => say!(
            Next,
            "The current specs will be sent to the Plan lane when Plan and Build finish."
        ),
    }
    start_deferred_plan();
    Ok(())
}

/// Starts a request only when its selected lane generations are ready. This is synchronous so
/// the SPECS guard covers validation, phase preparation, the increment snapshot, and `plan::start`.
fn start_deferred_plan() {
    let _handoff = handoff_lock();
    let plan = deferred_plan_lock().clone();
    let Some(plan) = plan else {
        return;
    };
    match deferred_readiness(&plan) {
        Readiness::NotReady => return,
        Readiness::Stale => {
            deferred_plan_lock().take();
            say!(
                Paused,
                "The deferred Plan request is stale and was cancelled."
            );
            return;
        }
        Readiness::Ready => {}
    }
    deferred_plan_lock().take();
    if plan.abort_signal.aborted() {
        say!(Paused, "The deferred Plan request was cancelled.");
        return;
    }
    let started = (|| -> Result<()> {
        let _specs =
            crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
        let _stories =
            crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STORIES);
        let current_dir = project_harness_dir()?;
        let current_specs = load_specs(&plan.dir)?;
        let current_stories = crate::infra::harness::board::stories::load_stories(&plan.dir)?;
        validate_deferred_plan(&plan, &current_dir, &current_specs, &current_stories)?;
        if crate::infra::harness::runtime::plan::is_running() {
            bail!("the Plan lane is already running");
        }
        crate::infra::harness::flow::gate::check_blackboard(&plan.dir)?;
        if read_specs(&plan.dir)?.is_empty() {
            bail!("`specs.toml` has no objective yet");
        }
        crate::infra::harness::board::stories::validate_stories_cover_specs(&plan.dir)?;
        launch_plan_from_specs(&plan.config, &plan.dir, plan.answer)?;
        Ok(())
    })();
    if let Err(err) = started {
        say!(
            Warning,
            "Deferred Plan request cancelled: {err:#}. Review the specs and run `:plan` when ready."
        );
    }
}

/// Called by `build::start` after the old lane has released `RUNNING`.
pub(super) fn on_build_lane_exit() {
    start_deferred_plan();
    maybe_wake_build_on_exit(on_build_lane_exit);
}

/// Called by `plan::start` after the old Plan lane has released its increment.
pub(super) fn on_plan_lane_exit() {
    start_deferred_plan();
    maybe_wake_build_on_exit(on_build_lane_exit);
}

/// Starts the Plan lane (`_auditor` -> `_planner`) in the background on a locked
/// increment, leaving the Design lane on `_specifier` so the user can keep refining specs.
///
/// When `fresh` is true, locks `specs.toml` (snapshotting a new increment if changed) and
/// resets the target phase (`"audit"` or `"plan"`). When `fresh` is false, resumes an
/// existing unplanned increment from `start_phase` without wiping its pilot session.
pub(super) fn start_plan(config: &AppContext, start_phase: &str, fresh: bool) -> Result<bool> {
    let _handoff = handoff_lock();
    if crate::infra::harness::runtime::plan::is_running() {
        let inc = crate::infra::harness::runtime::plan::active_increment().unwrap_or_default();
        let on = match inc.is_empty() {
            true => String::new(),
            false => format!(" on {inc}"),
        };
        say!(
            Paused,
            "The plan lane is already running{on} — wait for it to finish, press `Alt+A` / \
             `:answer` for its questions, or `:stop plan` to stop it."
        );
        return Ok(false);
    }
    let dir = project_harness_dir()?;
    if read_specs(&dir)?.is_empty() {
        say!(
            Failed,
            "Cannot start plan lane — `specs.toml` has no objective yet."
        );
        return Ok(false);
    }
    if fresh {
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.toml",
            &[("status", "LOCKED")],
        )?;
        if let Some(increment) = crate::infra::harness::board::increments::current(&dir)?
            && increment.planned
        {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "specs.toml",
                &[("status", "DRAFT")],
            )?;
            say!(
                Paused,
                "The specs are those of {}, which is planned: change them first.",
                increment.id
            );
            return Ok(false);
        }
        crate::infra::harness::flow::phases::prepare_plan_phase(&dir, start_phase)?;
    }
    let increment_id = crate::infra::harness::board::increments::current(&dir)?.map(|v| v.id);
    if let Some(increment) = increment_id.as_deref() {
        crate::infra::harness::board::increments::ensure_increment_architecture(&dir, increment)?;
    }
    crate::infra::harness::runtime::routing::reset_design_prompt_state();
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenSpecs");
    let phase_owned = start_phase.to_string();
    let started = crate::infra::harness::runtime::plan::start(
        config,
        increment_id.clone(),
        move |plan, signal| async move {
            plan_lane(&plan, signal, phase_owned, fresh).await;
        },
        on_plan_lane_exit,
    )?;
    if started {
        let label = increment_id.as_deref().unwrap_or("current increment");
        say!(
            Next,
            "Increment {label} sent to the Plan lane ({start_phase}). You can keep working with \
             PenSpecs here — `Alt+2` to watch Plan, `Alt+A` / `:answer` for its questions, \
             `:stop plan` to stop."
        );
    }
    Ok(started)
}

/// Resumes an interrupted Plan lane (`Phase2Audit` or `Phase3Plan`) in the background,
/// such as after restarting PenPen.
pub fn resume_plan_if_needed(config: &AppContext) -> Result<bool> {
    if crate::infra::harness::runtime::plan::is_running() {
        return Ok(false);
    }
    let dir = project_harness_dir()?;
    let locked = crate::infra::harness::board::state::spec_state(&dir)?.status
        == Some(crate::infra::harness::board::state::Status::Locked);
    let unplanned =
        crate::infra::harness::board::increments::current(&dir)?.is_some_and(|v| !v.planned);
    if !locked || !unplanned {
        return Ok(false);
    }
    let gate_passed = crate::infra::harness::board::state::audit_state(&dir)?
        .gate
        .is_some_and(crate::infra::harness::board::state::Gate::is_passed);
    let target = if gate_passed { "plan" } else { "audit" };
    start_plan(config, target, false)
}

/// Runs Phase 2 (Audit) and/or Phase 3 (Plan) in the background `Lane::Plan` thread.
async fn plan_lane(config: &AppContext, abort_signal: AbortSignal, mut phase: String, fresh: bool) {
    use crate::infra::harness::board::state::{Status, simple_state};
    use crate::infra::harness::runtime::plan::step;

    let dir = match project_harness_dir() {
        Ok(dir) => dir,
        Err(err) => return step(&format!("failed: {err:#}")),
    };
    let increment_id = crate::infra::harness::board::increments::current(&dir)
        .ok()
        .flatten()
        .map(|v| v.id)
        .unwrap_or_default();
    about(&increment_id);
    if let Err(err) = log_new_increment(config) {
        step(&format!("warning: {err:#}"));
    }

    if phase == "audit" {
        if !run_plan_audit(config, &dir, &increment_id, &abort_signal, fresh).await
            || !await_plan_audit_gate(config, &dir, &increment_id, &abort_signal).await
        {
            about("");
            return;
        }
        phase = "plan".to_string();
    }

    if phase == "plan" {
        let already_approved = simple_state(&dir, "backlog.toml")
            .ok()
            .and_then(|s| s.status)
            == Some(Status::Approved);
        if !already_approved
            && !run_plan_planner(config, &dir, &increment_id, &abort_signal, fresh).await
        {
            about("");
            return;
        }
        if let Err(err) = begin_build(config) {
            step(&format!(
                "failed to start build: {err:#} — `:resume build` tries again"
            ));
        }
    }
    about("");
}

/// The plan is approved: ensures the build is running in the background (if not already
/// started by `release_deliverable`), and opens the locks for the next increment while
/// Design keeps its live `specs.toml` untouched.
fn begin_build(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    let increment = crate::infra::harness::board::increments::current(&dir)?
        .map(|v| v.id)
        .unwrap_or_default();
    // Only clear the planner's session — never wipe Build's attempts/tester or Design's specifier.
    crate::infra::harness::runtime::routing::purge_phase_ram(config, "plan")?;
    crate::infra::harness::flow::phases::open_next_increment(&dir)?;
    if crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Design {
        crate::infra::harness::runtime::routing::reset_design_prompt_state();
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "PenSpecs");
        say!(
            Done,
            "The plan of {increment} is approved, and the build starts on it. The specs are yours \
             again, for the next increment."
        );
    } else {
        crate::infra::harness::runtime::plan::step(&format!("{increment} planned — build ready"));
    }
    let has_work = next_deliverable(&dir)?.is_some()
        || (!has_pending_plan_deliverables(&dir)? && all_deliverables_finished(&dir)?);
    if !has_work {
        return Ok(());
    }
    let _handoff = handoff_lock();
    if crate::infra::harness::runtime::build::is_running() {
        *pending_build_wake_lock() = Some(config.clone());
        return Ok(());
    }
    start_build(config, None, on_build_lane_exit)
}

pub(super) fn launch_plan_from_specs(
    config: &AppContext,
    dir: &Path,
    answer: Answer,
) -> Result<()> {
    use crate::infra::harness::board::state::{Gate, Status, audit_state, spec_state};

    // Check if an unplanned increment is paused in the Plan lane with unchanged live specs:
    // `:next` / `:plan` advances or resumes it cleanly instead of discarding its progress.
    let live = crate::infra::harness::board::specs::load_specs(dir)?;
    let live_stories = crate::infra::harness::board::stories::load_stories(dir)?;
    let same_unplanned = if spec_state(dir)?.status == Some(Status::Locked)
        && let Some(inc) = crate::infra::harness::board::increments::current(dir)?
        && !inc.planned
    {
        let inc_dir = crate::infra::harness::board::increments::increment_folder(dir, &inc.id);
        let same_specs = crate::infra::harness::board::increments::specs_of(dir, &inc.id)
            .map(|s| s.objectives == live.objectives)
            .unwrap_or(false);
        let same_stories = crate::infra::harness::board::stories::load_stories(&inc_dir)
            .map(|s| s.stories == live_stories.stories)
            .unwrap_or(false);
        same_specs && same_stories
    } else {
        false
    };

    if same_unplanned {
        if answer == Answer::SkipAudit {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )?;
            say!(Done, "Audit skipped.");
            crate::infra::harness::flow::phases::prepare_plan_phase(dir, "plan")?;
            start_plan(config, "plan", false)?;
            return Ok(());
        }
        let audit = audit_state(dir)?;
        let gate_passed = audit.gate.is_some_and(Gate::is_passed);
        let has_verdict = audit.verdict.is_some_and(|v| v != Verdict::Pending);
        if !gate_passed && has_verdict {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("gate", "APPROVED")],
            )?;
            crate::infra::harness::flow::phases::prepare_plan_phase(dir, "plan")?;
            start_plan(config, "plan", false)?;
            return Ok(());
        }
        let target = if gate_passed || config.settings.harness.read().audit == AuditMode::Never {
            if !gate_passed {
                crate::infra::harness::board::transitions::update_state_typed(
                    &crate::infra::harness::runtime::actor::capture(),
                    dir,
                    "audit.md",
                    &[("gate", "SKIPPED")],
                )?;
                say!(Done, "Audit skipped (`code.audit: never`).");
                crate::infra::harness::flow::phases::prepare_plan_phase(dir, "plan")?;
            }
            "plan"
        } else {
            "audit"
        };
        start_plan(config, target, false)?;
        return Ok(());
    }

    let start_phase = fresh_start_phase(config, dir, answer)?;
    start_plan(config, start_phase, true)?;
    Ok(())
}
