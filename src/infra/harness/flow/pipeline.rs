//! The loop of CODE mode: a message can start the build, the build ends in the closing menu,
//! and the menu starts a pilot again. What never calls back into that loop is in `pipeline/`.
use crate::base::icons::{NEXT, OK};
use crate::base::{AbortSignal, dimmed_text};
use crate::domain::config::settings::AuditMode;
use crate::domain::ui_port::{Eye, choose, confirm, edit_text, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead;
use crate::infra::harness::agents::lead::Route;
use crate::infra::harness::board::backlog::{
    all_deliverables_finished, has_pending_plan_deliverables, next_deliverable,
};
use crate::infra::harness::board::run;
use crate::infra::harness::board::specs::{load_specs_yaml, read_specs};
use crate::infra::harness::board::state::{Phase, Verdict};
use crate::infra::harness::flow::close::{
    CloseAction, CloseOutcome, Feature, apply_close_action, current_review_verdict,
};
use crate::infra::harness::flow::gate::{Answer, ask_gate};
use crate::infra::harness::runtime::approval::{print_diff, print_files, printable};
use crate::infra::harness::runtime::pilot_session::load_pilot_session;
use crate::infra::harness::runtime::routing::{is_aborted, route_free_message};
use crate::infra::harness::workspace::git::{is_git_dirty, workbench_branch};
use crate::infra::harness::workspace::project::project_harness_dir;

use anyhow::{Result, bail};
use tokio::task::spawn_blocking;

use std::path::Path;

mod closing_choices;
mod deliverable;
mod escalation;
mod final_review;
mod journal;
mod prompts;
mod queue;
mod review;
mod task;
mod turn;

use closing_choices::Closing;
use closing_choices::closing_choices;
use closing_choices::closing_choices_merged;
use closing_choices::collect_review_text;
use closing_choices::count_commits;
pub use deliverable::run_deliverables;
use final_review::correct_final_review;
use final_review::final_review;
use final_review::finish_deliverables;
use journal::about;
use journal::log_new_increment;
use journal::note;
use journal::preview_text;
use prompts::PlanTiming;
use prompts::ask_plan_gate;
use prompts::ask_plan_timing;
use prompts::plan_kickoff_message;
use queue::DeferredPlan;
use queue::Readiness;
use queue::WaitFor;
use queue::clear_deferred_plan;
use queue::clear_pending_build_wake;
use queue::deferred_plan_lock;
use queue::deferred_readiness;
use queue::handoff_lock;
use queue::pending_build_wake_lock;
use queue::reset_deferred_work;
use queue::set_exec_finished;
use queue::validate_deferred_plan;
use review::review_subject;
use review::run_reviewer_turn;
use turn::run_pilot_turn;

fn defer_plan(
    config: &AppContext,
    abort_signal: AbortSignal,
    answer: Answer,
    wait: WaitFor,
    plan_generation: u64,
    exec_generation: u64,
) -> Result<()> {
    let _handoff = handoff_lock();
    let dir = project_harness_dir()?;
    let specs = load_specs_yaml(&dir)?;
    let already_idle = match wait {
        WaitFor::Plan => !crate::infra::harness::runtime::plan::is_running(),
        WaitFor::Exec => !crate::infra::harness::runtime::build::is_running(),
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
        wait,
        plan_generation,
        exec_generation,
    });
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    match wait {
        WaitFor::Plan => say!(Next, "The current specs are queued for the next Plan slot."),
        WaitFor::Exec => say!(
            Next,
            "Exec is still working. The current specs will be sent to the Plan lane when Exec finishes."
        ),
        WaitFor::Both => say!(
            Next,
            "The current specs will be sent to the Plan lane when Plan and Exec finish."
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
        let current_dir = project_harness_dir()?;
        let current_specs = load_specs_yaml(&plan.dir)?;
        validate_deferred_plan(&plan, &current_dir, &current_specs)?;
        if crate::infra::harness::runtime::plan::is_running() {
            bail!("the Plan lane is already running");
        }
        crate::infra::harness::flow::gate::check_blackboard(&plan.dir)?;
        if read_specs(&plan.dir)?.is_empty() {
            bail!("`specs.yaml` has no objective yet");
        }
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

/// Wakes or schedules Build when Plan releases a deliverable (`release_deliverable`).
pub fn wake_build_on_release(config: &AppContext) {
    let _handoff = handoff_lock();
    let Ok(dir) = project_harness_dir() else {
        return;
    };
    let has_ready = next_deliverable(&dir).ok().flatten().is_some();
    if !has_ready {
        return;
    }
    if crate::infra::harness::runtime::build::is_running() {
        *pending_build_wake_lock() = Some(config.clone());
        return;
    }
    clear_pending_build_wake();
    if let Err(err) = start_build(config, None) {
        crate::infra::harness::runtime::plan::step(&format!("could not wake build: {err:#}"));
    }
}

fn maybe_wake_build_on_exit() {
    let _handoff = handoff_lock();
    let Some(config) = pending_build_wake_lock().take() else {
        return;
    };
    if crate::infra::harness::runtime::build::is_running() {
        *pending_build_wake_lock() = Some(config);
        return;
    }
    let Ok(dir) = project_harness_dir() else {
        return;
    };
    let ready = next_deliverable(&dir).ok().flatten().is_some()
        || (!crate::infra::harness::runtime::plan::is_running()
            && !has_pending_plan_deliverables(&dir).unwrap_or(true)
            && all_deliverables_finished(&dir).unwrap_or(false));
    if ready && let Err(err) = start_build(&config, None) {
        say!(Warning, "Could not resume the build: {err:#}");
    }
}

/// Called by `build::start` after the old lane has released `RUNNING`.
pub(crate) fn on_build_lane_exit() {
    start_deferred_plan();
    maybe_wake_build_on_exit();
}

/// Called by `plan::start` after the old Plan lane has released its increment.
pub(crate) fn on_plan_lane_exit() {
    start_deferred_plan();
    maybe_wake_build_on_exit();
}

pub async fn start_pilot_session(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    kickoff: &str,
) -> Result<()> {
    // A pilot whose files have not changed since its last run has nothing to do.
    if let Ok(dir) = project_harness_dir() {
        let phase_name = match pilot {
            "_specifier" => "specs",
            "_auditor" => "audit",
            "_planner" => "plan",
            "_lead" => "exec",
            "_reviewer" => "review",
            _ => "",
        };
        if !phase_name.is_empty() {
            let current =
                crate::infra::harness::board::state::current_pilot_checksums(&dir, phase_name);
            let state = crate::infra::harness::board::state::load_state(&dir)?;
            if let Some(last) = state.last_pilot_checksums.as_ref() {
                let same = current.iter().all(|(k, v)| last.get(k) == Some(v))
                    && last.keys().all(|k| current.contains_key(k));
                if same && !current.is_empty() {
                    say!(
                        Next,
                        "phase resumed, files unchanged — staying on pilot {pilot}."
                    );
                    return Ok(());
                }
            }
            let mut state = state;
            state.last_pilot_checksums = Some(current);
            let _ = crate::infra::harness::board::state::save_state(&dir, &state);
        }
    }
    run_pilot_message(config, abort_signal, pilot, kickoff, true).await
}

pub async fn route_and_run_free_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    message: &str,
) -> Result<()> {
    let (pilot, message) = route_free_message(config, message)?;
    show!(
        "{}",
        dimmed_text(&format!("{NEXT} message routed to {pilot}"))
    );
    run_pilot_message(config, abort_signal, &pilot, &message, false).await
}

#[async_recursion::async_recursion]
async fn run_pilot_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    message: &str,
    is_kickoff: bool,
) -> Result<()> {
    // What the build left to the design: a feature closed, or sent back to the specs.
    let mut pilot = pilot.to_string();
    if sync_new_feature(config)? {
        pilot = "_specifier".to_string();
    }
    let pilot = pilot.as_str();
    // Only the build has a deliverable or a task to be about.
    if !matches!(pilot, "_lead" | "_reviewer") {
        about("");
    }
    log_new_increment(config)?;
    if !is_kickoff {
        note(
            config,
            "user_message",
            &format!("to {pilot}: {}", preview_text(message)),
        );
    }
    // The build asks through `:answer`, while the user talks to the design.
    if crate::infra::harness::runtime::build::is_running() && matches!(pilot, "_lead" | "_reviewer")
    {
        say!(
            Next,
            "The build runs in the background: `:answer` answers its questions, and `:stop` \
             stops it."
        );
        return Ok(());
    }
    // During the review of a deliverable, the reviewer has the user's answer.
    if pilot == "_lead" {
        let dir = project_harness_dir()?;
        if let Some(id) = run::reviewing_deliverable(&dir)? {
            let subject = review_subject(&dir, &id)?;
            let reviewed = run_reviewer_turn(config, &dir, &subject, message, &abort_signal);
            let reviewed = reviewed.await;
            crate::infra::harness::workspace::setup::record_repo_state();
            return match reviewed {
                Ok(true) => start_build(config, None),
                Ok(false) => Ok(()),
                Err(_) if is_aborted(&abort_signal) => {
                    say!(Paused, "_reviewer interrupted — type a message to go on.");
                    Ok(())
                }
                Err(err) => Err(err),
            };
        }
    }
    let subject = match pilot {
        "_lead" => lead::current_subject(&project_harness_dir()?)?,
        _ => None,
    };
    let signal = abort_signal.clone();
    let reply = run_pilot_turn(config, signal, pilot, subject.as_ref(), message, is_kickoff).await;
    crate::infra::harness::workspace::setup::record_repo_state();
    let reply = reply?;
    if reply.is_none() {
        say!(Paused, "{pilot} interrupted — type a message to go on.");
        return Ok(());
    }
    // Also after the user stopped the task: it is the one way to start it again.
    if let Some(route) = lead::take_route() {
        return start_build(config, Some(route));
    }
    // The final review asked for corrections: they are built at once.
    if pilot == "_reviewer"
        && let Some(id) = correct_final_review(config, &project_harness_dir()?).await?
    {
        say!(Next, "{id} corrects what the final review found");
        return start_build(config, None);
    }
    maybe_prompt_next_phase(config, abort_signal).await
}

/// Starts the build in the background, where it builds and reviews the deliverables one
/// after the other while the user talks to the design. `route` is what the lead chose for
/// the task, or the acceptance, in progress: it goes there first.
pub fn start_build(config: &AppContext, route: Option<Route>) -> Result<()> {
    let _handoff = handoff_lock();
    let started = crate::infra::harness::runtime::build::start(
        config,
        move |build, signal| async move {
            build_lane(&build, signal, route).await;
        },
        on_build_lane_exit,
    )?;
    match started {
        true => {
            clear_pending_build_wake();
            set_exec_finished(false);
            say!(
                Next,
                "The build runs in the background: its steps show here, `:answer` answers its \
                 questions, and `:stop` stops it."
            );
            Ok(())
        }
        false => {
            say!(Dim, "The build runs already.");
            Ok(())
        }
    }
}

enum FinishOutcome {
    MoreWork,
    Waiting,
    Done,
}

/// The build, until each deliverable is reviewed, the user stops it, or it fails. When the
/// user stops a task, they say how the lead goes on, and it goes on from there.
async fn build_lane(config: &AppContext, abort_signal: AbortSignal, mut route: Option<Route>) {
    use crate::infra::harness::runtime::build::{step, take_stopped_on};
    loop {
        let result = run_deliverables(config, abort_signal.clone(), route.take()).await;
        crate::infra::harness::workspace::setup::record_repo_state();
        match result {
            Ok(true) => {
                // Recheck atomically under `handoff_lock` so a concurrent Plan start cannot
                // slip past `run_deliverables` into `finish_feature`.
                let wait_for_plan = {
                    let _handoff = handoff_lock();
                    if let Ok(dir) = project_harness_dir() {
                        if next_deliverable(&dir).ok().flatten().is_some() {
                            None
                        } else if crate::infra::harness::runtime::plan::is_running()
                            || has_pending_plan_deliverables(&dir).unwrap_or(false)
                        {
                            *pending_build_wake_lock() = Some(config.clone());
                            Some(true)
                        } else {
                            Some(false)
                        }
                    } else {
                        Some(false)
                    }
                };
                match wait_for_plan {
                    None => continue,
                    Some(true) => return,
                    Some(false) => {}
                }
                // All deliverables are closed and Plan has no pending drafting/stale work.
                match finish_feature(config, &abort_signal).await {
                    Ok(FinishOutcome::MoreWork) => {
                        set_exec_finished(false);
                        continue;
                    }
                    Ok(FinishOutcome::Waiting) => {
                        set_exec_finished(false);
                        return;
                    }
                    Ok(FinishOutcome::Done) => {
                        set_exec_finished(true);
                        return;
                    }
                    Err(_) if is_aborted(&abort_signal) => {
                        clear_pending_build_wake();
                        set_exec_finished(false);
                        return step("stopped — `:resume` goes on");
                    }
                    Err(err) => {
                        clear_pending_build_wake();
                        set_exec_finished(false);
                        return step(&format!("failed: {err:#} — `:resume` tries again"));
                    }
                }
            }
            Err(_) if is_aborted(&abort_signal) => {
                clear_pending_build_wake();
                set_exec_finished(false);
                return step("stopped — `:resume` goes on");
            }
            Err(err) => {
                clear_pending_build_wake();
                set_exec_finished(false);
                return step(&format!("failed: {err:#} — `:resume` tries again"));
            }
            Ok(false) => {
                let Some(id) = take_stopped_on() else {
                    let _handoff = handoff_lock();
                    let dir = project_harness_dir().ok();
                    let ready_now = dir
                        .as_deref()
                        .and_then(|d| next_deliverable(d).ok().flatten())
                        .is_some();
                    if ready_now {
                        continue;
                    }
                    let waiting_for_plan = crate::infra::harness::runtime::plan::is_running()
                        || dir
                            .as_deref()
                            .and_then(|d| has_pending_plan_deliverables(d).ok())
                            .unwrap_or(false);
                    if waiting_for_plan {
                        *pending_build_wake_lock() = Some(config.clone());
                        return;
                    }
                    return step("waits — `:resume` goes on");
                };
                match ask_lead_how(config, &abort_signal, &id).await {
                    Ok(Some(chosen)) => route = Some(chosen),
                    // The lead chose no one: it goes on as it was.
                    Ok(None) => {}
                    Err(_) => {
                        clear_pending_build_wake();
                        return step(&format!("stopped on {id} — `:resume` goes on"));
                    }
                }
            }
        }
    }
}

/// Starts the Plan lane (`_auditor` -> `_planner`) in the background on a locked
/// increment, leaving the Design lane on `_specifier` so the user can keep refining specs.
///
/// When `fresh` is true, locks `specs.yaml` (snapshotting a new increment if changed) and
/// resets the target phase (`"audit"` or `"plan"`). When `fresh` is false, resumes an
/// existing unplanned increment from `start_phase` without wiping its pilot session.
pub fn start_plan(config: &AppContext, start_phase: &str, fresh: bool) -> Result<bool> {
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
            "Cannot start plan lane — `specs.yaml` has no objective yet."
        );
        return Ok(false);
    }
    if fresh {
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            &[("status", "LOCKED")],
        )?;
        if let Some(increment) = crate::infra::harness::board::increments::current(&dir)?
            && increment.planned
        {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "specs.yaml",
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
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_specifier");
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
             _specifier here — `Alt+2` to watch Plan, `Alt+A` / `:answer` for its questions, \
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

async fn await_plan_audit_gate(
    config: &AppContext,
    dir: &Path,
    increment_id: &str,
    abort_signal: &AbortSignal,
) -> bool {
    use crate::infra::harness::board::state::{Gate, audit_state};
    use crate::infra::harness::runtime::plan::step;

    let gate_passed = audit_state(dir)
        .ok()
        .and_then(|a| a.gate)
        .is_some_and(Gate::is_passed);
    if gate_passed {
        return true;
    }
    let verdict = audit_state(dir)
        .ok()
        .and_then(|a| a.verdict)
        .unwrap_or(Verdict::Pending);
    let question = match verdict {
        Verdict::Go => {
            format!("Audit verdict ({increment_id}): GO. Approve it and move to Phase 3 (Plan)?")
        }
        _ => {
            format!("Audit verdict ({increment_id}): BLOCKED. Move to Phase 3 (Plan) anyway?")
        }
    };
    let Some(_turn) = crate::infra::harness::runtime::turns::turn_async(&question).await else {
        step("stopped — `:resume plan` goes on");
        return false;
    };
    match ask_gate(&config.settings, dir, Phase::Phase2Audit, &question).await {
        Ok(Answer::GoOn | Answer::SkipAudit) => {
            if let Err(err) = crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("gate", "APPROVED")],
            ) {
                step(&format!("failed: {err:#}"));
                return false;
            }
            let _ = crate::infra::harness::runtime::routing::purge_phase_ram(config, "audit");
            if let Err(err) = crate::infra::harness::flow::phases::prepare_plan_phase(dir, "plan") {
                step(&format!("failed: {err:#}"));
                return false;
            }
            true
        }
        Ok(Answer::NotYet) => {
            if is_aborted(abort_signal) {
                step("stopped — `:resume plan` goes on");
            } else {
                step("audit paused — `:resume plan` or `:plan skip-audit` to go on");
            }
            false
        }
        Err(err) => {
            step(&format!(
                "audit gate failed: {err:#} — `:resume plan` tries again"
            ));
            false
        }
    }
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
        let already_approved = simple_state(&dir, "backlog.yaml")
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

async fn run_plan_audit(
    config: &AppContext,
    dir: &Path,
    increment_id: &str,
    abort_signal: &AbortSignal,
    fresh: bool,
) -> bool {
    use crate::infra::harness::board::state::audit_state;
    use crate::infra::harness::runtime::plan::step;

    if audit_state(dir)
        .ok()
        .and_then(|a| a.verdict)
        .is_some_and(|v| v != Verdict::Pending)
    {
        return true;
    }
    step(&format!("{increment_id}: auditing specs (_auditor)"));
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_auditor");
    let has_session = !fresh && load_pilot_session(dir, "audit").is_some();
    let mut message = match has_session {
        true => "Continue the audit from where you were.".to_string(),
        false => crate::infra::harness::flow::phases::phase_kickoff("audit").to_string(),
    };
    loop {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_auditor");
        let reply = run_pilot_turn(
            config,
            abort_signal.clone(),
            "_auditor",
            None,
            &message,
            false,
        )
        .await;
        crate::infra::harness::workspace::setup::record_repo_state();
        let reply = match reply {
            Ok(Some(text)) => text,
            Ok(None) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(_) if is_aborted(abort_signal) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(err) => {
                step(&format!(
                    "audit failed: {err:#} — `:resume plan` tries again"
                ));
                return false;
            }
        };
        if audit_state(dir)
            .ok()
            .and_then(|a| a.verdict)
            .is_some_and(|v| v != Verdict::Pending)
        {
            return true;
        }
        let Some(_turn) = crate::infra::harness::runtime::turns::turn_async("_auditor asks").await
        else {
            step("stopped — `:resume plan` goes on");
            return false;
        };
        let question = format!(
            "_auditor asks ({increment_id}):\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, ""))
            .await
            .ok()
            .flatten();
        if is_aborted(abort_signal) {
            step("stopped — `:resume plan` goes on");
            return false;
        }
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            step("audit waits — `:resume plan` goes on");
            return false;
        };
        message = answer;
    }
}

async fn run_plan_planner(
    config: &AppContext,
    dir: &Path,
    increment_id: &str,
    abort_signal: &AbortSignal,
    fresh: bool,
) -> bool {
    use crate::infra::harness::board::state::{Status, simple_state};
    use crate::infra::harness::runtime::plan::step;

    step(&format!("{increment_id}: planning deliverables (_planner)"));
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_planner");
    let has_session = !fresh && load_pilot_session(dir, "plan").is_some();
    let mut message = plan_kickoff_message(dir, has_session);
    loop {
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_planner");
        let reply = run_pilot_turn(
            config,
            abort_signal.clone(),
            "_planner",
            None,
            &message,
            false,
        )
        .await;
        crate::infra::harness::workspace::setup::record_repo_state();
        let reply = match reply {
            Ok(Some(text)) => text,
            Ok(None) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(_) if is_aborted(abort_signal) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(err) => {
                step(&format!(
                    "plan failed: {err:#} — `:resume plan` tries again"
                ));
                return false;
            }
        };
        if simple_state(dir, "backlog.yaml")
            .ok()
            .and_then(|s| s.status)
            == Some(Status::Approved)
        {
            return true;
        }
        let Some(_turn) = crate::infra::harness::runtime::turns::turn_async("_planner asks").await
        else {
            step("stopped — `:resume plan` goes on");
            return false;
        };
        let question = format!(
            "_planner asks ({increment_id}):\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, ""))
            .await
            .ok()
            .flatten();
        if is_aborted(abort_signal) {
            step("stopped — `:resume plan` goes on");
            return false;
        }
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            step("plan waits — `:resume plan` goes on");
            return false;
        };
        message = answer;
    }
}

/// The plan is approved: ensures the build is running in the background (if not already
/// started by `release_deliverable`), and opens the locks for the next increment while
/// Design keeps its live `specs.yaml` untouched.
pub fn begin_build(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    let increment = crate::infra::harness::board::increments::current(&dir)?
        .map(|v| v.id)
        .unwrap_or_default();
    // Only clear the planner's session — never wipe Build's attempts/tester or Design's specifier.
    crate::infra::harness::runtime::routing::purge_phase_ram(config, "plan")?;
    crate::infra::harness::flow::phases::open_next_increment(&dir)?;
    if crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Design {
        crate::infra::harness::runtime::routing::reset_design_prompt_state();
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_specifier");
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
    start_build(config, None)
}

/// What an approved plan left to build goes on in the background, such as after a restart.
pub fn resume_build_if_needed(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    if crate::infra::harness::runtime::build::is_running() || next_deliverable(&dir)?.is_none() {
        return Ok(());
    }
    start_build(config, None)
}

/// Each deliverable is reviewed: the final review of the branch, then the closing menu, as
/// questions of the build.
async fn finish_feature(config: &AppContext, abort_signal: &AbortSignal) -> Result<FinishOutcome> {
    let dir = project_harness_dir()?;
    if config.settings.harness.read().merges_each() {
        finish_deliverables(config)?;
    } else if config.settings.harness.read().effective_review_global()
        && current_review_verdict(&dir)? == Verdict::Pending
    {
        if !final_review(config, &dir, abort_signal).await? {
            crate::infra::harness::runtime::build::step(
                "the final review waits — `:resume` goes on",
            );
            clear_pending_build_wake();
            return Ok(FinishOutcome::Waiting);
        }
        if let Some(id) = correct_final_review(config, &dir).await? {
            say!(Next, "{id} corrects what the final review found");
            return Ok(FinishOutcome::MoreWork);
        }
    }
    let concurrent_work = {
        let _handoff = handoff_lock();
        if next_deliverable(&dir)?.is_some() {
            if dir.join("review.md").exists() {
                let _ = crate::infra::harness::board::transitions::update_state_typed(
                    &crate::infra::harness::runtime::actor::capture(),
                    &dir,
                    "review.md",
                    &[("verdict", "PENDING")],
                );
            }
            Some(FinishOutcome::MoreWork)
        } else if crate::infra::harness::runtime::plan::is_running()
            || has_pending_plan_deliverables(&dir)?
        {
            *pending_build_wake_lock() = Some(config.clone());
            crate::infra::harness::runtime::build::step(
                "waiting for Plan to finish or release the next deliverable",
            );
            Some(FinishOutcome::Waiting)
        } else {
            None
        }
    };
    if let Some(outcome) = concurrent_work {
        return Ok(outcome);
    }
    close_pipeline_menu(config, abort_signal.clone()).await?;
    Ok(FinishOutcome::Done)
}

/// The user stopped the work on `id`: what they say goes to the lead, who chooses who goes
/// on. An error when they say nothing: the build stays stopped.
async fn ask_lead_how(
    config: &AppContext,
    abort_signal: &AbortSignal,
    id: &str,
) -> Result<Option<Route>> {
    let question = format!("How should _lead go on with {id}? (empty: stay stopped)");
    let answer = spawn_blocking(move || edit_text(&question, "")).await?;
    let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
        bail!("stopped");
    };
    let dir = project_harness_dir()?;
    lead::tell(
        &dir,
        id,
        &format!("The user says how to go on:\n\n{answer}"),
    );
    let subject = lead::current_subject(&dir)?;
    let message =
        format!("{answer}\n\nChoose who goes on with `route_task`, from what the user says.");
    let signal = abort_signal.clone();
    run_pilot_turn(config, signal, "_lead", subject.as_ref(), &message, false).await?;
    Ok(lead::take_route())
}

fn prompt_closing_choice(
    feature: &Feature,
    merges_each: bool,
    global_review_ran: bool,
    global_verdict: Verdict,
    has_review: bool,
) -> Result<(Vec<(Closing, String)>, String)> {
    let parent = feature.parent.as_str();
    let heading = match (merges_each, global_review_ran, has_review) {
        (true, _, true) => "Each deliverable is reviewed and merged".to_string(),
        (true, _, false) => "Each deliverable is built and merged".to_string(),
        (false, true, _) => format!("Review finished: {}", global_verdict.as_str()),
        (false, false, true) => "Deliverables built and reviewed".to_string(),
        (false, false, false) => "The work is finished — no review configured".to_string(),
    };
    crate::domain::ui_port::heading(&heading);
    show!(
        "{} {NEXT} {parent}: {}",
        workbench_branch(parent),
        count_commits(feature.commits.len())
    );
    for commit in &feature.commits {
        show!("  {}", printable(commit));
    }
    show!();
    print_files(&feature.before, &feature.after)?;
    let dirty = is_git_dirty()?;
    if dirty {
        say!(Warning, "Some changes are not committed.");
    }
    let merge_and_continue =
        crate::infra::harness::runtime::plan::is_running() && !feature.commits.is_empty();
    let choices = match merges_each {
        true => closing_choices_merged(
            has_review,
            parent,
            !feature.commits.is_empty(),
            merge_and_continue,
        ),
        false => closing_choices(
            has_review,
            global_review_ran.then_some(global_verdict),
            parent,
            merge_and_continue,
        ),
    };
    let dirty_note = if dirty { " · uncommitted changes" } else { "" };
    let title = if merges_each && feature.commits.is_empty() {
        format!("{heading}{dirty_note} · Esc: decide later")
    } else {
        format!(
            "{heading} ({} {NEXT} {parent}, {}{dirty_note}) · Esc: decide later",
            workbench_branch(parent),
            count_commits(feature.commits.len()),
        )
    };
    Ok((choices, title))
}

async fn merge_and_keep_open(
    config: &AppContext,
    dir: &Path,
    parent: &str,
    history: crate::domain::config::settings::History,
    global_review_ran: bool,
    global_verdict: Verdict,
) -> bool {
    let question = format!(
        "The review asks for changes. Merge the finished work into `{parent}` anyway and keep working?"
    );
    if global_review_ran && global_verdict != Verdict::Approved && !is_sure(question).await {
        return false;
    }
    crate::infra::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    let final_review = global_review_ran.then_some(global_verdict == Verdict::Approved);
    let integrated = {
        let _worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
        crate::infra::harness::flow::close::integrate(dir, history, true, true, final_review)
    };
    match integrated {
        Ok(merged) => {
            crate::infra::harness::workspace::setup::record_repo_state();
            let merged = if merged.is_empty() {
                "finished work".to_string()
            } else {
                merged.join(", ")
            };
            note(
                config,
                "merged",
                &format!("{merged} into {parent}; session kept open"),
            );
            crate::domain::ui_port::mascot_say(
                Eye::Happy,
                OK,
                &format!("{merged} merged into `{parent}`. The session stays open."),
            );
            say!(
                Next,
                "Plan and Design were left running. Use `:finish` to close the feature later."
            );
            true
        }
        Err(err) => {
            note(config, "merge_failed", &format!("{err:#}"));
            say!(Warning, "{err:#}");
            false
        }
    }
}

async fn show_review_doc(review_doc: Option<(String, String)>) {
    let Some((doc_title, text)) = review_doc else {
        return;
    };
    let lines: Vec<String> = text.trim_end().lines().map(|v| v.to_string()).collect();
    let for_ui = lines.clone();
    let handled = spawn_blocking(move || crate::domain::ui_port::show_window(&doc_title, &for_ui))
        .await
        .unwrap_or(false);
    if !handled {
        for line in &lines {
            show!("{line}");
        }
    }
}

async fn show_feature_diff(feature: &Feature) -> Result<()> {
    let diff = feature.before.diff(&feature.after)?;
    let diff_for_ui = diff.clone();
    let handled =
        spawn_blocking(move || crate::domain::ui_port::show_diff("Feature diff", &diff_for_ui))
            .await
            .unwrap_or(false);
    if !handled {
        print_diff(&diff, usize::MAX);
    }
    Ok(())
}

fn summarize_and_announce_close(
    config: &AppContext,
    archive: &Path,
    action: CloseAction,
    merges_each: bool,
    parent: &str,
) {
    if crate::infra::harness::logs::activity::activity_log_enabled(&config.settings.harness)
        && crate::infra::harness::logs::activity::take_logged_this_run()
    {
        crate::infra::harness::logs::activity::set_last_log_dir(archive.to_path_buf());
        if let Err(err) = crate::infra::harness::logs::activity::write_summary(archive) {
            say!(Warning, "Could not summarize logs: {err:#}");
        }
    } else {
        let _ = crate::infra::harness::logs::activity::take_last_log_dir();
    }
    match action {
        CloseAction::Merge if merges_each => {
            crate::domain::ui_port::mascot_say(Eye::Happy, OK, "The feature is closed.")
        }
        CloseAction::Merge => {
            crate::domain::ui_port::mascot_say(Eye::Happy, OK, &format!("Merged into `{parent}`."))
        }
        _ => say!(Done, "Discarded. `{parent}` is as it was."),
    }
    say!(Done, "Its documents are in `{}`.", archive.display());
}

async fn run_close_action_locked(
    dir: &Path,
    action: CloseAction,
    history: crate::domain::config::settings::History,
    final_review: Option<bool>,
    stamp_config: Option<&AppContext>,
) -> Result<CloseOutcome> {
    let worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
    let handoff = handoff_lock();
    crate::infra::harness::runtime::plan::stop();
    if let Some(config) = stamp_config {
        crate::infra::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    }
    let outcome = apply_close_action(dir, action, history, final_review);
    if outcome.is_ok() {
        reset_deferred_work();
    }
    drop(handoff);
    drop(worktree);
    outcome
}

fn ensure_close_menu_ready(config: &AppContext, dir: &Path) -> Result<(Verdict, bool)> {
    let global_verdict = current_review_verdict(dir).unwrap_or(Verdict::Pending);
    let global_review_ran = global_verdict != Verdict::Pending;
    let ready_without_global = !config.settings.harness.read().effective_review_global()
        && all_deliverables_finished(dir)?;
    if !global_review_ran && !ready_without_global {
        bail!("The review has no verdict yet");
    }
    Ok((global_verdict, global_review_ran))
}

async fn confirm_merge_or_quit(
    closing: Closing,
    feature: &Feature,
    parent: &str,
    global_review_ran: bool,
    global_verdict: Verdict,
) -> Option<CloseAction> {
    match closing {
        Closing::Merge => {
            let question = format!("The review asks for changes. Merge into `{parent}` anyway?");
            if global_review_ran && global_verdict != Verdict::Approved && !is_sure(question).await
            {
                return None;
            }
            Some(CloseAction::Merge)
        }
        Closing::Quit => {
            let count = count_commits(feature.commits.len());
            let workbench = workbench_branch(parent);
            let question = format!("Delete `{workbench}` and quit PenPen? You lose {count}.");
            is_sure(question).await.then_some(CloseAction::Abandon)
        }
        _ => None,
    }
}

/// The end-of-work menu, once the build (and any configured review) is done: read the review
/// when there was one, merge into the user's branch, inspect the diff, continue working
/// without merging, or discard everything and quit.
pub async fn close_pipeline_menu(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    let dir = project_harness_dir()?;
    let (global_verdict, global_review_ran) = ensure_close_menu_ready(config, &dir)?;
    let history = config.settings.harness.read().history;
    let Some(_turn) =
        crate::infra::harness::runtime::turns::turn_async("What to do with the feature").await
    else {
        bail!("interrupted (CTRL+C)");
    };
    let _global_prompts = crate::infra::harness::runtime::lanes::global_prompts_guard();
    loop {
        // Again each time, as the user may have committed something meanwhile.
        let feature = Feature::read(&dir)?;
        let parent = feature.parent.as_str();
        let merges_each = config.settings.harness.read().merges_each();
        let review_doc = collect_review_text(&dir, global_review_ran);
        let (choices, title) = prompt_closing_choice(
            &feature,
            merges_each,
            global_review_ran,
            global_verdict,
            review_doc.is_some(),
        )?;
        let labels: Vec<String> = choices.iter().map(|(_, label)| label.clone()).collect();
        let picked = spawn_blocking(move || choose(&title, &labels)).await?;
        let closing = picked.map_or(Closing::Later, |v| choices[v].0);
        if !matches!(closing, Closing::ShowDiff | Closing::ReadReview) {
            note(config, "user_decision", &format!("closing: {closing:?}"));
        }
        let quit = closing == Closing::Quit;
        let action = match closing {
            Closing::ReadReview => {
                show_review_doc(review_doc).await;
                continue;
            }
            Closing::ShowDiff => {
                show_feature_diff(&feature).await?;
                continue;
            }
            Closing::Later => {
                say!(Paused, "Nothing was changed — `:finish` to decide.");
                return Ok(());
            }
            Closing::MergeAndContinue => {
                if merge_and_keep_open(
                    config,
                    &dir,
                    parent,
                    history,
                    global_review_ran,
                    global_verdict,
                )
                .await
                {
                    return Ok(());
                }
                continue;
            }
            Closing::Continue => {
                run_close_action_locked(&dir, CloseAction::BackToSpecs, history, None, None)
                    .await?;
                say!(
                    Done,
                    "Nothing was merged — back to the specs, no questions asked."
                );
                crate::domain::ui_port::select_design();
                return back_to_specs(config, &dir);
            }
            Closing::Merge | Closing::Quit => {
                let Some(action) = confirm_merge_or_quit(
                    closing,
                    &feature,
                    parent,
                    global_review_ran,
                    global_verdict,
                )
                .await
                else {
                    continue;
                };
                action
            }
        };
        // Only record a global review verdict on commits when a global review actually ran.
        let final_review = global_review_ran.then_some(global_verdict == Verdict::Approved);
        match run_close_action_locked(&dir, action, history, final_review, Some(config)).await {
            Ok(CloseOutcome::NewFeature { archive }) => {
                summarize_and_announce_close(config, &archive, action, merges_each, parent);
                if quit {
                    say!(Done, "Quitting PenPen.");
                    crate::domain::ui_port::request_quit();
                    return Ok(());
                }
                return start_new_feature(config, abort_signal).await;
            }
            Ok(CloseOutcome::BackToPhase1) => return Ok(()),
            Err(err) => say!(Warning, "{err:#}"),
        }
    }
}

async fn is_sure(question: String) -> bool {
    let answer = spawn_blocking(move || confirm(&question, false)).await;
    matches!(answer, Ok(Some(true)))
}

/// Forgets everything but the blackboard, from which the work then resumes. Called on
/// feature reset or full phase reset.
fn purge_ram(config: &AppContext) -> Result<()> {
    config.conversation.write().exit_session()?;
    if let Ok(dir) = project_harness_dir()
        && let Ok(phase) = crate::infra::harness::board::state::current_phase(&dir)
        && let Some(name) = crate::infra::harness::board::state::phase_session_name(phase)
    {
        let _ = crate::infra::harness::runtime::pilot_session::delete_pilot_session(&dir, name);
        let _ = crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
            &dir, name,
        );
    }
    crate::infra::harness::runtime::dev_state::dev_state_mut(&mut config.conversation.write())
        .pilot_session = None;
    crate::infra::harness::runtime::dev_state::dev_state_mut(&mut config.conversation.write())
        .subagent_sessions
        .clear();
    crate::infra::harness::board::attempts::forget_all();
    crate::infra::harness::agents::tester_turn::forget_waiting();
    crate::infra::harness::runtime::routing::set_specs_finished(false);
    Ok(())
}

/// Applies a pending feature close signaled by the build lane so the design lane and REPL
/// status bar reset immediately (pilot, sessions, usage) instead of waiting for the next message.
pub fn sync_new_feature(config: &AppContext) -> Result<bool> {
    if !crate::infra::harness::runtime::build::take_new_feature() {
        return Ok(false);
    }
    reset_deferred_work();
    purge_ram(config)?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    crate::infra::harness::runtime::pilot::start_afresh(config);
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, "_specifier");
    Ok(true)
}

/// With an empty blackboard: nothing is left of the previous one.
async fn start_new_feature(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    crate::domain::ui_port::select_design();
    if crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Build {
        crate::infra::harness::runtime::build::request_new_feature();
        say!(
            Next,
            "The feature is closed: a new one starts with your next message."
        );
        return Ok(());
    }
    purge_ram(config)?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    crate::infra::harness::runtime::pilot::start_afresh(config);
    let start = crate::infra::harness::flow::phases::start_phase_pilot("specs")?;
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, start.pilot);
    say!(Next, "A new feature — `:chat` to leave CODE mode.");
    start_pilot_session(config, abort_signal, start.pilot, start.kickoff).await
}

/// The locks already say Phase 1: hands over to `_specifier`, without asking anything —
/// the user's next message goes straight to `_specifier`.
fn back_to_specs(config: &AppContext, dir: &Path) -> Result<()> {
    // The next review must not resume this one.
    let _ = crate::infra::harness::runtime::pilot_session::delete_pilot_session(dir, "review");
    let _ = crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
        dir, "review",
    );
    crate::infra::harness::flow::phases::apply_phase_command("specs")?;
    purge_ram(config)?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    let start = crate::infra::harness::flow::phases::start_phase_pilot("specs")?;
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, start.pilot);
    Ok(())
}

/// The phase of a fresh increment, including the audit choice made in the Design menu.
fn fresh_start_phase(config: &AppContext, dir: &Path, answer: Answer) -> Result<&'static str> {
    match answer {
        Answer::SkipAudit => {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )?;
            say!(Done, "Audit skipped.");
            Ok("plan")
        }
        _ if config.settings.harness.read().audit == AuditMode::Never => {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )?;
            say!(Done, "Audit skipped (`code.audit: never`).");
            Ok("plan")
        }
        _ => Ok("audit"),
    }
}

/// Locks current draft specs and sends them to the background Plan lane (`:plan` / `:plan skip-audit`).
pub async fn plan_specs(
    config: &AppContext,
    abort_signal: AbortSignal,
    skip_audit: bool,
) -> Result<()> {
    let answer = if skip_audit {
        Answer::SkipAudit
    } else {
        Answer::GoOn
    };
    request_plan(config, abort_signal, answer).await
}

/// Locks the current phase if needed, then moves to the next one. Does not ask: the user just
/// said so.
pub async fn next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    request_plan(config, abort_signal, Answer::GoOn).await
}

fn launch_plan_from_specs(config: &AppContext, dir: &Path, answer: Answer) -> Result<()> {
    use crate::infra::harness::board::state::{Gate, Status, audit_state, spec_state};

    // Check if an unplanned increment is paused in the Plan lane with unchanged live specs:
    // `:next` / `:plan` advances or resumes it cleanly instead of discarding its progress.
    let live = crate::infra::harness::board::specs::load_specs_yaml(dir)?;
    let same_unplanned = if spec_state(dir)?.status == Some(Status::Locked)
        && let Some(inc) = crate::infra::harness::board::increments::current(dir)?
        && !inc.planned
    {
        crate::infra::harness::board::increments::specs_of(dir, &inc.id)
            .map(|s| s.objectives == live.objectives)
            .unwrap_or(false)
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

#[async_recursion::async_recursion]
async fn go_on(config: &AppContext, abort_signal: AbortSignal, answer: Answer) -> Result<()> {
    use crate::infra::harness::board::state::current_phase;
    let dir = project_harness_dir()?;
    crate::infra::harness::flow::gate::check_blackboard(&dir)?;
    if crate::infra::harness::runtime::plan::is_running() {
        let inc = crate::infra::harness::runtime::plan::active_increment().unwrap_or_default();
        let on = match inc.is_empty() {
            true => String::new(),
            false => format!(" on {inc}"),
        };
        say!(
            Paused,
            "The plan lane is running{on} — wait for it to finish, answer its questions \
             (`Alt+A` / `:answer`), or `:stop plan` to stop it."
        );
        return Ok(());
    }
    let deduced = current_phase(&dir)?;
    if matches!(deduced, Phase::Phase5Review | Phase::EndOfPipeline)
        && !crate::infra::harness::runtime::build::is_running()
    {
        close_pipeline_menu(config, abort_signal).await?;
        return Ok(());
    }
    if read_specs(&dir)?.is_empty() {
        say!(
            Failed,
            "`:plan` blocked — `specs.yaml` has no objective yet"
        );
        return Ok(());
    }
    launch_plan_from_specs(config, &dir, answer)
}

/// The single entry point for explicit `:plan` commands.
async fn request_plan(
    config: &AppContext,
    abort_signal: AbortSignal,
    answer: Answer,
) -> Result<()> {
    let plan_busy = crate::infra::harness::runtime::plan::is_running();
    let exec_busy = crate::infra::harness::runtime::build::is_running();
    let plan_gen = crate::infra::harness::runtime::plan::generation();
    let exec_gen = crate::infra::harness::runtime::build::generation();
    if !plan_busy && !exec_busy {
        clear_deferred_plan();
        return go_on(config, abort_signal, answer).await;
    }
    let Some(timing) = ask_plan_timing(plan_busy, exec_busy).await? else {
        say!(Paused, "No Plan request was made.");
        return Ok(());
    };
    match timing {
        PlanTiming::Now => {
            clear_deferred_plan();
            go_on(config, abort_signal, answer).await
        }
        PlanTiming::WaitForPlan => defer_plan(
            config,
            abort_signal,
            answer,
            WaitFor::Plan,
            plan_gen,
            exec_gen,
        ),
        PlanTiming::WaitForExec => defer_plan(
            config,
            abort_signal,
            answer,
            WaitFor::Exec,
            plan_gen,
            exec_gen,
        ),
        PlanTiming::WaitForBoth => defer_plan(
            config,
            abort_signal,
            answer,
            WaitFor::Both,
            plan_gen,
            exec_gen,
        ),
    }
}

/// Asks only once in the Design lane when `_specifier` signals `finish_specs`.
#[async_recursion::async_recursion]
pub async fn maybe_prompt_next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    use crate::infra::harness::runtime::routing::{
        next_prompted, set_next_prompted, set_specs_finished, specs_finished,
    };
    if crate::infra::harness::lane::current() != crate::infra::harness::lane::Lane::Design {
        return Ok(());
    }
    if next_prompted() {
        return Ok(());
    }
    let dir = project_harness_dir()?;
    if !specs_finished() {
        let phase = crate::infra::harness::board::state::current_phase(&dir)?;
        if matches!(phase, Phase::Phase5Review | Phase::EndOfPipeline)
            && !crate::infra::harness::runtime::build::is_running()
        {
            set_next_prompted(true);
            return next_phase(config, abort_signal).await;
        }
        return Ok(());
    }
    set_next_prompted(true);
    set_specs_finished(false);
    let plan_busy = crate::infra::harness::runtime::plan::is_running();
    let exec_busy = crate::infra::harness::runtime::build::is_running();
    let plan_gen = crate::infra::harness::runtime::plan::generation();
    let exec_gen = crate::infra::harness::runtime::build::generation();
    let (answer, wait) = ask_plan_gate(&config.settings, &dir, plan_busy, exec_busy).await?;
    match (answer, wait) {
        (Answer::NotYet, _) => {
            clear_deferred_plan();
            say!(Paused, "Say what should change, or `:plan` to go on.");
            Ok(())
        }
        (answer, None) => {
            clear_deferred_plan();
            go_on(config, abort_signal, answer).await
        }
        (answer, Some(wait)) => defer_plan(config, abort_signal, answer, wait, plan_gen, exec_gen),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes `state.yaml` as given.
    fn seed_state(dir: &std::path::Path, yaml: &str) {
        std::fs::write(dir.join("state.yaml"), yaml).unwrap();
    }

    fn tmp_bb(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-repl-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn an_approved_gate_moves_to_phase3() {
        let dir = tmp_bb("p2");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: PENDING\n  gate: PENDING\n",
        );
        assert_eq!(
            crate::infra::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase2Audit
        );
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "audit.md",
            &[("gate", "APPROVED")],
        )
        .unwrap();
        assert_eq!(
            crate::infra::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        let a = crate::infra::harness::board::state::audit_state(&dir).unwrap();
        assert_eq!(
            a.verdict,
            Some(crate::infra::harness::board::state::Verdict::Pending)
        );
        assert_eq!(
            a.gate,
            Some(crate::infra::harness::board::state::Gate::Approved)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase3_stays_phase3_after_finish_backlog_until_exec_launched() {
        let dir = tmp_bb("p3manual");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
        );
        assert_eq!(
            crate::infra::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert_eq!(
            crate::infra::harness::board::state::current_phase_with_pilot(&dir, Some("_planner"))
                .unwrap(),
            Phase::Phase3Plan
        );
        crate::infra::harness::board::transitions::write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Archi\n",
        )
        .unwrap();
        crate::infra::harness::board::backlog::save_tasks(
            &dir,
            &[crate::infra::harness::board::backlog::PlannedTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                validation_only: false,
            }],
        )
        .unwrap();
        crate::infra::harness::board::state::set_active_phase(&dir, "exec").unwrap();
        assert_eq!(
            crate::infra::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase4Exec
        );
        assert_eq!(
            crate::infra::harness::board::state::current_phase_with_pilot(&dir, Some("_lead"))
                .unwrap(),
            Phase::Phase4Exec
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_ram_forgets_the_session_and_the_attempts() {
        crate::infra::harness::board::attempts::record_failure("T-purge", "reason");
        assert!(crate::infra::harness::board::attempts::failure_count("T-purge") > 0);

        let config = AppContext::default();
        super::purge_ram(&config).unwrap();

        assert_eq!(
            crate::infra::harness::board::attempts::failure_count("T-purge"),
            0
        );
        assert!(config.conversation.read().session.is_none());
        assert!(
            crate::infra::harness::runtime::dev_state::dev_state(&config.conversation.read())
                .pilot_session
                .is_none()
        );
    }
}
