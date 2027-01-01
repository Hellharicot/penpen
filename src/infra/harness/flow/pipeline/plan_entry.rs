use super::close_flow::close_pipeline_menu_raw;
use super::plan_loop::{defer_plan, launch_plan_from_specs};
use super::prompts::{PlanTiming, ask_plan_gate, ask_plan_timing};
use super::queue::{WaitFor, clear_deferred_plan};
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::board::specs::read_specs;
use crate::infra::harness::board::state::Phase;
use crate::infra::harness::flow::gate::Answer;
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::Result;

async fn go_on_raw(
    config: &AppContext,
    abort_signal: AbortSignal,
    answer: Answer,
) -> Result<Option<(&'static str, &'static str)>> {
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
        return Ok(None);
    }
    let deduced = current_phase(&dir)?;
    if matches!(deduced, Phase::Phase5Review | Phase::EndOfPipeline)
        && !crate::infra::harness::runtime::build::is_running()
    {
        return close_pipeline_menu_raw(config, abort_signal).await;
    }
    if read_specs(&dir)?.is_empty() {
        say!(
            Failed,
            "`:plan` blocked — `specs.toml` has no objective yet"
        );
        return Ok(None);
    }
    if let Err(err) = crate::infra::harness::board::stories::validate_stories_cover_specs(&dir) {
        say!(Failed, "`:plan` blocked — {err:#}");
        return Ok(None);
    }
    launch_plan_from_specs(config, &dir, answer)?;
    Ok(None)
}

/// The single entry point for explicit `:plan` commands.
pub(super) async fn request_plan_raw(
    config: &AppContext,
    abort_signal: AbortSignal,
    answer: Answer,
) -> Result<Option<(&'static str, &'static str)>> {
    let plan_busy = crate::infra::harness::runtime::plan::is_running();
    let exec_busy = crate::infra::harness::runtime::build::is_running();
    let plan_gen = crate::infra::harness::runtime::plan::generation();
    let exec_gen = crate::infra::harness::runtime::build::generation();
    if !plan_busy && !exec_busy {
        clear_deferred_plan();
        return go_on_raw(config, abort_signal, answer).await;
    }
    let Some(timing) = ask_plan_timing(plan_busy, exec_busy).await? else {
        say!(Paused, "No Plan request was made.");
        return Ok(None);
    };
    match timing {
        PlanTiming::Now => {
            clear_deferred_plan();
            go_on_raw(config, abort_signal, answer).await
        }
        PlanTiming::WaitForPlan => {
            defer_plan(
                config,
                abort_signal,
                answer,
                WaitFor::Plan,
                plan_gen,
                exec_gen,
            )?;
            Ok(None)
        }
        PlanTiming::WaitForExec => {
            defer_plan(
                config,
                abort_signal,
                answer,
                WaitFor::Build,
                plan_gen,
                exec_gen,
            )?;
            Ok(None)
        }
        PlanTiming::WaitForBoth => {
            defer_plan(
                config,
                abort_signal,
                answer,
                WaitFor::Both,
                plan_gen,
                exec_gen,
            )?;
            Ok(None)
        }
    }
}

/// Asks only once in the Design lane when `_specifier` signals `finish_specs`.
pub(super) async fn maybe_prompt_next_phase_raw(
    config: &AppContext,
    abort_signal: AbortSignal,
) -> Result<Option<(&'static str, &'static str)>> {
    use crate::infra::harness::runtime::routing::{
        next_prompted, set_next_prompted, set_specs_finished, specs_finished,
    };
    if crate::infra::harness::lane::current() != crate::infra::harness::lane::Lane::Design {
        return Ok(None);
    }
    if next_prompted() {
        return Ok(None);
    }
    let dir = project_harness_dir()?;
    if !specs_finished() {
        let phase = crate::infra::harness::board::state::current_phase(&dir)?;
        if matches!(phase, Phase::Phase5Review | Phase::EndOfPipeline)
            && !crate::infra::harness::runtime::build::is_running()
        {
            set_next_prompted(true);
            return request_plan_raw(config, abort_signal, Answer::GoOn).await;
        }
        return Ok(None);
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
            Ok(None)
        }
        (answer, None) => {
            clear_deferred_plan();
            go_on_raw(config, abort_signal, answer).await
        }
        (answer, Some(wait)) => {
            defer_plan(config, abort_signal, answer, wait, plan_gen, exec_gen)?;
            Ok(None)
        }
    }
}
