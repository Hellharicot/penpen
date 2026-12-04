//! Câblage REPL des fonctions harnais (backlog partie L, étape 41) :
//!
//! - démarrage d'une **vraie session RAM pilote** via
//!   `run_subagent_session_with_abort` + `resolve_harness_agent` pour
//!   instancier le `%pilote%` embarqué (jamais persisté : `save_session`
//!   interdit en mode DEV) ;
//! - boucle Phase 4 (`next_pending_task` / `mark_task_done` /
//!   `commit_task_if_dirty` / `escalation_action` / `record_blocked`) ;
//! - menu de clôture Phase 5 (`verdict_options` / `apply_close_action` /
//!   `merge_penpen_into_base` / `delete_penpen_branch` / `archive_blackboard`) ;
//! - alimentation de `enqueue_pending_message` depuis le REPL quand une
//!   exécution est en cours.
//!
//! Aucune fonction de ce module ne persiste le mode DEV ni de session disque.

use crate::config::{harness_role, resolve_harness_agent, GlobalConfig, WorkingMode};
use crate::client::{Model, ModelType};
use crate::harness::{project_harness_dir, timestamp};
use crate::harness_close::{
    apply_close_action, blackboard_root_is_empty, close_action_label, current_review_verdict,
    verdict_options, CloseAction, CloseOutcome,
};
use crate::harness_delegate::{eval_delegate_tool, run_subagent_session_with_abort};
use crate::harness_state::Phase;
use std::path::Path;
use crate::harness_phases::{
    all_tasks_done, commit_task_if_dirty, escalation_action,
    mark_task_done, next_pending_task, plan_has_no_blocked_marker, read_blackboard_file,
    Escalation,
};
use crate::harness_routing::{
    blocked_count, enqueue_pending_message, execution_in_progress, is_aborted, pending_count,
    record_blocked, reset_blocked, route_free_message, set_execution_in_progress,
};
use crate::utils::{dimmed_text, select_menu, AbortSignal};

use anyhow::{bail, Result};
use serde_json::json;

/// Démarre une vraie session RAM pilote pour `pilot` (`%role%`) avec le
/// message `kickoff` injecté comme premier message utilisateur.
///
/// Le pilote est instancié via `resolve_harness_agent` (surcharge utilisateur
/// prioritaire, sinon assets embarqués). La session est 100 % RAM : aucune
/// persistance disque (`save_session` reste interdit en mode DEV).
pub async fn start_pilot_session(
    config: &GlobalConfig,
    abort_signal: AbortSignal,
    pilot: &str,
    kickoff: &str,
) -> Result<()> {
    run_pilot_message(config, abort_signal, pilot, kickoff).await
}

/// Envoie un message libre au pilote de la phase courante (étape 31) et
/// démarre sa session RAM.
pub async fn route_and_run_free_message(
    config: &GlobalConfig,
    abort_signal: AbortSignal,
    message: &str,
) -> Result<()> {
    let (pilot, message) = route_free_message(config, message)?;
    println!(
        "{}",
        dimmed_text(&format!(">> [DEV] message routé vers {pilot}"))
    );
    run_pilot_message(config, abort_signal, &pilot, &message).await
}

/// Session RAM du pilote : résolution de l'agent embarqué, boucle LLM avec
/// `AbortSignal`, usage remonté via `record_subagent_usage` (RAM only).
#[async_recursion::async_recursion]
async fn run_pilot_message(
    config: &GlobalConfig,
    abort_signal: AbortSignal,
    pilot: &str,
    message: &str,
) -> Result<()> {
    // Étape 43 : le pilote démarre en parallèle du rôle courant éventuel
    // (ex. `default` via prelude) — état role+agent simultané interdit en DEV :
    // on vide le rôle avant chaque démarrage de pilote (sans guard_empty, la
    // session pilote est 100 % RAM).
    crate::harness::clear_role_for_dev(config);
    let role = harness_role(pilot)
        .ok_or_else(|| anyhow::anyhow!("Nom de pilote harnais invalide `{pilot}`"))?;
    let (source, _card, _messages) = resolve_harness_agent(pilot)
        .ok_or_else(|| anyhow::anyhow!("Agent harnais `{pilot}` introuvable (ni surcharge ni embarqué)"))?;
    println!(
        "{}",
        dimmed_text(&format!(">> pilote {pilot} résolu ({source:?}) — session 100 % RAM"))
    );
    set_execution_in_progress(true);
    let result = run_subagent_session_with_abort(config, role, message, 16, Some(abort_signal.clone())).await;
    set_execution_in_progress(false);
    let (text, in_tok, cached_tok, out_tok) = result?;
    let cost = {
        let cfg = config.read();
        let model = Model::retrieve_model(&cfg, cfg.dev_model_id(), ModelType::Chat)?;
        model.calculate_cost(in_tok, cached_tok, out_tok).unwrap_or(0.0)
    };
    config
        .write()
        .record_subagent_usage(in_tok, cached_tok, out_tok, cost);
    config.write().record_harness_usage(in_tok, out_tok, cost);
    if !text.is_empty() {
        println!("{text}");
    }
    let (total_in, total_cached, total_out) = {
        let cfg = config.read();
        cfg.session
            .as_ref()
            .map(|s| s.subagent_usage_tokens())
            .unwrap_or((in_tok, cached_tok, out_tok))
    };
    let total_cost = {
        let cfg = config.read();
        cfg.session.as_ref().map(|s| s.subagent_cost()).unwrap_or(cost)
    };
    println!(
        "{}",
        dimmed_text(&format!(
            "(usage sous-agents: in={total_in} cached={total_cached} out={total_out} cost=${total_cost:.6})"
        ))
    );
    // C41 : prompt « Passer à la phase suivante ? » si la phase est terminée.
    maybe_prompt_next_phase(config, abort_signal).await?;
    Ok(())
}

/// C37 : plus aucune transition automatique entre phases — fonction
/// supprimée. L'avancement se fait manuellement via `:next` (ou les
/// commandes de phase explicites).

/// Boucle Phase 4 (étape 36) : enchaîne les tâches `[ ] T-x` via
/// `dispatch_dev`, commit auto + coche `[x]` en cas de succès, protocole
/// d'escalade BLOCKED #1/#2/#3 (compteur purement RAM, Q7).
pub async fn run_phase4_loop(config: &GlobalConfig, abort_signal: AbortSignal) -> Result<()> {
    // C22 : la boucle Phase 4 s'exécute sous le pilote %lead% (les appels
    // `:exec`/run_oracle doivent passer la barrière d'autorisation).
    crate::harness::set_dev_pilot(config, "%lead%");
    let dir = project_harness_dir()?;
    loop {
        if is_aborted(&abort_signal) {
            println!("(boucle Phase 4 interrompue — CTRL+C)");
            break;
        }
        let plan_body = read_blackboard_file(&dir, "plan.md")?;
        assert!(
            plan_has_no_blocked_marker(&plan_body),
            "plan.md ne doit jamais contenir de marqueur BLOCKED (Q7)"
        );
        let Some(task) = next_pending_task(&plan_body) else {
            println!("✓ Toutes les tâches du plan sont cochées.");
            break;
        };
        println!("→ tâche {} : {}", task.id, task.title);
        let args = json!({"task_id": task.id, "instructions": task.title});
        let result = eval_delegate_tool(config, "dispatch_dev", &args, Some(abort_signal.clone())).await?;
        let response = result
            .and_then(|v| v.get("response").and_then(|r| r.as_str()).map(|s| s.to_string()))
            .unwrap_or_default();
        if response.contains("BLOCKED") {
            let n = record_blocked(&task.id);
            println!("✗ tâche {} BLOCKED #{n} (compteur RAM: {})", task.id, blocked_count(&task.id));
            match escalation_action(n) {
                Escalation::ConsultExplorer => {
                    let q = json!({"question": format!("La tâche {} est bloquée (BLOCKED #{n}). Où chercher dans le dépôt ?", task.id)});
                    eval_delegate_tool(config, "ask_explorer", &q, Some(abort_signal.clone())).await?;
                }
                Escalation::ConsultArchitect => {
                    let q = json!({"question": format!("La tâche {} est bloquée (BLOCKED #{n}). Quelle approche alternative ?", task.id)});
                    eval_delegate_tool(config, "ask_architect", &q, Some(abort_signal.clone())).await?;
                }
                Escalation::Interrupt => {
                    println!("✗ BLOCKED #3 : interruption de la boucle, reprise manuelle nécessaire.");
                    break;
                }
            }
        } else {
            commit_task_if_dirty(&task)?;
            mark_task_done(&dir, &task.id)?;
            reset_blocked(&task.id);
            println!("✓ tâche {} terminée et cochée.", task.id);
        }
    }
    // C37 : plus de transition automatique après la boucle Phase 4 —
    // l'avancement vers la Phase 5 se fait manuellement (`:next` / `:review`).
    let _ = all_tasks_done(&read_blackboard_file(&dir, "plan.md")?);
    Ok(())
}

/// Menu de clôture Phase 5 (étape 37) : liste de sélection à 3 options selon
/// le verdict de `review.md`, puis application de l'action choisie.
/// C38 : exposé pour `:next` en Phase 5 (review rendue).
pub async fn close_pipeline_menu(config: &GlobalConfig) -> Result<()> {
    let dir = project_harness_dir()?;
    let verdict = current_review_verdict(&dir)?;
    let actions: Vec<CloseAction> = verdict_options(verdict);
    if actions.is_empty() {
        bail!("Verdict review inattendu : {}", verdict.as_str());
    }
    let labels: Vec<String> = actions.iter().map(|a| close_action_label(*a).to_string()).collect();
    let title = format!("Verdict review : {} — action de clôture :", verdict.as_str());
    match select_menu(&title, labels) {
        Some(i) => {
            let action = actions[i];
            match apply_close_action(&dir, action)? {
                CloseOutcome::MergedAndArchived { archive } => {
                    println!("✓ `penpen` mergé dans la branche d'origine, blackboard archivé dans `{}`.", archive.display());
                }
                CloseOutcome::BackToPhase1 => {
                    println!("✓ Retour en Phase 1 (:specs), `review.md` conservé.");
                }
                CloseOutcome::AbandonedAndArchived { archive } => {
                    println!("✓ Branche `penpen` supprimée, blackboard archivé dans `{}`.", archive.display());
                }
            }
            if matches!(action, CloseAction::MergeAndClose | CloseAction::Abandon) {
                if blackboard_root_is_empty(&dir) {
                    println!("(racine du blackboard vide après archivage)");
                }
                config.write().set_working_mode(WorkingMode::Repl)?;
                println!("✓ Retour en mode CHAT.");
            }
        }
        None => println!("(clôture annulée — reprise manuelle depuis le blackboard)"),
    }
    Ok(())
}

/// C38 : vérifie que la phase courante est terminée ; retourne `Ok(None)` si
/// oui, `Ok(Some(msg))` avec le message explicite du manquant sinon.
///
/// - P1 : `specs.md` LOCKED ; P2 : audit GO + gate APPROVED ;
/// - P3 : `plan.md` APPROVED ; P4 : toutes les tâches cochées ;
/// - P5 : review rendue (verdict != PENDING) ; fin de pipeline : toujours OK.
pub fn phase_completion_blocker(dir: &Path) -> Result<Option<String>> {
    use crate::harness_state::{audit_state, current_phase, simple_state, spec_state, Gate, Status, Verdict};
    let phase = current_phase(dir)?;
    match phase {
        Phase::EndOfPipeline => Ok(None),
        Phase::Phase1Spec => {
            let s = spec_state(dir)?.status.unwrap_or(Status::Draft);
            if s == Status::Locked {
                Ok(None)
            } else {
                Ok(Some("Phase 1 non terminée : `specs.md` doit être LOCKED (status courant : DRAFT)".to_string()))
            }
        }
        Phase::Phase2Audit => {
            let a = audit_state(dir)?;
            let v = a.verdict.unwrap_or(Verdict::Pending);
            let g = a.gate.unwrap_or(Gate::Pending);
            if v == Verdict::Go && g == Gate::Approved {
                Ok(None)
            } else {
                Ok(Some(format!(
                    "Phase 2 non terminée : `audit.md` doit être verdict GO + gate APPROVED (courant : verdict {}, gate {})",
                    v.as_str(),
                    g.as_str()
                )))
            }
        }
        Phase::Phase3Plan => {
            let s = simple_state(dir, "plan.md")?.status.unwrap_or(Status::Draft);
            if s == Status::Approved {
                Ok(None)
            } else {
                Ok(Some(format!(
                    "Phase 3 non terminée : `plan.md` doit être APPROVED (status courant : {})",
                    s.as_str()
                )))
            }
        }
        Phase::Phase4Exec => {
            let body = read_blackboard_file(dir, "plan.md")?;
            if all_tasks_done(&body) {
                Ok(None)
            } else {
                Ok(Some("Phase 4 non terminée : toutes les tâches de `plan.md` doivent être cochées `[x]`".to_string()))
            }
        }
        Phase::Phase5Review => {
            let v = simple_state(dir, "review.md")?.verdict.unwrap_or(Verdict::Pending);
            if v != Verdict::Pending {
                Ok(None)
            } else {
                Ok(Some("Phase 5 non terminée : `review.md` doit avoir un verdict (APPROVED ou CHANGES_REQUESTED)".to_string()))
            }
        }
    }
}

/// C38 : commande `:next` — avance d'une phase 1→2→3→4→5→clôture, bloquée si
/// la phase courante n'est pas terminée (message explicite du manquant).
#[async_recursion::async_recursion]
pub async fn next_phase(config: &GlobalConfig, abort_signal: AbortSignal) -> Result<()> {
    use crate::harness_state::current_phase;
    let dir = project_harness_dir()?;
    let phase = current_phase(&dir)?;
    if let Some(missing) = phase_completion_blocker(&dir)? {
        println!("✗ `:next` bloqué — {missing}");
        return Ok(());
    }
    let next = match phase {
        Phase::Phase1Spec => "audit",
        Phase::Phase2Audit => "plan",
        Phase::Phase3Plan => "exec",
        Phase::Phase4Exec => "review",
        Phase::Phase5Review | Phase::EndOfPipeline => {
            println!("→ Phase 5 terminée — menu de clôture :");
            close_pipeline_menu(config).await?;
            return Ok(());
        }
    };
    println!("→ `:next` : passage à la phase `{next}`");
    crate::harness::apply_phase_command(next)?;
    crate::harness_routing::purge_ram(config)?;
    crate::harness_routing::set_next_prompted(false);
    let start = crate::harness_phases::start_phase_pilot(next)?;
    crate::harness::set_dev_pilot(config, start.pilot);
    if next == "exec" {
        run_phase4_loop(config, abort_signal.clone()).await?;
    } else {
        start_pilot_session(config, abort_signal.clone(), start.pilot, start.kickoff).await?;
    }
    Ok(())
}

/// C41 : après un retour de session pilote, si la phase courante est
/// terminée, demande une seule fois (flag RAM) « Passer à la phase suivante ? ».
#[async_recursion::async_recursion]
pub async fn maybe_prompt_next_phase(config: &GlobalConfig, abort_signal: AbortSignal) -> Result<()> {
    use crate::harness_routing::{next_prompted, set_next_prompted};
    if next_prompted() {
        return Ok(());
    }
    let dir = project_harness_dir()?;
    if phase_completion_blocker(&dir)?.is_some() {
        return Ok(());
    }
    set_next_prompted(true);
    match crate::utils::confirm("Passer à la phase suivante ?", true) {
        Some(true) => {
            next_phase(config, abort_signal).await?;
        }
        _ => {
            println!("(on reste dans la phase courante — `:next` pour avancer manuellement)");
        }
    }
    Ok(())
}

/// Enregistre un message saisi pendant une exécution en cours (étape 32) :
/// alimenté depuis le REPL quand `execution_in_progress()` est vrai.
pub fn queue_message_while_running(line: &str) -> bool {
    if execution_in_progress() {
        enqueue_pending_message(line);
        println!(
            "(message mis en file d'attente — {} message(s) en attente)",
            pending_count()
        );
        true
    } else {
        false
    }
}

/// Timestamp d'archive — API volontaire pour tests unitaires.
#[allow(dead_code)]
pub fn archive_timestamp() -> String {
    timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_message_only_when_running() {
        set_execution_in_progress(false);
        assert!(!queue_message_while_running("hello"));
        set_execution_in_progress(true);
        assert!(queue_message_while_running("hello"));
        set_execution_in_progress(false);
        // Nettoyage de la file d'attente globale.
        let _ = crate::harness_routing::drain_pending_messages();
    }

    #[test]
    fn archive_timestamp_is_compact() {
        let ts = archive_timestamp();
        assert_eq!(ts.len(), 19);
    }

    // --- C37/C38 : phase_completion_blocker ---

    fn tmp_bb(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-repl-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Helper : blackboard minimal avec state.yaml explicite (évite la
    /// migration legacy qui réécrit state.yaml quand il est absent).
    fn seed_state(dir: &std::path::Path, yaml: &str) {
        std::fs::write(dir.join("state.yaml"), yaml).unwrap();
    }

    #[test]
    fn c38_blocker_phase1_requires_specs_locked() {
        let dir = tmp_bb("p1");
        seed_state(&dir, "specs:\n  status: DRAFT\n  base_branch: main\n");
        // Phase 1 courante : blocker tant que specs DRAFT.
        assert_eq!(crate::harness_state::current_phase(&dir).unwrap(), Phase::Phase1Spec);
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness_state::update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        // Phase déduite = Phase 2 (audit PENDING) -> le blocker porte sur la
        // Phase 2, pas la Phase 1 : on teste le critère P1 directement.
        let s = crate::harness_state::spec_state(&dir).unwrap().status;
        assert_eq!(s, Some(crate::harness_state::Status::Locked));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c38_blocker_phase2_requires_go_and_approved() {
        let dir = tmp_bb("p2");
        seed_state(&dir, "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: PENDING\n  gate: PENDING\n");
        assert_eq!(crate::harness_state::current_phase(&dir).unwrap(), Phase::Phase2Audit);
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness_state::update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        // Phase déduite = Phase 3 -> blocker P3 (plan DRAFT), pas P2.
        let a = crate::harness_state::audit_state(&dir).unwrap();
        assert_eq!(a.verdict, Some(crate::harness_state::Verdict::Go));
        assert_eq!(a.gate, Some(crate::harness_state::Gate::Approved));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c38_blocker_phase3_requires_plan_approved() {
        let dir = tmp_bb("p3");
        seed_state(&dir, "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nplan:\n  status: DRAFT\n");
        assert_eq!(crate::harness_state::current_phase(&dir).unwrap(), Phase::Phase3Plan);
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        std::fs::write(dir.join("plan.md"), "- [ ] T-1 : t\n").unwrap();
        crate::harness_state::update_state_typed(&dir, "plan.md", &[("status", "APPROVED")]).unwrap();
        // Phase déduite = Phase 4 -> blocker P4 (tâche non cochée).
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c38_blocker_phase4_requires_all_tasks_done() {
        let dir = tmp_bb("p4");
        seed_state(&dir, "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nplan:\n  status: APPROVED\n");
        std::fs::write(dir.join("plan.md"), "- [ ] T-1 : t\n").unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        std::fs::write(dir.join("plan.md"), "- [x] T-1 : t\n").unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c38_blocker_phase5_and_end_of_pipeline() {
        let dir = tmp_bb("p5");
        seed_state(&dir, "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nplan:\n  status: APPROVED\nreview:\n  verdict: PENDING\n");
        std::fs::write(dir.join("plan.md"), "- [x] T-1 : t\n").unwrap();
        // Phase 4 (table de vérité) tant que review PENDING -> tâches cochées = OK.
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        crate::harness_state::update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")]).unwrap();
        // Fin de pipeline -> plus de blocker.
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c41_next_prompted_flag_roundtrip() {
        crate::harness_routing::set_next_prompted(false);
        assert!(!crate::harness_routing::next_prompted());
        crate::harness_routing::set_next_prompted(true);
        assert!(crate::harness_routing::next_prompted());
        crate::harness_routing::set_next_prompted(false);
    }
}
