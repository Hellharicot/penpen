use super::build_loop;
use super::close_flow::close_pipeline_menu_raw;
use super::final_review::correct_final_review;
use super::journal::{about, log_new_increment, note, preview_text};
use super::plan_entry::{maybe_prompt_next_phase_raw, request_plan_raw};
use super::plan_loop::on_build_lane_exit;
use super::reset::{resume_files_unchanged, sync_new_feature};
use super::review::{review_subject, run_reviewer_turn};
use super::turn::run_pilot_turn;
use crate::base::icons::NEXT;
use crate::base::{AbortSignal, dimmed_text};
use crate::domain::ui_port::{say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead::{self, Route};
use crate::infra::harness::board::run;
use crate::infra::harness::flow::gate::Answer;
use crate::infra::harness::runtime::routing::{is_aborted, route_free_message};
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::Result;
use std::path::Path;

/// Starts the build in the background, where it builds and reviews the deliverables one
/// after the other while the user talks to the design.
pub fn start_build(config: &AppContext, route: Option<Route>) -> Result<()> {
    build_loop::start_build(config, route, on_build_lane_exit)
}

/// Wakes or schedules Build when Plan releases a deliverable (`release_deliverable`).
pub fn wake_build_on_release(config: &AppContext) {
    build_loop::wake_build_on_release(config, on_build_lane_exit);
}

/// What an approved plan left to build goes on in the background, such as after a restart.
pub fn resume_build_if_needed(config: &AppContext) -> Result<()> {
    build_loop::resume_build_if_needed(config, on_build_lane_exit)
}

/// The end-of-work menu, once the build (and any configured review) is done: read the review
/// when there was one, merge into the user's branch, inspect the diff, continue working
/// without merging, or discard everything and quit.
pub async fn close_pipeline_menu(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    if let Some((pilot, kickoff)) = close_pipeline_menu_raw(config, abort_signal.clone()).await? {
        start_pilot_session(config, abort_signal, pilot, kickoff).await?;
    }
    Ok(())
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
    if let Some((pilot, kickoff)) = request_plan_raw(config, abort_signal.clone(), answer).await? {
        start_pilot_session(config, abort_signal, pilot, kickoff).await?;
    }
    Ok(())
}

/// Asks only once in the Design lane when `_specifier` signals `finish_specs`.
pub async fn maybe_prompt_next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    if let Some((pilot, kickoff)) =
        maybe_prompt_next_phase_raw(config, abort_signal.clone()).await?
    {
        start_pilot_session(config, abort_signal, pilot, kickoff).await?;
    }
    Ok(())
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
            "PenSpecs" => "specs",
            "PenCheck" => "audit",
            "PenPlan" => "plan",
            "PenBuild" => "build",
            "PenCare" => "review",
            _ => "",
        };
        if !phase_name.is_empty() && resume_files_unchanged(&dir, phase_name, pilot)? {
            return Ok(());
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

async fn handle_reviewer_reply(
    config: &AppContext,
    dir: &Path,
    id: &str,
    message: &str,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let subject = review_subject(dir, id)?;
    let reviewed = run_reviewer_turn(config, dir, &subject, message, abort_signal).await;
    crate::infra::harness::workspace::setup::record_repo_state();
    match reviewed {
        Ok(true) => start_build(config, None),
        Ok(false) => Ok(()),
        Err(_) if is_aborted(abort_signal) => {
            say!(Paused, "PenCare interrupted — type a message to go on.");
            Ok(())
        }
        Err(err) => Err(err),
    }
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
        pilot = "PenSpecs".to_string();
    }
    let pilot = pilot.as_str();
    // Only the build has a deliverable or a task to be about.
    if !matches!(pilot, "PenBuild" | "PenCare") {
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
    if crate::infra::harness::runtime::build::is_running()
        && matches!(pilot, "PenBuild" | "PenCare")
    {
        say!(
            Next,
            "The build runs in the background: `:answer` answers its questions, and `:stop` \
             stops it."
        );
        return Ok(());
    }
    // During the review of a deliverable, the reviewer has the user's answer.
    if pilot == "PenBuild" {
        let dir = project_harness_dir()?;
        if let Some(id) = run::reviewing_deliverable(&dir)? {
            return handle_reviewer_reply(config, &dir, &id, message, &abort_signal).await;
        }
    }
    let subject = match pilot {
        "PenBuild" => lead::current_subject(&project_harness_dir()?)?,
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
    if pilot == "PenCare"
        && let Some(id) = correct_final_review(config, &project_harness_dir()?).await?
    {
        say!(Next, "{id} corrects what the final review found");
        return start_build(config, None);
    }
    maybe_prompt_next_phase(config, abort_signal).await
}
