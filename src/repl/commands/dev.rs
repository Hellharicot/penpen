//! DEV mode: the orchestration harness, its phases, and messages to its pilot.
use super::{Flow, Invocation};
use crate::chat::AppContext;
use crate::config::WorkingMode;
use crate::harness;
use crate::harness::dev_state::dev_state;
use crate::harness::state::{Phase, Status};
use crate::render::render_error;
use crate::utils::AbortSignal;

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

pub fn dev(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        harness::enter_dev_mode(config).await?;
        // The pilot starts on its own: no manual prompt, the phase kickoff is
        // injected directly.
        if !config.conversation.read().working_mode.is_dev() {
            return Ok(Flow::Continue);
        }
        // Resume: the actual current phase (active pilot taken into account) is
        // derived from state.yaml to choose the pilot and the kickoff.
        let dir = harness::project_harness_dir()?;
        let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
        let phase = harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())?;
        let pilot = phase.pilot();
        if pilot.is_empty() {
            println!("✓ DEV mode active. {} — no active pilot.", phase.as_str());
            return Ok(Flow::Continue);
        }
        let kickoff_phase = match phase {
            Phase::Phase1Spec => "specs",
            Phase::Phase2Audit => "audit",
            Phase::Phase3Plan => "plan",
            Phase::Phase4Exec => "exec",
            Phase::Phase5Review => "review",
            Phase::EndOfPipeline => "specs",
        };
        if phase != Phase::Phase1Spec {
            println!(
                "✓ DEV mode active. Resuming {} — pilot {}.",
                phase.as_str(),
                pilot
            );
        }
        harness::set_dev_pilot(config, pilot);
        let kickoff = harness::phase_kickoff(kickoff_phase);
        let abort_signal = call.abort_signal.clone();
        harness::repl::start_pilot_session(config, abort_signal, pilot, kickoff).await?;
        Ok(Flow::Continue)
    })
}

pub fn chat(call: &Invocation) -> Result<Flow> {
    let config = &call.config;
    let usage = dev_state(&config.conversation.read()).usage.clone();
    config
        .conversation
        .write()
        .set_working_mode(WorkingMode::Repl)?;
    // Apply the `repl_prelude` (e.g. `temp:default`) after returning to CHAT:
    // `set_working_mode` has left the DEV session, so the state is empty.
    config.conversation.write().apply_prelude()?;
    println!(
        "✓ Switched back to CHAT mode. DEV harness usage: {:.1}k/{:.1}k tok ~${:.3}",
        usage.input_tokens as f64 / 1000.0,
        usage.output_tokens as f64 / 1000.0,
        usage.cost_usd
    );
    Ok(Flow::Continue)
}

/// `:specs`, `:audit`, `:plan`, `:exec` and `:review`: checks that the phase can
/// start, then starts its pilot.
pub fn phase(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        let abort_signal = call.abort_signal.clone();
        let phase = &call.name[1..];
        match phase {
            "specs" => check_specs()?,
            "plan" => check_plan()?,
            "exec" => check_exec()?,
            "review" => check_review()?,
            _ => {}
        }
        harness::apply_phase_command(phase)?;
        // Full RAM purge on each phase transition: the pilot history is
        // destroyed, and work resumes from the Blackboard.
        harness::routing::purge_ram(config)?;
        // The kickoff is injected as the pilot's first message.
        let start = harness::phases::start_phase_pilot(phase)?;
        // The prompt reflects the pilot of the current phase.
        harness::set_dev_pilot(config, start.pilot);
        // `:exec` starts the Phase 4 loop directly.
        if phase == "exec" {
            harness::repl::run_phase4_loop(config, abort_signal).await?;
        } else {
            let (pilot, kickoff) = (start.pilot, start.kickoff);
            harness::repl::start_pilot_session(config, abort_signal, pilot, kickoff).await?;
        }
        // Moving forward is done manually with `:next`.
        Ok(Flow::Continue)
    })
}

/// `y/N` confirmation if Phase 4 has already produced commits.
fn check_specs() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if harness::penpen_has_phase4_commits(&dir)? {
        let question =
            "The `penpen` branch already contains Phase 4 commits. Apply `:specs` again?";
        if crate::utils::confirm(question, false) != Some(true) {
            bail!("`:specs` cancelled — no lock changed.");
        }
    }
    Ok(())
}

/// Without `audit.md`, offers to skip the audit.
fn check_plan() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if dir.join("audit.md").exists() {
        return Ok(());
    }
    if crate::utils::confirm("No `audit.md` — skip the audit?", false) != Some(true) {
        bail!("`:plan` cancelled — run `:audit` first.");
    }
    // The audit verdict is indicative, the real lock is `gate: APPROVED`.
    harness::state::update_state_typed(&dir, "audit.md", &[("gate", "APPROVED")])?;
    println!("✓ Audit skipped — `audit.md` gate APPROVED (indicative verdict kept).");
    Ok(())
}

/// Phase 4 requires `specs.yaml` and an APPROVED `backlog.yaml`.
fn check_exec() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if !dir.join("specs.yaml").exists() {
        bail!(
            "⚠ Phase 4 requires `specs.yaml` + `backlog.yaml` — no `specs.yaml` found. Run `%specifier%` first (`:specs`)."
        );
    }
    if !dir.join("backlog.yaml").exists() {
        bail!("⚠ `backlog.yaml` missing — run `%planner%` first (`:plan`).");
    }
    let backlog_status = backlog_status(&dir)?;
    if backlog_status != Status::Approved {
        bail!(
            "⚠ `backlog.yaml` not APPROVED (status: {}) — finish Phase 3 with `:plan`.",
            backlog_status.as_str()
        );
    }
    Ok(())
}

/// Phase 5 requires an APPROVED backlog whose tasks are all `done`.
fn check_review() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if !dir.join("backlog.yaml").exists() {
        bail!(
            "⚠ Phase 5 requires an APPROVED backlog and all tasks done — `backlog.yaml` missing. Run `%planner%` first (`:plan`)."
        );
    }
    let backlog_status = backlog_status(&dir)?;
    if backlog_status != Status::Approved {
        bail!(
            "⚠ Phase 5 requires an APPROVED backlog and all tasks done — `backlog.yaml` status: {}.",
            backlog_status.as_str()
        );
    }
    if !harness::backlog::all_tasks_done(&dir)? {
        bail!(
            "⚠ Phase 5 requires an APPROVED backlog and all tasks done — some tasks in `backlog.yaml` are still pending. Run `:exec` first."
        );
    }
    Ok(())
}

fn backlog_status(dir: &std::path::Path) -> Result<Status> {
    let state = harness::state::simple_state(dir, "backlog.yaml")?;
    Ok(state.status.unwrap_or(Status::Draft))
}

pub fn next(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        harness::repl::next_phase(&call.config, call.abort_signal.clone()).await?;
        Ok(Flow::Continue)
    })
}

pub fn reload(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        harness::reload_archive(&call.config, call.args()).await?;
        Ok(Flow::Continue)
    })
}

/// A message that is no command, in DEV mode: during an execution it waits for
/// its return, otherwise it goes to the pilot of the current phase.
/// Its errors are shown here, so the REPL goes on.
pub async fn free_message(config: &AppContext, abort_signal: AbortSignal, line: &str) -> Flow {
    if !harness::repl::queue_message_while_running(line) {
        let routed = harness::repl::route_and_run_free_message(config, abort_signal, line);
        if let Err(err) = routed.await {
            render_error(err);
        }
    }
    Flow::Continue
}
