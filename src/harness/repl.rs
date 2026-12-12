//! REPL wiring of the harness functions:
//!
//! - start of a **real pilot RAM session** via
//!   `run_subagent_session_with_abort` + `resolve_harness_agent` to
//!   instantiate the embedded `%pilot%` (`save_session` is forbidden in DEV
//!   mode);
//! - Phase 4 loop (`next_pending_task` / `mark_task_done` /
//!   `commit_task_if_dirty` / `escalation_action` / `record_blocked`);
//! - Phase 5 close menu (`verdict_options` / `apply_close_action` /
//!   `merge_penpen_into_base` / `delete_penpen_branch` / `archive_blackboard`);
//! - feeding `enqueue_pending_message` from the REPL while an execution is in
//!   progress.
//!
//! No function in this module persists DEV mode or a session in `sessions/`.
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

/// Pilot to activate after the phase resynchronization in `run_pilot_message`.
///
/// Returns `None` at the end of the pipeline: no pilot of an earlier phase may
/// be reactivated after `finish_review APPROVED`, so that
/// `current_phase_with_pilot` keeps returning `EndOfPipeline` and the close
/// menu is offered.
pub fn pilot_after_phase_sync(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::EndOfPipeline => None,
        other => Some(crate::harness::routing::route_target_pilot(other)),
    }
}

/// Starts a real pilot RAM session for `pilot` (`%role%`) with the `kickoff`
/// message injected as the first user message.
///
/// The pilot is instantiated via `resolve_harness_agent` (user override first,
/// otherwise embedded assets). The session is never written to `sessions/`
/// (`save_session` is forbidden in DEV mode).
pub async fn start_pilot_session(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    kickoff: &str,
) -> Result<()> {
    // Do not restart a pilot whose files have not changed: compare the current
    // checksums with `last_pilot_checksums`.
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
                        "→ phase resumed, files unchanged — staying on pilot {pilot}."
                    );
                    return Ok(());
                }
            }
            // Update last_pilot_checksums for the next launch.
            let mut state = state;
            state.last_pilot_checksums = Some(current);
            let _ = crate::harness::state::save_state(&dir, &state);
        }
    }
    run_pilot_message(config, abort_signal, pilot, kickoff, true).await
}

/// Sends a free message to the current phase's pilot and starts its RAM
/// session.
pub async fn route_and_run_free_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    message: &str,
) -> Result<()> {
    let (pilot, message) = route_free_message(config, message)?;
    println!(
        "{}",
        dimmed_text(&format!(">> [DEV] message routed to {pilot}"))
    );
    run_pilot_message(config, abort_signal, &pilot, &message, false).await
}

/// Pilot RAM session: embedded agent resolution, LLM loop with `AbortSignal`,
/// usage accumulated in the DEV state (RAM only).
#[async_recursion::async_recursion]
async fn run_pilot_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    message: &str,
    is_kickoff: bool,
) -> Result<()> {
    // The pilot starts alongside a possible current role (e.g. `default` via
    // prelude) — a simultaneous role+agent state is forbidden in DEV: clear the
    // role before each pilot start (without guard_empty, the pilot session is
    // 100% RAM).
    crate::harness::clear_role_for_dev(config);
    let role = internal_agent_role(pilot)
    .ok_or_else(|| anyhow::anyhow!("Invalid harness pilot name `{pilot}`"))?;
// `agents/%role%/config.yaml` override (model + temperature + top_p).
    crate::harness::load_pilot_agent_override(config, pilot);
    let (source, _card, _messages) = resolve_harness_agent(pilot).ok_or_else(|| {
        anyhow::anyhow!("Harness agent `{pilot}` not found (neither override nor embedded)")
    })?;
    println!(
        "{}",
        dimmed_text(&format!(
            ">> pilot {pilot} resolved ({source:?}) — 100% RAM session"
        ))
    );
    // Unconditional blank line: guarantees separation from the next block
    // (e.g. `<think>`) even if the cursor is not at column 0.
    println!();
    set_execution_in_progress(true);
    // pilot_start, with the uniform detail "pilot %x% started".
    crate::harness::activity::log_event(
        &config.settings.harness,
        role,
        "pilot_start",
        "",
        &format!("pilot {pilot} started"),
        "",
        0,
        0,
        0,
        0.0,
    );
    // Persistent session per phase. On the first turn, try to reload the session
    // from disk (resume after closing PenPen); otherwise create a new session
    // (never written to `sessions/`, `save_session` forced to false) with the
    // role's system prompt.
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
    // The kickoff is only injected if the in-memory session was just created:
    // otherwise the context is already in the session.
    let inject_message = !is_kickoff || is_new_session;
    // CTRL+C: interrupt the current agent without quitting — cancel the request
    // in progress and hand control back to the phase pilot.
    let result = {
        let user_msg = Message::new(MessageRole::User, MessageContent::Text(message.to_string()));
        let result = tokio::select! {
            biased;
            _ = tokio::signal::ctrl_c() => {
                abort_signal.set_ctrlc();
                println!("⏸ interrupted — back to the pilot");
                Err(anyhow::anyhow!("interrupted (CTRL+C)"))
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
        // Push the final assistant response into the persistent session.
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
        // Persist the phase session (best-effort).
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
    // pilot_end (even on error, best-effort), with the uniform detail
    // "pilot %x% ended"; on a CTRL+C interruption, log a distinct `interrupted`
    // event instead of `pilot_end`.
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
            &format!("pilot {pilot} ended"),
            "",
            0,
            0,
            0,
            0.0,
        );
    }
    let (text, in_tok, cached_tok, out_tok, _new_messages) = result?;
    // Resynchronize `dev_pilot` with the current phase deduced from the
    // blackboard (e.g. `:exec` moves to Phase 4 -> the prompt becomes
    // `[DEV/%lead%]` again even if the launched session was `%planner%`'s).
    // Phase 3 -> Phase 4 is manual: after `finish_backlog` without an explicit
    // Phase 4 start, `current_phase` stays Phase3Plan and the pilot stays
    // `%planner%` (no automatic move to `%lead%`).
    // At the end of the pipeline, no pilot of an earlier phase is reactivated:
    // keep the current pilot (`%reviewer%`) so that `current_phase_with_pilot`
    // keeps returning EndOfPipeline and the close menu is offered.
    if let Ok(dir) = project_harness_dir()
        && let Ok(phase) = crate::harness::state::current_phase(&dir)
        && let Some(pilot) = pilot_after_phase_sync(phase)
    {
        crate::harness::set_dev_pilot(config, pilot);
    }
    let cost = {
        let cfg = config.conversation.read();
        // Cost computed on the model actually used (the active pilot's agent
        // override if present, otherwise dev_model).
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
    // Single place where the pilot's usage is added: also calling
    // `record_subagent_usage`, which feeds the same counter in DEV mode, would
    // count it twice.
    dev_state_mut(&mut config.conversation.write())
        .usage
        .add(in_tok, cached_tok, out_tok, cost);
    // In stream mode, `render_stream` has already displayed the text live (via
    // `subagent_chat_completions`) — do not print it again as a block.
    if !text.is_empty() && !config.settings.run.read().stream {
        println!("{text}");
    }
    // Single source of usage: the DEV state's cumulative total, never
    // `session.subagent_usage_tokens()`, which falls back to the last call when
    // the session is None (100% RAM pilot session).
    let (total_in, total_cached, total_out, total_cost) = {
        let cfg = config.conversation.read();
        let u = &dev_state(&cfg).usage;
        (u.input_tokens, u.cached_tokens, u.output_tokens, u.cost_usd)
    };
    // Always start on a new line: if the cursor is not at column 0 (streamed
    // text without a trailing newline), force a line break.
    if let Ok((col, _)) = cursor::position()
        && col != 0
    {
        println!();
    }
    println!(
        "{}",
        dimmed_text(&format!(
            "(total cumulative usage: in={total_in} cached={total_cached} out={total_out} cost=${total_cost:.6})"
        ))
    );
    // Prompt "Move to the next phase?" if the phase is finished.
    maybe_prompt_next_phase(config, abort_signal).await?;
    Ok(())
}

/// Phase 4 loop: chains the `[ ] T-x` tasks via `dispatch_dev`, automatic
/// commit + `[x]` check mark on success, BLOCKED #1/#2/#3 escalation protocol
/// (RAM-only counter).
pub async fn run_phase4_loop(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    // The Phase 4 loop runs under the %lead% pilot (the `:exec`/run_oracle calls
    // must pass the authorization barrier).
    crate::harness::set_dev_pilot(config, "%lead%");
    let dir = project_harness_dir()?;
    // The explorations/ buffer is cleared on every change of active task.
    let mut current_task: Option<String> = None;
    loop {
        if is_aborted(&abort_signal) {
            println!("(Phase 4 loop interrupted — CTRL+C)");
            break;
        }
        // Tasks live in `backlog.yaml`.
        let Some(task) = crate::harness::backlog::next_pending_task(&dir)? else {
            println!("✓ All backlog tasks are checked.");
            break;
        };
        println!("→ task {}: {}", task.id, task.title);
        // Change of active task in Phase 4 -> explorations/ cleared.
        if current_task.as_deref() != Some(task.id.as_str()) {
            crate::harness::blackboard::clear_explorations(&dir);
            current_task = Some(task.id.clone());
        }
        // Only the `task_id` is passed; the context is built by the harness from
        // `backlog.yaml`.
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
                "✗ task {} BLOCKED #{n} (RAM counter: {})",
                task.id,
                blocked_count(&task.id)
            );
            match escalation_action(n) {
                Escalation::ConsultExplorer => {
                    let q = json!({"question": format!("Task {} is blocked (BLOCKED #{n}). Where should we look in the repository?", task.id)});
                    eval_delegate_tool(config, "ask_explorer", &q, Some(abort_signal.clone()))
                        .await?;
                }
                Escalation::ConsultArchitect => {
                    let q = json!({"question": format!("Task {} is blocked (BLOCKED #{n}). Which alternative approach?", task.id)});
                    eval_delegate_tool(config, "dispatch_backlogger", &q, Some(abort_signal.clone()))
                        .await?;
                }
                Escalation::Interrupt => {
                    // Escalate to the user BEFORE the break — the lead may have
                    // reported BLOCKED without calling escalate_user, so the
                    // harness loop escalates by itself.
                    let message = format!("Task {} blocked after 3 failures (BLOCKED #3).", task.id);
                    let question = format!(
                        "Diagnosis: task {} cannot be completed via dispatch_dev. What should we do? (manual resume, backlog change, abandon...)",
                        task.id
                    );
                    let _ = tokio::task::spawn_blocking(move || {
                        use crate::harness::control::UserPrompter;
                        let mut prompter = crate::harness::control::ReplPrompter;
                        let _ = prompter.prompt(&format!("{message}\n{question}"));
                    })
                    .await;
                    println!(
                        "✗ BLOCKED #3: loop interrupted, manual resume required."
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
            println!("✓ task {} completed and checked.", task.id);
        }
    }
    // No automatic transition after the Phase 4 loop — moving to Phase 5 is
    // manual (`:next` / `:review`).
    let _ = crate::harness::backlog::all_tasks_done(&dir)?;
    Ok(())
}

/// Phase 5 close menu: selection list depending on the verdict of `review.md`,
/// then application of the chosen action.
/// Used by `:next` in Phase 5 (review submitted).
pub async fn close_pipeline_menu(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    let verdict = current_review_verdict(&dir)?;
    let actions: Vec<CloseAction> = verdict_options(verdict);
    if actions.is_empty() {
        bail!("Unexpected review verdict: {}", verdict.as_str());
    }
    let labels: Vec<String> = actions
        .iter()
        .map(|a| close_action_label(*a).to_string())
        .collect();
    let title = format!(
        "Review verdict: {} — close action:",
        verdict.as_str()
    );
    match select_menu(&title, labels) {
        Some(i) => {
            let action = actions[i];
            match apply_close_action(&dir, action)? {
                CloseOutcome::MergedAndArchived { archive } => {
                    println!(
                        "✓ `penpen` merged into the original branch, blackboard archived in `{}`.",
                        archive.display()
                    );
                }
                CloseOutcome::BackToPhase1 => {
                    println!("✓ Back to Phase 1 (:specs), `review.md` kept.");
                }
                CloseOutcome::AbandonedAndArchived { archive } => {
                    println!(
                        "✓ `penpen` branch deleted, blackboard archived in `{}`.",
                        archive.display()
                    );
                }
            }
            if matches!(action, CloseAction::MergeAndClose | CloseAction::Abandon) {
                // `close` event.
                crate::harness::activity::log_event(
                    &config.settings.harness,
                    dev_state(&config.conversation.read())
                        .pilot
                        .as_deref()
                        .unwrap_or("")
                        .trim_matches('%'),
                    "close",
                    "",
                    &format!("pipeline close ({action:?})"),
                    "",
                    0,
                    0,
                    0,
                    0.0,
                );
                if blackboard_root_is_empty(&dir) {
                    println!("(blackboard root empty after archiving)");
                }
                config
                    .conversation
                    .write()
                    .set_working_mode(WorkingMode::Repl)?;
                println!("✓ Back to CHAT mode.");
            }
        }
        None => println!("(close cancelled — manual resume from the blackboard)"),
    }
    Ok(())
}

/// Checks that the current phase is finished; returns `Ok(None)` if so,
/// otherwise `Ok(Some(msg))` with an explicit message about what is missing.
///
/// - Phase 1: `specs.yaml` LOCKED; Phase 2: gate APPROVED (verdict indicative);
/// - Phase 3: `backlog.yaml` APPROVED + `architecture: APPROVED` +
///   non-empty backlog + `specs: LOCKED` + `gate: APPROVED` (never
///   `audit: APPROVED`);
/// - Phase 4: all tasks checked;
/// - Phase 5: review submitted (verdict != PENDING); end of pipeline: always OK.
// Wrapper intentionally kept for unit tests.
#[allow(dead_code)]
pub fn phase_completion_blocker(dir: &Path) -> Result<Option<String>> {
    phase_completion_blocker_with_pilot(dir, None)
}

/// Variant with an active pilot: the actual current phase is the pilot's if it
/// is earlier than the phase deduced from `state.yaml`.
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
                    "Phase 1 not finished: `specs.md` must be LOCKED (current status: DRAFT)"
                        .to_string(),
                ))
            }
        }
        Phase::Phase2Audit => {
            // The gate is the real lock for moving on; the audit verdict is
            // indicative and not required.
            let a = audit_state(dir)?;
            let g = a.gate.unwrap_or(Gate::Pending);
            if g == Gate::Approved {
                Ok(None)
            } else {
                Ok(Some(format!(
                    "Phase 2 not finished: `audit.md` must be gate APPROVED (current: gate {})",
                    g.as_str()
                )))
            }
        }
        Phase::Phase3Plan => {
            // Phase 3 finished = complete chain set by `finish_backlog`:
            // backlog APPROVED + architecture APPROVED + non-empty backlog +
            // specs LOCKED + gate APPROVED (never `audit: APPROVED`).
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
                        "`backlog.yaml` APPROVED (current: {})",
                        s.as_str()
                    ));
                }
                if !arch {
                    missing.push("`architecture: APPROVED` (finish_architecture)".to_string());
                }
                if !has_tasks {
                    missing.push("non-empty backlog (add_task)".to_string());
                }
                if !spec_locked {
                    missing.push("`specs: LOCKED`".to_string());
                }
                if !gate_ok {
                    missing.push("`gate: APPROVED` (never `audit: APPROVED`)".to_string());
                }
                Ok(Some(format!(
                    "Phase 3 not finished: {}",
                    missing.join(", ")
                )))
            }
        }
        Phase::Phase4Exec => {
            // Tasks live in `backlog.yaml`.
            if crate::harness::backlog::all_tasks_done(dir)? {
                Ok(None)
            } else {
                Ok(Some("Phase 4 not finished: all tasks in `backlog.yaml` must be `done`".to_string()))
            }
        }
        Phase::Phase5Review => {
            let v = simple_state(dir, "review.md")?
                .verdict
                .unwrap_or(Verdict::Pending);
            if v != Verdict::Pending {
                Ok(None)
            } else {
                Ok(Some("Phase 5 not finished: `review.md` must have a verdict (APPROVED or CHANGES_REQUESTED)".to_string()))
            }
        }
    }
}

/// `:next` command: advances one phase 1→2→3→4→5→close, blocked if the current
/// phase is not finished (explicit message about what is missing).
#[async_recursion::async_recursion]
pub async fn next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    use crate::harness::state::{current_phase_with_pilot, update_state_typed};
    let dir = project_harness_dir()?;
    // Blackboard integrity before any transition.
    let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
    for f in &tampered {
        println!("⚠ Blackboard modified outside the harness: `{f}` — locks reset.");
    }
    let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
    let phase = current_phase_with_pilot(&dir, dev_pilot.as_deref())?;
    if let Some(missing) = phase_completion_blocker_with_pilot(&dir, dev_pilot.as_deref())? {
        // `:next` both locks and advances (except in Phase 4, which blocks).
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
            // Phase 3 -> Phase 4: explicit prompt to lock the backlog.
            let prompt_label = match phase {
                Phase::Phase3Plan => {
                    "Lock the backlog and move to Phase 4 (Exec)?".to_string()
                }
                _ => format!("Lock {file}{lock_desc} and move to {next_phase_name}?"),
            };
            match crate::utils::confirm(&prompt_label, true) {
                Some(true) => {
                    match phase {
                        Phase::Phase1Spec => {
                            update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")])?;
                        }
                        Phase::Phase2Audit => {
                            // gate APPROVED alone is enough to validate the move; the
                            // audit verdict remains indicative.
                            update_state_typed(&dir, "audit.md", &[("gate", "APPROVED")])?;
                        }
                        Phase::Phase3Plan => {
                            update_state_typed(&dir, "backlog.yaml", &[("status", "APPROVED")])?;
                        }
                        _ => unreachable!(),
                    }
                    println!("✓ {file} locked{lock_desc}.");
                }
                _ => {
                    println!("✗ `:next` blocked — {missing}");
                    return Ok(());
                }
            }
        } else {
            println!("✗ `:next` blocked — {missing}");
            return Ok(());
        }
    }
    let next = match phase {
        Phase::Phase1Spec => "audit",
        Phase::Phase2Audit => "plan",
        Phase::Phase3Plan => "exec",
        Phase::Phase4Exec => "review",
        Phase::Phase5Review | Phase::EndOfPipeline => {
            // In Phase 5, the review verdict decides what comes next:
            // CHANGES_REQUESTED -> back to Phase 1 (specifier), never restart
            // the reviewer; APPROVED -> close menu.
            if phase == Phase::Phase5Review {
                let verdict = crate::harness::close::current_review_verdict(&dir)?;
                if verdict == Verdict::ChangesRequested {
                    println!("→ verdict CHANGES_REQUESTED — back to Phase 1 (specifier):");
                    let outcome =
                        crate::harness::close::apply_close_action(&dir, CloseAction::BackToSpecs)?;
                    if matches!(outcome, CloseOutcome::BackToPhase1) {
                        println!(
                            "✓ `specs.md` reset to DRAFT, audit PENDING, backlog DRAFT — `review.md` kept."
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
            println!("→ Phase 5 finished — close menu:");
            close_pipeline_menu(config).await?;
            return Ok(());
        }
    };
    println!("→ `:next`: moving to phase `{next}`");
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

/// After returning from a pilot session, if the current phase is finished, asks
/// "Move to the next phase?" only once (RAM flag).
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
    match crate::utils::confirm("Move to the next phase?", true) {
        Some(true) => {
            next_phase(config, abort_signal).await?;
        }
        _ => {
            println!("(staying in the current phase — `:next` to advance manually)");
        }
    }
    Ok(())
}

/// Records a message typed while an execution is in progress: fed from the REPL
/// when `execution_in_progress()` is true.
pub fn queue_message_while_running(line: &str) -> bool {
    if execution_in_progress() {
        enqueue_pending_message(line);
        println!(
            "(message queued — {} message(s) pending)",
            pending_count()
        );
        true
    } else {
        false
    }
}

/// Archive timestamp — API intentionally kept for unit tests.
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
        // Clean up the global pending queue.
        let _ = crate::harness::routing::drain_pending_messages();
    }

    #[test]
    fn archive_timestamp_is_compact() {
        let ts = archive_timestamp();
        assert_eq!(ts.len(), 19);
    }

    // --- End of pipeline: the pilot does not go back to %specifier% ---

    #[test]
    fn pilot_after_phase_sync_none_on_end_of_pipeline() {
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
    fn end_of_pipeline_keeps_reviewer_pilot_and_no_blocker() {
        let dir = tmp_bb("eop");
        // Complete blackboard via the files (as in production): the legacy
        // migration then applies normally.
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
        // `finish_review(dir, "APPROVED")`: sets the review verdict.
        crate::harness::control::finish_review(&dir, "APPROVED").unwrap();
        // The verdict is set in state.yaml (and not reset to PENDING by a file
        // rewrite).
        assert_eq!(
            crate::harness::state::simple_state(&dir, "review.md")
                .unwrap()
                .verdict,
            Some(Verdict::Approved)
        );
        // The checksum of review.md is up to date: no lock reset.
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        // Diagnosis: review state read back from state.yaml.
        let rv = crate::harness::state::read_state_file(&dir, "review.md").unwrap();
        assert!(
            rv.contains(&("verdict".to_string(), "APPROVED".to_string())),
            "review state: {rv:?}"
        );
        // After finish_review APPROVED: deduced phase = end of pipeline.
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::EndOfPipeline
        );
        // The phase resynchronization reactivates no pilot of an earlier phase.
        assert_eq!(pilot_after_phase_sync(Phase::EndOfPipeline), None);
        // With the %reviewer% pilot kept, the current phase stays EndOfPipeline
        // (the Phase 5 pilot does not downgrade it) and no blocker is reported.
        assert_eq!(
            crate::harness::state::current_phase_with_pilot(&dir, Some("%reviewer%")).unwrap(),
            crate::harness::state::current_phase(&dir).unwrap()
        );
        assert!(
            phase_completion_blocker_with_pilot(&dir, Some("%reviewer%"))
                .unwrap()
                .is_none()
        );
        // Even with a pilot of an earlier phase (%specifier%), the end of
        // pipeline is never downgraded.
        assert_eq!(
            crate::harness::state::current_phase_with_pilot(&dir, Some("%specifier%")).unwrap(),
            Phase::EndOfPipeline
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- phase_completion_blocker ---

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

    /// Helper: minimal blackboard with an explicit state.yaml (avoids the legacy
    /// migration, which rewrites state.yaml when it is missing).
    fn seed_state(dir: &std::path::Path, yaml: &str) {
        std::fs::write(dir.join("state.yaml"), yaml).unwrap();
    }

    #[test]
    fn blocker_phase1_requires_specs_locked() {
        let dir = tmp_bb("p1");
        seed_state(&dir, "specs:\n  status: DRAFT\n  base_branch: main\n");
        // Current phase is Phase 1: blocker as long as specs is DRAFT.
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::state::update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")])
            .unwrap();
        // Deduced phase = Phase 2 (audit PENDING) -> the blocker is about Phase 2,
        // not Phase 1: test the Phase 1 criterion directly.
        let s = crate::harness::state::spec_state(&dir).unwrap().status;
        assert_eq!(s, Some(crate::harness::state::Status::Locked));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocker_phase2_requires_gate_approved_only() {
        // gate APPROVED alone is enough, the verdict is indicative.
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
        // verdict PENDING + gate APPROVED -> deduced Phase 3, no more Phase 2 blocker.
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
    fn gate_approved_alone_advances_to_phase3() {
        // verdict GO not required — gate APPROVED alone deduces Phase 3.
        let dir = tmp_bb("gate");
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
    fn blocker_phase3_requires_backlog_approved() {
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
        // Phase 4 not started -> still Phase 3, blocked by the incomplete chain.
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocker_phase4_requires_all_tasks_done() {
        let dir = tmp_bb("p4");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
        );
        // Tasks live in backlog.yaml.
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
        // Phase 4 not explicitly started: stay in Phase 3, but the Phase 3
        // blocker requires the complete chain (architecture APPROVED) — it is
        // missing here, so the blocker is still present.
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        // Complete Phase 3 chain: blocker lifted, Phase 4 prompt offered.
        crate::harness::state::write_blackboard_file(
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Archi\n",
        )
        .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        // After starting exec: Phase 4, tasks checked = OK.
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocker_phase5_and_end_of_pipeline() {
        let dir = tmp_bb("p5");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\nreview:\n  verdict: PENDING\n",
        );
        // Phase 4 explicitly started (active_phase=exec).
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        // Task done in backlog.yaml.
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
        // Phase 4 (truth table) while review is PENDING -> tasks checked = OK.
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        crate::harness::state::update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")])
            .unwrap();
        // End of pipeline -> no more blocker.
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deduce_phase_changes_requested_goes_phase1() {
        // review CHANGES_REQUESTED + backlog APPROVED -> Phase 1 (back to
        // specifier), never Phase 5 (no infinite reviewer loop).
        let dir = tmp_bb("changes-requested");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\nreview:\n  verdict: CHANGES_REQUESTED\n",
        );
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        // After setting specs back to DRAFT (BackToSpecs), the deduced phase stays Phase 1.
        crate::harness::state::update_state_typed(&dir, "specs.yaml", &[("status", "DRAFT")])
            .unwrap();
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn route_target_pilot_matches_deduced_phase() {
        // After an explicit Phase 4 start (active_phase=exec), the synchronized
        // pilot must be the current phase's, i.e. `%lead%`.
        let dir = tmp_bb("route-pilot");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: PENDING\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
        );
        // Without an explicit Phase 4 start: stay in Phase 3.
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert_eq!(
            crate::harness::routing::route_target_pilot(Phase::Phase3Plan),
            "%planner%"
        );
        // After `:exec` (active_phase=exec): Phase 4 + %lead%.
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        let phase = crate::harness::state::current_phase(&dir).unwrap();
        assert_eq!(phase, Phase::Phase4Exec);
        assert_eq!(crate::harness::routing::route_target_pilot(phase), "%lead%");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase3_stays_phase3_after_finish_backlog_until_exec_launched() {
        // After finish_backlog (backlog APPROVED) without starting exec:
        // current_phase stays Phase3Plan and the pilot stays %planner%.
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
        // The Phase 3 blocker is lifted (backlog APPROVED + complete chain): the
        // prompt to move to Phase 4 is offered. The Phase 3 chain also requires
        // architecture APPROVED + non-empty backlog.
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
        // After starting exec (active_phase=exec): Phase4Exec + %lead%.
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
    fn next_prompted_flag_roundtrip() {
        crate::harness::routing::set_next_prompted(false);
        assert!(!crate::harness::routing::next_prompted());
        crate::harness::routing::set_next_prompted(true);
        assert!(crate::harness::routing::next_prompted());
        crate::harness::routing::set_next_prompted(false);
    }

    // --- Actual current phase with pilot ---

    #[test]
    fn blocker_uses_pilot_phase_when_earlier() {
        let dir = tmp_bb("pilot-phase");
        // state.yaml: deduced Phase 3 (backlog DRAFT), pilot %specifier% -> Phase 1.
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: DRAFT\n",
        );
        // Without pilot: Phase 3 blocker (backlog DRAFT).
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        // With pilot %specifier%: the actual phase is Phase 1, whose criterion is
        // met (specs LOCKED) -> no blocker.
        assert!(
            phase_completion_blocker_with_pilot(&dir, Some("%specifier%"))
                .unwrap()
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
