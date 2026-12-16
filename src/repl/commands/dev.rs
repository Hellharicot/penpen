//! CODE mode: the orchestration harness, its phases, and messages to its pilot.
use super::menu::{Choice, choose};
use super::{Flow, Invocation, REPL_COMMANDS};
use crate::chat::AppContext;
use crate::config::WorkingMode;
use crate::harness;
use crate::harness::dev_state::dev_state;
use crate::harness::state::Phase;
use crate::render::render_error;
use crate::utils::ui::{self, say, show};
use crate::utils::{AbortSignal, IS_STDIN_TERMINAL};

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

pub fn dev(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        harness::enter_dev_mode(config).await?;
        if !config.conversation.read().working_mode.is_dev() {
            return Ok(Flow::Continue);
        }
        let dir = harness::project_harness_dir()?;
        let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
        let phase = harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())?;
        let pilot = phase.pilot();
        if pilot.is_empty() {
            say!(
                Done,
                "CODE mode active. {} — no active pilot.",
                phase.as_str()
            );
            return Ok(Flow::Continue);
        }
        let kickoff_phase = kickoff_name(phase);
        if phase != Phase::Phase1Spec {
            say!(
                Done,
                "CODE mode active. Resuming {} — pilot {}.",
                phase.as_str(),
                pilot
            );
        }
        harness::set_dev_pilot(config, pilot);
        let kickoff = harness::phase_kickoff(kickoff_phase);
        let abort_signal = call.abort_signal.clone();
        // What a plan approved left to build goes on in the background.
        harness::repl::resume_build_if_needed(config)?;
        if phase == Phase::Phase4Exec {
            return harness::repl::begin_build(config).map(|_| Flow::Continue);
        }
        harness::repl::start_pilot_session(config, abort_signal, pilot, kickoff).await?;
        Ok(Flow::Continue)
    })
}

pub fn chat(call: &Invocation) -> Result<Flow> {
    let config = &call.config;
    let usage = dev_state(&config.conversation.read()).usage_snapshot();
    harness::record_repo_state();
    config
        .conversation
        .write()
        .set_working_mode(WorkingMode::Repl)?;
    // `set_working_mode` has left the CODE session, so the start applies again.
    config.conversation.write().apply_start()?;
    say!(
        Done,
        "Switched back to CHAT mode. CODE harness usage: {:.1}k/{:.1}k tok ~${:.3}",
        usage.input_tokens as f64 / 1000.0,
        usage.output_tokens as f64 / 1000.0,
        usage.cost_usd
    );
    Ok(Flow::Continue)
}

/// `:phase` alone: the phases to choose from.
pub fn choose_phase(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        if let Some(name) = call.args() {
            bail!("Unknown phase '{name}'");
        }
        let dir = harness::project_harness_dir()?;
        let current = harness::state::current_phase(&dir).ok();
        let phases = REPL_COMMANDS.iter().filter_map(|command| {
            let name = command.name.strip_prefix(":phase ")?;
            let is_current = current.is_some_and(|v| kickoff_name(v) == name);
            Some(Choice::new(name, command.description, is_current))
        });
        let Some(name) = choose("Phase:", phases.collect())? else {
            return Ok(Flow::Continue);
        };
        phase(Invocation {
            name: format!(":phase {name}"),
            ..call
        })
        .await
    })
}

/// The design has the phases; the build runs by itself.
fn kickoff_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Phase2Audit => "audit",
        Phase::Phase3Plan => "plan",
        _ => "specs",
    }
}

/// `:phase specs`, `:phase audit` and `:phase plan`: checks that the phase of the design can
/// start, then starts its pilot. The build runs by itself, from `:stop` to `:resume`.
pub fn phase(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        let abort_signal = call.abort_signal.clone();
        let phase = call.name.trim_start_matches(":phase ");
        match phase {
            "specs" => check_specs()?,
            "plan" => check_plan()?,
            _ => {}
        }
        harness::apply_phase_command(phase)?;
        // Each phase starts from the blackboard alone.
        harness::routing::purge_ram(config)?;
        let start = harness::phases::start_phase_pilot(phase)?;
        harness::set_dev_pilot(config, start.pilot);
        let (pilot, kickoff) = (start.pilot, start.kickoff);
        harness::repl::start_pilot_session(config, abort_signal, pilot, kickoff).await?;
        Ok(Flow::Continue)
    })
}

fn check_specs() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if harness::penpen_has_phase4_commits(&dir)? {
        let question =
            "The `penpen` branch already contains Phase 4 commits. Apply `:phase specs` again?";
        if crate::utils::confirm(question, false) != Some(true) {
            bail!("`:phase specs` cancelled — no lock changed.");
        }
    }
    Ok(())
}

fn check_plan() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if dir.join("audit.md").exists() {
        return Ok(());
    }
    if crate::utils::confirm("No `audit.md` — skip the audit?", false) != Some(true) {
        bail!("`:phase plan` cancelled — run `:phase audit` first.");
    }
    harness::state::update_state_typed(&dir, "audit.md", &[("gate", "SKIPPED")])?;
    say!(Done, "Audit skipped.");
    Ok(())
}

pub fn next(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        harness::repl::next_phase(&call.config, call.abort_signal.clone()).await?;
        Ok(Flow::Continue)
    })
}

/// Archives keep every conversation of a run, as long as the user does not delete them.
pub fn delete_archives(call: &Invocation) -> Result<Flow> {
    let archives = harness::archive::list_archives()?;
    let chosen: Vec<_> = match call.args() {
        Some(name) => match archives.iter().find(|v| v.name == name) {
            Some(archive) => vec![archive],
            None => bail!("Unknown archive `{name}`"),
        },
        None if archives.is_empty() => bail!("No archived run for this project"),
        None if !*IS_STDIN_TERMINAL => bail!("Name the archive to delete"),
        None => {
            let labels: Vec<_> = archives
                .iter()
                .map(|v| format!("{}  {}", v.name, v.description()))
                .collect();
            let picked = ui::choose_many("Which archived runs to delete?", &labels);
            let picked = picked.unwrap_or_default().into_iter();
            picked.map(|i| &archives[i]).collect()
        }
    };
    if chosen.is_empty() {
        return Ok(Flow::Continue);
    }
    for archive in &chosen {
        show!("  {}", archive.path.display());
    }
    let question = "Delete these runs, with their specs, plans and conversations?";
    let confirmed = match *IS_STDIN_TERMINAL {
        true => ui::confirm(question, false),
        false => None,
    };
    if confirmed != Some(true) {
        show!("Nothing was deleted.");
        return Ok(Flow::Continue);
    }
    harness::archive::delete_archives(&chosen)?;
    say!(Done, "{} archived run(s) deleted.", chosen.len());
    Ok(Flow::Continue)
}

/// A message that is no command, in CODE mode, goes to the pilot of the current phase.
/// Its errors are shown here, so the REPL goes on.
pub async fn free_message(config: &AppContext, abort_signal: AbortSignal, line: &str) {
    if line.trim().is_empty() {
        return;
    }
    let routed = harness::repl::route_and_run_free_message(config, abort_signal, line);
    if let Err(err) = routed.await {
        render_error(err);
    }
}

/// Hands the terminal over to the build for its first question, until it is answered.
pub fn answer(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let waiting = harness::build::waiting();
        if waiting.is_empty() {
            say!(Done, "The build asks nothing.");
            return Ok(Flow::Continue);
        }
        if waiting.len() > 1 {
            say!(Dim, "{} questions wait: the first one now.", waiting.len());
        }
        tokio::task::spawn_blocking(harness::build::answer).await?;
        let _ = harness::repl::sync_new_feature(&call.config);
        Ok(Flow::Continue)
    })
}

pub fn stop(_call: &Invocation) -> Result<Flow> {
    match harness::build::stop() {
        true => say!(Paused, "The build stops where it is — `:resume` goes on."),
        false => say!(Done, "The build is not running."),
    }
    Ok(Flow::Continue)
}

pub fn resume(call: &Invocation) -> Result<Flow> {
    if harness::build::is_running() {
        say!(Done, "The build runs already.");
        return Ok(Flow::Continue);
    }
    let dir = harness::project_harness_dir()?;
    if harness::increments::last_planned(&dir)?.is_none() {
        bail!("Nothing to build yet: the build starts once a plan is approved.");
    }
    harness::repl::start_build(&call.config, None)?;
    Ok(Flow::Continue)
}
