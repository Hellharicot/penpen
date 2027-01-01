use super::build_checks::{check_build_wait_for_plan, recheck_build_after_pause};
use super::close_flow::close_pipeline_menu_raw;
use super::close_menu::ask_lead_how;
use super::deliverable::run_deliverables;
use super::final_review::{correct_final_review, final_review, finish_deliverables};
use super::queue::{
    build_finished, clear_pending_build_wake, handoff_lock, pending_build_wake_lock,
    set_build_finished,
};
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead::Route;
use crate::infra::harness::board::backlog::{
    all_deliverables_finished, has_pending_plan_deliverables, next_deliverable,
};
use crate::infra::harness::board::state::Verdict;
use crate::infra::harness::flow::close::current_review_verdict;
use crate::infra::harness::runtime::routing::is_aborted;
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::Result;

/// Starts the build in the background, where it builds and reviews the deliverables one
/// after the other while the user talks to the design. `route` is what the lead chose for
/// the task, or the acceptance, in progress: it goes there first.
pub(super) fn start_build(config: &AppContext, route: Option<Route>, on_exit: fn()) -> Result<()> {
    let _handoff = handoff_lock();
    let started = crate::infra::harness::runtime::build::start(
        config,
        move |build, signal| async move {
            build_lane(&build, signal, route).await;
        },
        on_exit,
    )?;
    match started {
        true => {
            clear_pending_build_wake();
            set_build_finished(false);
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

/// Wakes or schedules Build when Plan releases a deliverable (`release_deliverable`).
pub(super) fn wake_build_on_release(config: &AppContext, on_exit: fn()) {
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
    if let Err(err) = start_build(config, None, on_exit) {
        crate::infra::harness::runtime::plan::step(&format!("could not wake build: {err:#}"));
    }
}

pub(super) fn maybe_wake_build_on_exit(on_exit: fn()) {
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
        || (!build_finished()
            && !crate::infra::harness::runtime::plan::is_running()
            && !has_pending_plan_deliverables(&dir).unwrap_or(true)
            && all_deliverables_finished(&dir).unwrap_or(false));
    if ready && let Err(err) = start_build(&config, None, on_exit) {
        say!(Warning, "Could not resume the build: {err:#}");
    }
}

/// What an approved plan left to build goes on in the background, such as after a restart.
pub(super) fn resume_build_if_needed(config: &AppContext, on_exit: fn()) -> Result<()> {
    let dir = project_harness_dir()?;
    if crate::infra::harness::runtime::build::is_running() || next_deliverable(&dir)?.is_none() {
        return Ok(());
    }
    start_build(config, None, on_exit)
}

enum FinishOutcome {
    MoreWork,
    Waiting,
    Done,
}

fn finish_if_idle() {
    let _handoff = handoff_lock();
    match project_harness_dir().and_then(|d| next_deliverable(&d)) {
        Ok(None) => {
            clear_pending_build_wake();
            set_build_finished(true);
        }
        Ok(Some(_)) => set_build_finished(false),
        Err(err) => {
            say!(
                Warning,
                "Could not check for queued deliverables before finishing: {err:#}"
            );
            set_build_finished(false);
        }
    }
}

struct AbortTagsGuard;

impl Drop for AbortTagsGuard {
    fn drop(&mut self) {
        super::closing::abort_background_tags();
    }
}

/// The build, until each deliverable is reviewed, the user stops it, or it fails. When the
/// user stops a task, they say how the lead goes on, and it goes on from there.
async fn build_lane(config: &AppContext, abort_signal: AbortSignal, mut route: Option<Route>) {
    use crate::infra::harness::runtime::build::{step, take_stopped_on};
    let _abort_tags = AbortTagsGuard;
    loop {
        let result = run_deliverables(config, abort_signal.clone(), route.take()).await;
        crate::infra::harness::workspace::setup::record_repo_state();
        match result {
            Ok(true) => {
                match check_build_wait_for_plan(config) {
                    None => continue,
                    Some(true) => return,
                    Some(false) => {}
                }
                // All deliverables are closed and Plan has no pending drafting/stale work.
                match finish_feature(config, &abort_signal).await {
                    Ok(FinishOutcome::MoreWork) => {
                        set_build_finished(false);
                        continue;
                    }
                    Ok(FinishOutcome::Waiting) => {
                        set_build_finished(false);
                        return;
                    }
                    Ok(FinishOutcome::Done) => {
                        finish_if_idle();
                        return;
                    }
                    Err(_) if is_aborted(&abort_signal) => {
                        clear_pending_build_wake();
                        set_build_finished(false);
                        return step("stopped — `:resume` goes on");
                    }
                    Err(err) => {
                        clear_pending_build_wake();
                        set_build_finished(false);
                        return step(&format!("failed: {err:#} — `:resume` tries again"));
                    }
                }
            }
            Err(_) if is_aborted(&abort_signal) => {
                clear_pending_build_wake();
                set_build_finished(false);
                return step("stopped — `:resume` goes on");
            }
            Err(err) => {
                clear_pending_build_wake();
                set_build_finished(false);
                return step(&format!("failed: {err:#} — `:resume` tries again"));
            }
            Ok(false) => match take_stopped_on() {
                None if recheck_build_after_pause(config) => continue,
                None => return,
                Some(id) => match ask_lead_how(config, &abort_signal, &id).await {
                    Ok(Some(chosen)) => route = Some(chosen),
                    // The lead chose no one: it goes on as it was.
                    Ok(None) => {}
                    Err(_) => {
                        clear_pending_build_wake();
                        return step(&format!("stopped on {id} — `:resume` goes on"));
                    }
                },
            },
        }
    }
}

/// Each deliverable is reviewed: the final review of the branch, then the closing menu, as
/// questions of the build.
async fn finish_feature(config: &AppContext, abort_signal: &AbortSignal) -> Result<FinishOutcome> {
    let dir = project_harness_dir()?;
    let merges_each = config.settings.harness.read().merges_each();
    let reviews_branch = config.settings.harness.read().reviews_branch();
    let is_unreviewed = !merges_each && current_review_verdict(&dir)? == Verdict::Pending;
    // Wait for background PenTag tasks and finish deferred summaries before review or trim.
    super::closing::close_deferred(config, &dir, abort_signal).await?;
    if merges_each {
        finish_deliverables(config)?;
    }
    if is_unreviewed && reviews_branch {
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
    // Trim once at the end, after review approves (or immediately when branch review is off).
    if !merges_each
        && (!reviews_branch || current_review_verdict(&dir)? == Verdict::Approved)
        && !super::trim::trim_branch(config, &dir, abort_signal).await?
    {
        crate::infra::harness::runtime::build::step(
            "branch trimming paused because HEAD changed — inspect the tree and `:resume`",
        );
        clear_pending_build_wake();
        return Ok(FinishOutcome::Waiting);
    }
    let _ = close_pipeline_menu_raw(config, abort_signal.clone()).await?;
    Ok(FinishOutcome::Done)
}
