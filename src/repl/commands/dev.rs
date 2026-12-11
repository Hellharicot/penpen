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
        // Correction C6 : démarrage autonome du pilote — aucun prompt manuel, on
        // injecte directement le kickoff de la phase.
        if !config.conversation.read().working_mode.is_dev() {
            return Ok(Flow::Continue);
        }
        // Reprise : la phase courante réelle (pilote actif pris en compte) est
        // déduite de state.yaml pour choisir le pilote et le kickoff.
        let dir = harness::project_harness_dir()?;
        let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
        let phase = harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())?;
        let pilot = phase.pilot();
        if pilot.is_empty() {
            println!("✓ Mode DEV actif. {} — aucun pilote actif.", phase.as_str());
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
                "✓ Mode DEV actif. Reprise {} — pilote {}.",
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
    // Appliquer le `repl_prelude` (ex. `temp:default`) après être revenu en CHAT :
    // `set_working_mode` a quitté la session DEV, l'état est donc vide.
    config.conversation.write().apply_prelude()?;
    println!(
        "✓ Switched back to CHAT mode. Usage harnais DEV : {:.1}k/{:.1}k tok ~${:.3}",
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
        // Étape 40 : purge complète de la RAM à chaque transition de phase —
        // l'historique pilote est détruit, la reprise se fait depuis le Blackboard.
        harness::routing::purge_ram(config)?;
        // Étape 34 : le kickoff est injecté comme premier message du pilote.
        let start = harness::phases::start_phase_pilot(phase)?;
        // Étape 47 : le prompt reflète le pilote de la phase courante.
        harness::set_dev_pilot(config, start.pilot);
        // C11 : `:exec` démarre directement la boucle Phase 4.
        if phase == "exec" {
            harness::repl::run_phase4_loop(config, abort_signal).await?;
        } else {
            let (pilot, kickoff) = (start.pilot, start.kickoff);
            harness::repl::start_pilot_session(config, abort_signal, pilot, kickoff).await?;
        }
        // C37 : l'avancement se fait manuellement via `:next`.
        Ok(Flow::Continue)
    })
}

/// Étape 45 : confirmation `y/N` si la Phase 4 a déjà produit des commits.
fn check_specs() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if harness::penpen_has_phase4_commits(&dir)? {
        let question =
            "La branche `penpen` contient déjà des commits de la Phase 4. Réappliquer `:specs` ?";
        if crate::utils::confirm(question, false) != Some(true) {
            bail!("`:specs` annulé — aucun verrou modifié.");
        }
    }
    Ok(())
}

/// C39 : sans `audit.md`, propose de sauter l'audit.
fn check_plan() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if dir.join("audit.md").exists() {
        return Ok(());
    }
    if crate::utils::confirm("Aucun `audit.md` — sauter l'audit ?", false) != Some(true) {
        bail!("`:plan` annulé — lancez d'abord `:audit`.");
    }
    // C66 : le verdict de l'audit est indicatif, le vrai verrou est `gate: APPROVED`.
    harness::state::update_state_typed(&dir, "audit.md", &[("gate", "APPROVED")])?;
    println!("✓ Audit sauté — `audit.md` gate APPROVED (verdict indicatif conservé).");
    Ok(())
}

/// C40 : la Phase 4 exige `specs.yaml` et un `backlog.yaml` APPROVED.
fn check_exec() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if !dir.join("specs.yaml").exists() {
        bail!(
            "⚠ Phase 4 requiert `specs.yaml` + `backlog.yaml` — aucun `specs.yaml` trouvé. Lancez d'abord `%specifier%` (`:specs`)."
        );
    }
    if !dir.join("backlog.yaml").exists() {
        bail!("⚠ `backlog.yaml` manquant — lancez d'abord `%planner%` (`:plan`).");
    }
    let backlog_status = backlog_status(&dir)?;
    if backlog_status != Status::Approved {
        bail!(
            "⚠ `backlog.yaml` non APPROVED (status: {}) — terminez la Phase 3 via `:plan`.",
            backlog_status.as_str()
        );
    }
    Ok(())
}

/// C72 : la Phase 5 exige un backlog APPROVED dont toutes les tâches sont `done`.
fn check_review() -> Result<()> {
    let dir = harness::project_harness_dir()?;
    if !dir.join("backlog.yaml").exists() {
        bail!(
            "⚠ Phase 5 requiert un backlog APPROVED et toutes les tâches done — `backlog.yaml` manquant. Lancez d'abord `%planner%` (`:plan`)."
        );
    }
    let backlog_status = backlog_status(&dir)?;
    if backlog_status != Status::Approved {
        bail!(
            "⚠ Phase 5 requiert un backlog APPROVED et toutes les tâches done — `backlog.yaml` status: {}.",
            backlog_status.as_str()
        );
    }
    if !harness::backlog::all_tasks_done(&dir)? {
        bail!(
            "⚠ Phase 5 requiert un backlog APPROVED et toutes les tâches done — des tâches de `backlog.yaml` sont encore pending. Lancez d'abord `:exec`."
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

/// A message that is no command, in DEV mode. Étapes 31, 32 et 41 : pendant une
/// exécution, il attend son retour ; sinon il va au pilote de la phase courante.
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
