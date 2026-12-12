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
use crate::chat::{AppContext, internal_agent_role};
use crate::client::{Message, MessageContent, MessageRole, Model, ModelType};
use crate::config::WorkingMode;
use crate::harness::agents::resolve_harness_agent;
use crate::harness::close::{
    CloseAction, CloseOutcome, apply_close_action, blackboard_root_is_empty, close_action_label,
    current_review_verdict, verdict_options,
};
use crate::harness::delegate::{eval_delegate_tool, run_subagent_session_inner};
use crate::harness::dev_state::{dev_state, dev_state_mut};
use crate::harness::phases::{Escalation, commit_task_if_dirty, escalation_action};
use crate::harness::pilot_session::{load_pilot_session, save_pilot_session};
use crate::harness::routing::{
    blocked_count, enqueue_pending_message, execution_in_progress, is_aborted, pending_count,
    record_blocked, reset_blocked, route_free_message, set_execution_in_progress,
};
use crate::harness::state::{Phase, Verdict};
use crate::harness::{project_harness_dir, timestamp};
use crate::utils::{AbortSignal, dimmed_text, select_menu};

use anyhow::{Result, bail};
use crossterm::cursor;
use serde_json::json;

use std::path::Path;

/// Pilote à activer après la resynchronisation C67 de `run_pilot_message`.
///
/// Retourne `None` en fin de pipeline (Q6) : aucun pilote de phase antérieure
/// ne doit être réactivé après `finish_review APPROVED`, afin que
/// `current_phase_with_pilot` continue de retourner `EndOfPipeline` et que le
/// menu de clôture soit proposé.
pub fn pilot_after_phase_sync(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::EndOfPipeline => None,
        other => Some(crate::harness::routing::route_target_pilot(other)),
    }
}

/// Démarre une vraie session RAM pilote pour `pilot` (`%role%`) avec le
/// message `kickoff` injecté comme premier message utilisateur.
///
/// Le pilote est instancié via `resolve_harness_agent` (surcharge utilisateur
/// prioritaire, sinon assets embarqués). La session est 100 % RAM : aucune
/// persistance disque (`save_session` reste interdit en mode DEV).
pub async fn start_pilot_session(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    kickoff: &str,
) -> Result<()> {
    // Ne pas relancer un pilote dont les fichiers n'ont pas changé : on
    // compare les checksums actuels avec `last_pilot_checksums`.
    if let Ok(dir) = project_harness_dir() {
        let phase_name = match pilot {
            "%specifier%" => "specs",
            "%auditor%" => "audit",
            "%planner%" => "plan",
            "%lead%" => "exec",
            "%reviewer%" => "review",
            _ => "",
        };
        if !phase_name.is_empty() {
            let current = crate::harness::state::current_pilot_checksums(&dir, phase_name);
            let state = crate::harness::state::load_state(&dir)?;
            if let Some(last) = state.last_pilot_checksums.as_ref() {
                let same = current.iter().all(|(k, v)| last.get(k) == Some(v))
                    && last.keys().all(|k| current.contains_key(k));
                if same && !current.is_empty() {
                    println!(
                        "→ phase reprise, fichiers inchangés — on reste sur le pilote {pilot}."
                    );
                    return Ok(());
                }
            }
            // Met à jour last_pilot_checksums pour le prochain lancement.
            let mut state = state;
            state.last_pilot_checksums = Some(current);
            let _ = crate::harness::state::save_state(&dir, &state);
        }
    }
    run_pilot_message(config, abort_signal, pilot, kickoff, true).await
}

/// Envoie un message libre au pilote de la phase courante (étape 31) et
/// démarre sa session RAM.
pub async fn route_and_run_free_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    message: &str,
) -> Result<()> {
    let (pilot, message) = route_free_message(config, message)?;
    println!(
        "{}",
        dimmed_text(&format!(">> [DEV] message routé vers {pilot}"))
    );
    run_pilot_message(config, abort_signal, &pilot, &message, false).await
}

/// Session RAM du pilote : résolution de l'agent embarqué, boucle LLM avec
/// `AbortSignal`, usage remonté via `record_subagent_usage` (RAM only).
#[async_recursion::async_recursion]
async fn run_pilot_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    message: &str,
    is_kickoff: bool,
) -> Result<()> {
    // Étape 43 : le pilote démarre en parallèle du rôle courant éventuel
    // (ex. `default` via prelude) — état role+agent simultané interdit en DEV :
    // on vide le rôle avant chaque démarrage de pilote (sans guard_empty, la
    // session pilote est 100 % RAM).
    crate::harness::clear_role_for_dev(config);
    let role = internal_agent_role(pilot)
        .ok_or_else(|| anyhow::anyhow!("Nom de pilote harnais invalide `{pilot}`"))?;
    // P6 : surcharge `agents/%role%/config.yaml` (model + température + top_p).
    crate::harness::load_pilot_agent_override(config, pilot);
    let (source, _card, _messages) = resolve_harness_agent(pilot).ok_or_else(|| {
        anyhow::anyhow!("Agent harnais `{pilot}` introuvable (ni surcharge ni embarqué)")
    })?;
    println!(
        "{}",
        dimmed_text(&format!(
            ">> pilote {pilot} résolu ({source:?}) — session 100 % RAM"
        ))
    );
    // Ligne vide inconditionnelle : garantit la séparation avec le bloc
    // suivant (ex. `<think>`) même si le curseur n'est pas en colonne 0.
    println!();
    set_execution_in_progress(true);
    // C58 : pilot_start. C63 : détail uniforme "début pilote %x%".
    crate::harness::activity::log_event(
        &config.settings.harness,
        role,
        "pilot_start",
        "",
        &format!("début pilote {pilot}"),
        "",
        0,
        0,
        0,
        0.0,
    );
    // Étape 4 : session persistante par phase. Au premier tour, on tente de
    // recharger la session disque (reprise après fermeture de PenPen) ; à
    // défaut, on crée une session neuve (jamais écrite dans `sessions/`,
    // `save_session` forcé à false — Q12) avec le system prompt du rôle.
    let phase_name = match pilot {
        "%specifier%" => "specs",
        "%auditor%" => "audit",
        "%planner%" => "plan",
        "%lead%" => "exec",
        "%reviewer%" => "review",
        _ => "",
    };
    let harness_dir = project_harness_dir().ok();
    let is_new_session = dev_state(&config.conversation.read())
        .pilot_session
        .is_none();
    if is_new_session {
        let loaded = harness_dir
            .as_ref()
            .filter(|_| !phase_name.is_empty())
            .and_then(|dir| load_pilot_session(dir, phase_name));
        let mut session = loaded.unwrap_or_default();
        session.set_save_session(Some(false));
        if session.messages_mut().is_empty() {
            let system_prompt = crate::harness::delegate::build_subagent_system_prompt(role)?;
            session.push_message(Message::new(
                MessageRole::System,
                MessageContent::Text(system_prompt),
            ));
        }
        dev_state_mut(&mut config.conversation.write()).pilot_session = Some(session);
    }
    // Le kickoff n'est injecté que si la session est neuve (pas de reprise
    // après fermeture de PenPen : le contexte est déjà dans la session).
    let inject_message = !is_kickoff || is_new_session;
    // CTRL+C : interruption de l'agent courant sans quitter — on annule la
    // requête en cours, on rend la main au pilote de phase.
    let result = {
        let user_msg = Message::new(MessageRole::User, MessageContent::Text(message.to_string()));
        let result = tokio::select! {
            biased;
            _ = tokio::signal::ctrl_c() => {
                abort_signal.set_ctrlc();
                println!("⏸ interrompu — retour au pilote");
                Err(anyhow::anyhow!("interrompu (CTRL+C)"))
            }
            ret = async {
                let mut session = dev_state_mut(&mut config.conversation.write()).pilot_session.take().unwrap_or_default();
                if inject_message {
                    session.push_message(user_msg);
                }
                let max_rounds = config.settings.harness.read().max_rounds;
                let ret = run_subagent_session_inner(
                    config,
                    role,
                    session.messages_mut(),
                    max_rounds,
                    Some(abort_signal.clone()),
                )
                .await;
                dev_state_mut(&mut config.conversation.write()).pilot_session = Some(session);
                ret
            } => ret,
        };
        // Pousse la réponse assistant finale dans la session persistante.
        if let Ok((text, _, _, _, _)) = &result
            && !text.is_empty()
            && let Some(session) = dev_state_mut(&mut config.conversation.write())
                .pilot_session
                .as_mut()
        {
            session.push_message(Message::new(
                MessageRole::Assistant,
                MessageContent::Text(text.clone()),
            ));
        }
        // Persiste la session de phase (best-effort).
        if let (Some(dir), Some(session)) = (
            harness_dir.as_ref(),
            dev_state(&config.conversation.read())
                .pilot_session
                .as_ref(),
        ) && !phase_name.is_empty()
        {
            let _ = save_pilot_session(dir, phase_name, session);
        }
        result
    };
    set_execution_in_progress(false);
    // C58 : pilot_end (même en cas d'erreur, best-effort). C63 : détail
    // uniforme "fin pilote %x%" ; en cas d'interruption CTRL+C, on loggue
    // un événement distinct `interrupted` à la place de `pilot_end`.
    if result.is_err() && abort_signal.aborted_ctrlc() {
        crate::harness::activity::log_event(
            &config.settings.harness,
            role,
            "interrupted",
            "",
            "CTRL+C",
            "",
            0,
            0,
            0,
            0.0,
        );
    } else {
        crate::harness::activity::log_event(
            &config.settings.harness,
            role,
            "pilot_end",
            "",
            &format!("fin pilote {pilot}"),
            "",
            0,
            0,
            0,
            0.0,
        );
    }
    let (text, in_tok, cached_tok, out_tok, _new_messages) = result?;
    // C67 : resynchronise `dev_pilot` avec la phase courante déduite du
    // blackboard (ex. `:exec` pousse Phase 4 -> le prompt redevient
    // `[DEV/%lead%]` même si la session lancée était celle du `%planner%`).
    // Phase 3 -> Phase 4 est manuelle : après `finish_backlog` sans lancement
    // explicite de la Phase 4, `current_phase` reste Phase3Plan et le pilote
    // reste `%planner%` (pas de passage automatique à `%lead%`).
    // En fin de pipeline (Q6), aucun pilote de phase antérieure n'est
    // réactivé : on garde le pilote courant (`%reviewer%`) pour que
    // `current_phase_with_pilot` continue de retourner EndOfPipeline et que
    // le menu de clôture soit proposé.
    if let Ok(dir) = project_harness_dir()
        && let Ok(phase) = crate::harness::state::current_phase(&dir)
        && let Some(pilot) = pilot_after_phase_sync(phase)
    {
        crate::harness::set_dev_pilot(config, pilot);
    }
    let cost = {
        let cfg = config.conversation.read();
        // P6 : coût calculé sur le modèle réellement utilisé (surcharge agent
        // du pilote actif si présente, sinon dev_model).
        let model_id = dev_state(&cfg)
            .pilot_model
            .clone()
            .unwrap_or_else(|| cfg.dev_model_id().to_string());
        let model =
            Model::retrieve_model(&cfg.settings.providers.read(), &model_id, ModelType::Chat)?;
        model
            .calculate_cost(in_tok, cached_tok, out_tok)
            .unwrap_or(0.0)
    };
    // C54 : point d'alimentation unique — seul `record_harness_usage_full`
    // alimente `harness_usage` (le double comptage via
    // `record_subagent_usage`, qui alimente déjà harness_usage en mode DEV,
    // est supprimé ; la session pilote étant 100 % RAM, `session` est None
    // en DEV et `record_subagent_usage` n'y alimentait que harness_usage).
    dev_state_mut(&mut config.conversation.write())
        .usage
        .add(in_tok, cached_tok, out_tok, cost);
    // C65 : en mode stream, `render_stream` a déjà affiché le texte en live
    // (via `subagent_chat_completions`) — ne pas le réafficher en bloc.
    if !text.is_empty() && !config.settings.run.read().stream {
        println!("{text}");
    }
    // Source unique de l'usage : `harness_usage` (total cumulé), jamais
    // `session.subagent_usage_tokens()` qui retombe sur le dernier appel
    // quand la session est None (session pilote 100 % RAM).
    let (total_in, total_cached, total_out, total_cost) = {
        let cfg = config.conversation.read();
        let u = &dev_state(&cfg).usage;
        (u.input_tokens, u.cached_tokens, u.output_tokens, u.cost_usd)
    };
    // Toujours à la ligne : si le curseur n'est pas en colonne 0 (texte
    // streamé sans retour chariot final), on force un retour à la ligne.
    if let Ok((col, _)) = cursor::position()
        && col != 0
    {
        println!();
    }
    println!(
        "{}",
        dimmed_text(&format!(
            "(usage cumulé total: in={total_in} cached={total_cached} out={total_out} cost=${total_cost:.6})"
        ))
    );
    // C41 : prompt « Passer à la phase suivante ? » si la phase est terminée.
    maybe_prompt_next_phase(config, abort_signal).await?;
    Ok(())
}

// C37 : plus aucune transition automatique entre phases — fonction
// supprimée. L'avancement se fait manuellement via `:next` (ou les
// commandes de phase explicites).

/// Boucle Phase 4 (étape 36) : enchaîne les tâches `[ ] T-x` via
/// `dispatch_dev`, commit auto + coche `[x]` en cas de succès, protocole
/// d'escalade BLOCKED #1/#2/#3 (compteur purement RAM, Q7).
pub async fn run_phase4_loop(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    // C22 : la boucle Phase 4 s'exécute sous le pilote %lead% (les appels
    // `:exec`/run_oracle doivent passer la barrière d'autorisation).
    crate::harness::set_dev_pilot(config, "%lead%");
    let dir = project_harness_dir()?;
    // C79 : on vide le buffer explorations/ à chaque changement de tâche active.
    let mut current_task: Option<String> = None;
    loop {
        if is_aborted(&abort_signal) {
            println!("(boucle Phase 4 interrompue — CTRL+C)");
            break;
        }
        // C57b : les tâches vivent dans `backlog.yaml`.
        let Some(task) = crate::harness::backlog::next_pending_task(&dir)? else {
            println!("✓ Toutes les tâches du backlog sont cochées.");
            break;
        };
        println!("→ tâche {} : {}", task.id, task.title);
        // C79 : changement de tâche active en Phase 4 -> explorations/ vidé.
        if current_task.as_deref() != Some(task.id.as_str()) {
            crate::harness::blackboard::clear_explorations(&dir);
            current_task = Some(task.id.clone());
        }
        // C57e2 : seul le `task_id` est passé ; le contexte est construit par
        // le harnais depuis `backlog.yaml`.
        let args = json!({"task_id": task.id});
        let result =
            eval_delegate_tool(config, "dispatch_dev", &args, Some(abort_signal.clone())).await?;
        let response = result
            .and_then(|v| {
                v.get("response")
                    .and_then(|r| r.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_default();
        if response.contains("BLOCKED") {
            let n = record_blocked(&task.id);
            println!(
                "✗ tâche {} BLOCKED #{n} (compteur RAM: {})",
                task.id,
                blocked_count(&task.id)
            );
            match escalation_action(n) {
                Escalation::ConsultExplorer => {
                    let q = json!({"question": format!("La tâche {} est bloquée (BLOCKED #{n}). Où chercher dans le dépôt ?", task.id)});
                    eval_delegate_tool(config, "ask_explorer", &q, Some(abort_signal.clone()))
                        .await?;
                }
                Escalation::ConsultArchitect => {
                    let q = json!({"question": format!("La tâche {} est bloquée (BLOCKED #{n}). Quelle approche alternative ?", task.id)});
                    eval_delegate_tool(config, "dispatch_backlogger", &q, Some(abort_signal.clone()))
                        .await?;
                }
                Escalation::Interrupt => {
                    // C69 : escalade vers l'utilisateur AVANT le break — le
                    // lead peut avoir rapporté BLOCKED sans appeler
                    // escalate_user, la boucle harnais fait l'escalade elle-même.
                    let message = format!("Tâche {} bloquée après 3 échecs (BLOCKED #3).", task.id);
                    let question = format!(
                        "Diagnostic : la tâche {} ne peut pas aboutir via dispatch_dev. Que faire ? (reprise manuelle, modification du backlog, abandon...)",
                        task.id
                    );
                    let _ = tokio::task::spawn_blocking(move || {
                        use crate::harness::control::UserPrompter;
                        let mut prompter = crate::harness::control::ReplPrompter;
                        let _ = prompter.prompt(&format!("{message}\n{question}"));
                    })
                    .await;
                    println!(
                        "✗ BLOCKED #3 : interruption de la boucle, reprise manuelle nécessaire."
                    );
                    break;
                }
            }
        } else {
            let plan_task = crate::harness::phases::PlanTask {
                id: task.id.clone(),
                title: task.title.clone(),
                done: true,
            };
            commit_task_if_dirty(&plan_task, &task.title)?;
            crate::harness::backlog::mark_task_done(&dir, &task.id)?;
            reset_blocked(&task.id);
            println!("✓ tâche {} terminée et cochée.", task.id);
        }
    }
    // C37 : plus de transition automatique après la boucle Phase 4 —
    // l'avancement vers la Phase 5 se fait manuellement (`:next` / `:review`).
    let _ = crate::harness::backlog::all_tasks_done(&dir)?;
    Ok(())
}

/// Menu de clôture Phase 5 (étape 37) : liste de sélection à 3 options selon
/// le verdict de `review.md`, puis application de l'action choisie.
/// C38 : exposé pour `:next` en Phase 5 (review rendue).
pub async fn close_pipeline_menu(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    let verdict = current_review_verdict(&dir)?;
    let actions: Vec<CloseAction> = verdict_options(verdict);
    if actions.is_empty() {
        bail!("Verdict review inattendu : {}", verdict.as_str());
    }
    let labels: Vec<String> = actions
        .iter()
        .map(|a| close_action_label(*a).to_string())
        .collect();
    let title = format!(
        "Verdict review : {} — action de clôture :",
        verdict.as_str()
    );
    match select_menu(&title, labels) {
        Some(i) => {
            let action = actions[i];
            match apply_close_action(&dir, action)? {
                CloseOutcome::MergedAndArchived { archive } => {
                    println!(
                        "✓ `penpen` mergé dans la branche d'origine, blackboard archivé dans `{}`.",
                        archive.display()
                    );
                }
                CloseOutcome::BackToPhase1 => {
                    println!("✓ Retour en Phase 1 (:specs), `review.md` conservé.");
                }
                CloseOutcome::AbandonedAndArchived { archive } => {
                    println!(
                        "✓ Branche `penpen` supprimée, blackboard archivé dans `{}`.",
                        archive.display()
                    );
                }
            }
            if matches!(action, CloseAction::MergeAndClose | CloseAction::Abandon) {
                // C58 : événement `close` (avant archivage, le fichier existe encore).
                crate::harness::activity::log_event(
                    &config.settings.harness,
                    dev_state(&config.conversation.read())
                        .pilot
                        .as_deref()
                        .unwrap_or("")
                        .trim_matches('%'),
                    "close",
                    "",
                    &format!("clôture pipeline ({action:?})"),
                    "",
                    0,
                    0,
                    0,
                    0.0,
                );
                if blackboard_root_is_empty(&dir) {
                    println!("(racine du blackboard vide après archivage)");
                }
                config
                    .conversation
                    .write()
                    .set_working_mode(WorkingMode::Repl)?;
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
/// - P1 : `specs.md` LOCKED ; P2 : gate APPROVED (verdict indicatif) ;
/// - P3 (C87) : `backlog.yaml` APPROVED + `architecture: APPROVED` +
///   backlog non vide + `specs: LOCKED` + `gate: APPROVED` (jamais
///   `audit: APPROVED`) ;
/// - P4 : toutes les tâches cochées ;
/// - P5 : review rendue (verdict != PENDING) ; fin de pipeline : toujours OK.
// Wrapper conservé pour les tests unitaires (API volontaire).
#[allow(dead_code)]
pub fn phase_completion_blocker(dir: &Path) -> Result<Option<String>> {
    phase_completion_blocker_with_pilot(dir, None)
}

/// Variante avec pilote actif : la phase courante réelle est celle du pilote
/// si elle est antérieure à la phase déduite de `state.yaml` (point 5).
pub fn phase_completion_blocker_with_pilot(
    dir: &Path,
    dev_pilot: Option<&str>,
) -> Result<Option<String>> {
    use crate::harness::state::{
        Gate, Status, Verdict, audit_state, current_phase_with_pilot, simple_state, spec_state,
    };
    let phase = current_phase_with_pilot(dir, dev_pilot)?;
    match phase {
        Phase::EndOfPipeline => Ok(None),
        Phase::Phase1Spec => {
            let s = spec_state(dir)?.status.unwrap_or(Status::Draft);
            if s == Status::Locked {
                Ok(None)
            } else {
                Ok(Some(
                    "Phase 1 non terminée : `specs.md` doit être LOCKED (status courant : DRAFT)"
                        .to_string(),
                ))
            }
        }
        Phase::Phase2Audit => {
            // C66 : le gate est le vrai verrou de passage ; le verdict de
            // l'audit est indicatif et n'est pas requis.
            let a = audit_state(dir)?;
            let g = a.gate.unwrap_or(Gate::Pending);
            if g == Gate::Approved {
                Ok(None)
            } else {
                Ok(Some(format!(
                    "Phase 2 non terminée : `audit.md` doit être gate APPROVED (courant : gate {})",
                    g.as_str()
                )))
            }
        }
        Phase::Phase3Plan => {
            // C87 : Phase 3 terminée = chaîne complète posée par
            // `finish_backlog` : backlog APPROVED + architecture APPROVED +
            // backlog non vide + specs LOCKED + gate APPROVED (jamais
            // `audit: APPROVED`).
            let s = simple_state(dir, "backlog.yaml")?
                .status
                .unwrap_or(Status::Draft);
            let arch = crate::harness::control::architecture_approved(dir).unwrap_or(false);
            let has_tasks = dir.join("backlog.yaml").exists()
                && !crate::harness::backlog::load_backlog_no_migrate(dir)
                    .map(|t| t.is_empty())
                    .unwrap_or(true);
            let spec_locked = spec_state(dir)?.status == Some(Status::Locked);
            let gate_ok = audit_state(dir)?.gate == Some(Gate::Approved);
            if s == Status::Approved && arch && has_tasks && spec_locked && gate_ok {
                Ok(None)
            } else {
                let mut missing = Vec::new();
                if s != Status::Approved {
                    missing.push(format!(
                        "`backlog.yaml` APPROVED (courant : {})",
                        s.as_str()
                    ));
                }
                if !arch {
                    missing.push("`architecture: APPROVED` (finish_architecture)".to_string());
                }
                if !has_tasks {
                    missing.push("backlog non vide (add_task)".to_string());
                }
                if !spec_locked {
                    missing.push("`specs: LOCKED`".to_string());
                }
                if !gate_ok {
                    missing.push("`gate: APPROVED` (jamais `audit: APPROVED`)".to_string());
                }
                Ok(Some(format!(
                    "Phase 3 non terminée : {}",
                    missing.join(", ")
                )))
            }
        }
        Phase::Phase4Exec => {
            // C57b : les tâches sont dans `backlog.yaml`.
            if crate::harness::backlog::all_tasks_done(dir)? {
                Ok(None)
            } else {
                Ok(Some("Phase 4 non terminée : toutes les tâches de `backlog.yaml` doivent être `done`".to_string()))
            }
        }
        Phase::Phase5Review => {
            let v = simple_state(dir, "review.md")?
                .verdict
                .unwrap_or(Verdict::Pending);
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
pub async fn next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    use crate::harness::state::{current_phase_with_pilot, update_state_typed};
    let dir = project_harness_dir()?;
    // Intégrité du blackboard avant toute transition (point 3).
    let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
    for f in &tampered {
        println!("⚠ Blackboard modifié hors harnais : `{f}` — verrous réinitialisés.");
    }
    let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
    let phase = current_phase_with_pilot(&dir, dev_pilot.as_deref())?;
    if let Some(missing) = phase_completion_blocker_with_pilot(&dir, dev_pilot.as_deref())? {
        // Point 1+4 : `:next` unifié verrouiller + avancer (sauf P4 bloquant).
        if phase != Phase::Phase4Exec {
            let (file, lock, _next_name) = match phase {
                Phase::Phase1Spec => ("specs.md", "", "audit"),
                Phase::Phase2Audit => ("audit.md", "", "plan"),
                Phase::Phase3Plan => ("backlog.yaml", "", "exec"),
                _ => unreachable!(),
            };
            let next_phase_name = match phase {
                Phase::Phase1Spec => "Phase 2 (Audit)",
                Phase::Phase2Audit => "Phase 3 (Plan)",
                Phase::Phase3Plan => "Phase 4 (Exec)",
                _ => unreachable!(),
            };
            let lock_desc = if lock.is_empty() {
                String::new()
            } else {
                format!(" ({lock})")
            };
            // Phase 3 -> Phase 4 : prompt explicite de verrouillage du backlog.
            let prompt_label = match phase {
                Phase::Phase3Plan => {
                    "Verrouiller le backlog et passer à Phase 4 (Exec) ?".to_string()
                }
                _ => format!("Verrouiller {file}{lock_desc} et passer à {next_phase_name} ?"),
            };
            match crate::utils::confirm(&prompt_label, true) {
                Some(true) => {
                    match phase {
                        Phase::Phase1Spec => {
                            update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")])?;
                        }
                        Phase::Phase2Audit => {
                            // C66 : gate APPROVED seul suffit à valider le
                            // passage ; le verdict de l'audit reste indicatif.
                            update_state_typed(&dir, "audit.md", &[("gate", "APPROVED")])?;
                        }
                        Phase::Phase3Plan => {
                            update_state_typed(&dir, "backlog.yaml", &[("status", "APPROVED")])?;
                        }
                        _ => unreachable!(),
                    }
                    println!("✓ {file} verrouillé{lock_desc}.");
                }
                _ => {
                    println!("✗ `:next` bloqué — {missing}");
                    return Ok(());
                }
            }
        } else {
            println!("✗ `:next` bloqué — {missing}");
            return Ok(());
        }
    }
    let next = match phase {
        Phase::Phase1Spec => "audit",
        Phase::Phase2Audit => "plan",
        Phase::Phase3Plan => "exec",
        Phase::Phase4Exec => "review",
        Phase::Phase5Review | Phase::EndOfPipeline => {
            // C56 : en Phase 5, le verdict du review décide de la suite :
            // CHANGES_REQUESTED -> retour Phase 1 (specifier), jamais de
            // relance du reviewer ; APPROVED -> menu de clôture.
            if phase == Phase::Phase5Review {
                let verdict = crate::harness::close::current_review_verdict(&dir)?;
                if verdict == Verdict::ChangesRequested {
                    println!("→ verdict CHANGES_REQUESTED — retour en Phase 1 (specifier) :");
                    let outcome =
                        crate::harness::close::apply_close_action(&dir, CloseAction::BackToSpecs)?;
                    if matches!(outcome, CloseOutcome::BackToPhase1) {
                        println!(
                            "✓ `specs.md` remis DRAFT, audit PENDING, backlog DRAFT — `review.md` conservé."
                        );
                    }
                    crate::harness::apply_phase_command("specs")?;
                    crate::harness::routing::purge_ram(config)?;
                    crate::harness::routing::set_next_prompted(false);
                    let start = crate::harness::phases::start_phase_pilot("specs")?;
                    crate::harness::set_dev_pilot(config, start.pilot);
                    start_pilot_session(config, abort_signal.clone(), start.pilot, start.kickoff)
                        .await?;
                    return Ok(());
                }
            }
            println!("→ Phase 5 terminée — menu de clôture :");
            close_pipeline_menu(config).await?;
            return Ok(());
        }
    };
    println!("→ `:next` : passage à la phase `{next}`");
    crate::harness::apply_phase_command(next)?;
    crate::harness::routing::purge_ram(config)?;
    crate::harness::routing::set_next_prompted(false);
    let start = crate::harness::phases::start_phase_pilot(next)?;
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
pub async fn maybe_prompt_next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    use crate::harness::routing::{next_prompted, set_next_prompted};
    if next_prompted() {
        return Ok(());
    }
    let dir = project_harness_dir()?;
    let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
    if phase_completion_blocker_with_pilot(&dir, dev_pilot.as_deref())?.is_some() {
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
    use super::{
        Phase, Verdict, archive_timestamp, phase_completion_blocker,
        phase_completion_blocker_with_pilot, pilot_after_phase_sync, queue_message_while_running,
        set_execution_in_progress,
    };

    #[test]
    fn queue_message_only_when_running() {
        set_execution_in_progress(false);
        assert!(!queue_message_while_running("hello"));
        set_execution_in_progress(true);
        assert!(queue_message_while_running("hello"));
        set_execution_in_progress(false);
        // Nettoyage de la file d'attente globale.
        let _ = crate::harness::routing::drain_pending_messages();
    }

    #[test]
    fn archive_timestamp_is_compact() {
        let ts = archive_timestamp();
        assert_eq!(ts.len(), 19);
    }

    // --- C67 : fin de pipeline, le pilote ne repasse pas à %specifier% ---

    #[test]
    fn c67_pilot_after_phase_sync_none_on_end_of_pipeline() {
        assert_eq!(pilot_after_phase_sync(Phase::EndOfPipeline), None);
        assert_eq!(
            pilot_after_phase_sync(Phase::Phase1Spec),
            Some("%specifier%")
        );
        assert_eq!(
            pilot_after_phase_sync(Phase::Phase5Review),
            Some("%reviewer%")
        );
    }

    #[test]
    fn c67_end_of_pipeline_keeps_reviewer_pilot_and_no_blocker() {
        let dir = tmp_bb("eop");
        // Blackboard complet via les fichiers (comme en production) : la
        // migration legacy s'applique alors normalement.
        crate::harness::state::write_blackboard_file(
            &dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        crate::harness::state::write_blackboard_file(
            &dir,
            "audit.md",
            "verdict: APPROVED\ngate: APPROVED",
            "# Audit\n",
        )
        .unwrap();
        crate::harness::state::write_blackboard_file(
            &dir,
            "backlog.yaml",
            "status: APPROVED",
            "tasks: []\n",
        )
        .unwrap();
        crate::harness::state::write_blackboard_file(
            &dir,
            "review.md",
            "verdict: PENDING",
            "# Review\n",
        )
        .unwrap();
        // `finish_review(dir, "APPROVED")` : pose le verdict review.
        crate::harness::control::finish_review(&dir, "APPROVED").unwrap();
        // Le verdict est bien posé dans state.yaml (et non remis à PENDING
        // par une réécriture du fichier).
        assert_eq!(
            crate::harness::state::simple_state(&dir, "review.md")
                .unwrap()
                .verdict,
            Some(Verdict::Approved)
        );
        // Le checksum de review.md est à jour : pas de reset de verrou.
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        // Diagnostic : état review relu depuis state.yaml.
        let rv = crate::harness::state::read_state_file(&dir, "review.md").unwrap();
        assert!(
            rv.contains(&("verdict".to_string(), "APPROVED".to_string())),
            "review state: {rv:?}"
        );
        // Après finish_review APPROVED : phase déduite = fin de pipeline.
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::EndOfPipeline
        );
        // Le bloc C67 ne réactive aucun pilote de phase antérieure.
        assert_eq!(pilot_after_phase_sync(Phase::EndOfPipeline), None);
        // Avec le pilote %reviewer% conservé, la phase courante reste
        // EndOfPipeline (le pilote Phase 5 n'est pas antérieur à
        // EndOfPipeline) et aucun blocker n'est remonté.
        assert_eq!(
            crate::harness::state::current_phase_with_pilot(&dir, Some("%reviewer%")).unwrap(),
            crate::harness::state::current_phase(&dir).unwrap()
        );
        assert!(
            phase_completion_blocker_with_pilot(&dir, Some("%reviewer%"))
                .unwrap()
                .is_none()
        );
        // Contre-régression : même avec un pilote de phase antérieure
        // (%specifier%), la fin de pipeline n'est jamais rétrogradée.
        assert_eq!(
            crate::harness::state::current_phase_with_pilot(&dir, Some("%specifier%")).unwrap(),
            Phase::EndOfPipeline
        );
        let _ = std::fs::remove_dir_all(&dir);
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
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::state::update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")])
            .unwrap();
        // Phase déduite = Phase 2 (audit PENDING) -> le blocker porte sur la
        // Phase 2, pas la Phase 1 : on teste le critère P1 directement.
        let s = crate::harness::state::spec_state(&dir).unwrap().status;
        assert_eq!(s, Some(crate::harness::state::Status::Locked));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c38_blocker_phase2_requires_gate_approved_only() {
        // C66 : gate APPROVED seul suffit, le verdict est indicatif.
        let dir = tmp_bb("p2");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: PENDING\n  gate: PENDING\n",
        );
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase2Audit
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        // verdict PENDING + gate APPROVED -> phase déduite Phase 3, plus de blocker P2.
        crate::harness::state::update_state_typed(&dir, "audit.md", &[("gate", "APPROVED")])
            .unwrap();
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        let a = crate::harness::state::audit_state(&dir).unwrap();
        assert_eq!(a.verdict, Some(crate::harness::state::Verdict::Pending));
        assert_eq!(a.gate, Some(crate::harness::state::Gate::Approved));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c66_gate_approved_alone_advances_to_phase3() {
        // C66 : verdict GO non requis — gate APPROVED seul déduit Phase 3.
        let dir = tmp_bb("c66");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: PENDING\n  gate: APPROVED\nbacklog:\n  status: DRAFT\n",
        );
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some()); // backlog DRAFT
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c38_blocker_phase3_requires_backlog_approved() {
        let dir = tmp_bb("p3");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: DRAFT\n",
        );
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::state::update_state_typed(&dir, "backlog.yaml", &[("status", "APPROVED")])
            .unwrap();
        // Phase déduite = Phase 4 -> blocker P4 (backlog vide = non terminé, C57b).
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c38_blocker_phase4_requires_all_tasks_done() {
        let dir = tmp_bb("p4");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
        );
        // C57b : les tâches vivent dans backlog.yaml.
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::backlog::mark_task_done(&dir, "T-1").unwrap();
        // Phase 4 non lancée explicitement : on reste en Phase 3, mais le
        // blocker Phase 3 exige la chaîne complète (architecture APPROVED) —
        // ici elle manque, donc blocker encore présent.
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        // Chaîne Phase 3 complète : blocker levé, prompt de Phase 4 proposé.
        crate::harness::state::write_blackboard_file(
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Archi\n",
        )
        .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        // Après lancement exec : Phase 4, tâches cochées = OK.
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c38_blocker_phase5_and_end_of_pipeline() {
        let dir = tmp_bb("p5");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\nreview:\n  verdict: PENDING\n",
        );
        // Phase 4 lancée explicitement (active_phase=exec).
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        // C57b : tâche done dans backlog.yaml.
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Done,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        // Phase 4 (table de vérité) tant que review PENDING -> tâches cochées = OK.
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        crate::harness::state::update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")])
            .unwrap();
        // Fin de pipeline -> plus de blocker.
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c56_deduce_phase_changes_requested_goes_phase1() {
        // C56 : review CHANGES_REQUESTED + backlog APPROVED -> Phase 1 (retour
        // specifier), jamais Phase 5 (pas de boucle infinie reviewer).
        let dir = tmp_bb("c56");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\nreview:\n  verdict: CHANGES_REQUESTED\n",
        );
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        // Après remise de specs en DRAFT (BackToSpecs), la phase déduite reste P1.
        crate::harness::state::update_state_typed(&dir, "specs.yaml", &[("status", "DRAFT")])
            .unwrap();
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c67_route_target_pilot_matches_deduced_phase() {
        // C67 : après lancement explicite de la Phase 4 (active_phase=exec),
        // le pilote synchronisé doit être celui de la phase courante, soit `%lead%`.
        let dir = tmp_bb("c67");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: PENDING\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
        );
        // Sans lancement explicite de la Phase 4 : on reste en Phase 3.
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert_eq!(
            crate::harness::routing::route_target_pilot(Phase::Phase3Plan),
            "%planner%"
        );
        // Après `:exec` (active_phase=exec) : Phase 4 + %lead%.
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        let phase = crate::harness::state::current_phase(&dir).unwrap();
        assert_eq!(phase, Phase::Phase4Exec);
        assert_eq!(crate::harness::routing::route_target_pilot(phase), "%lead%");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase3_stays_phase3_after_finish_backlog_until_exec_launched() {
        // Après finish_backlog (backlog APPROVED) sans lancement exec :
        // current_phase reste Phase3Plan et le pilote reste %planner%.
        let dir = tmp_bb("p3manual");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
        );
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert_eq!(
            crate::harness::state::current_phase_with_pilot(&dir, Some("%planner%")).unwrap(),
            Phase::Phase3Plan
        );
        // Le blocker Phase 3 est levé (backlog APPROVED + chaîne complète) :
        // le prompt de passage à la Phase 4 est proposé. La chaîne Phase 3
        // exige aussi architecture APPROVED + backlog non vide.
        crate::harness::state::write_blackboard_file(
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Archi\n",
        )
        .unwrap();
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        assert!(
            phase_completion_blocker_with_pilot(&dir, Some("%planner%"))
                .unwrap()
                .is_none()
        );
        // Après lancement exec (active_phase=exec) : Phase4Exec + %lead%.
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase4Exec
        );
        assert_eq!(
            crate::harness::state::current_phase_with_pilot(&dir, Some("%lead%")).unwrap(),
            Phase::Phase4Exec
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c41_next_prompted_flag_roundtrip() {
        crate::harness::routing::set_next_prompted(false);
        assert!(!crate::harness::routing::next_prompted());
        crate::harness::routing::set_next_prompted(true);
        assert!(crate::harness::routing::next_prompted());
        crate::harness::routing::set_next_prompted(false);
    }

    // --- Point 5 : phase courante réelle avec pilote ---

    #[test]
    fn blocker_uses_pilot_phase_when_earlier() {
        let dir = tmp_bb("pilot5");
        // state.yaml : phase déduite P3 (backlog DRAFT), pilote %specifier% -> P1.
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: DRAFT\n",
        );
        // Sans pilote : blocker P3 (backlog DRAFT).
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        // Avec pilote %specifier% (P1) : blocker P1 (specs LOCKED -> en fait OK,
        // car specs est LOCKED ; on vérifie surtout que la phase réelle est P1).
        assert!(
            phase_completion_blocker_with_pilot(&dir, Some("%specifier%"))
                .unwrap()
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
