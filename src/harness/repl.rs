//! Running the harness from the REPL: pilot sessions, the Phase 4 loop, `:next` and the
//! closing menu.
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
use crate::harness::project_harness_dir;
use crate::harness::routing::{
    blocked_count, enqueue_pending_message, execution_in_progress, is_aborted, pending_count,
    record_blocked, reset_blocked, route_free_message, set_execution_in_progress,
};
use crate::harness::state::{Phase, Verdict};
use crate::utils::{AbortSignal, dimmed_text, select_menu};

use anyhow::{Result, bail};
use crossterm::cursor;
use serde_json::json;

use std::path::Path;

/// `None` at the end of the pipeline: activating a pilot would reopen its phase, and the
/// closing menu would never be offered.
pub fn pilot_after_phase_sync(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::EndOfPipeline => None,
        other => Some(crate::harness::routing::route_target_pilot(other)),
    }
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
                    println!("→ phase resumed, files unchanged — staying on pilot {pilot}.");
                    return Ok(());
                }
            }
            let mut state = state;
            state.last_pilot_checksums = Some(current);
            let _ = crate::harness::state::save_state(&dir, &state);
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
    println!(
        "{}",
        dimmed_text(&format!(">> [DEV] message routed to {pilot}"))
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
    // A role and an agent must never be active together.
    crate::harness::clear_role_for_dev(config);
    let role = internal_agent_role(pilot)
        .ok_or_else(|| anyhow::anyhow!("Invalid harness pilot name `{pilot}`"))?;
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
    // Even if the cursor is not reported at column 0, the next block must not stick
    // to this line.
    println!();
    set_execution_in_progress(true);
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
    // A resumed session already has its context.
    let inject_message = !is_kickoff || is_new_session;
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
    // The session may have moved to another phase: the prompt shows its pilot. After
    // `finish_backlog` it stays `%planner%`, as Phase 4 only starts on request.
    if let Ok(dir) = project_harness_dir()
        && let Ok(phase) = crate::harness::state::current_phase(&dir)
        && let Some(pilot) = pilot_after_phase_sync(phase)
    {
        crate::harness::set_dev_pilot(config, pilot);
    }
    let cost = {
        let cfg = config.conversation.read();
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
    // `record_subagent_usage` feeds the same counter in DEV mode: calling it too would
    // count twice.
    dev_state_mut(&mut config.conversation.write())
        .usage
        .add(in_tok, cached_tok, out_tok, cost);
    // Streamed text has already been displayed.
    if !text.is_empty() && !config.settings.run.read().stream {
        println!("{text}");
    }
    let (total_in, total_cached, total_out, total_cost) = {
        let cfg = config.conversation.read();
        let u = &dev_state(&cfg).usage;
        (u.input_tokens, u.cached_tokens, u.output_tokens, u.cost_usd)
    };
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
    maybe_prompt_next_phase(config, abort_signal).await?;
    Ok(())
}

/// Runs the tasks one after the other. A blocked task is retried with the explorer's
/// help, then the backlogger's, then handed to the user.
pub async fn run_phase4_loop(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    crate::harness::set_dev_pilot(config, "%lead%");
    let dir = project_harness_dir()?;
    let mut current_task: Option<String> = None;
    loop {
        if is_aborted(&abort_signal) {
            println!("(Phase 4 loop interrupted — CTRL+C)");
            break;
        }
        let Some(task) = crate::harness::backlog::next_pending_task(&dir)? else {
            println!("✓ All backlog tasks are checked.");
            break;
        };
        println!("→ task {}: {}", task.id, task.title);
        if current_task.as_deref() != Some(task.id.as_str()) {
            crate::harness::blackboard::clear_explorations(&dir);
            current_task = Some(task.id.clone());
        }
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
                    eval_delegate_tool(
                        config,
                        "dispatch_backlogger",
                        &q,
                        Some(abort_signal.clone()),
                    )
                    .await?;
                }
                Escalation::Interrupt => {
                    // The lead may have reported BLOCKED without asking the user.
                    let message =
                        format!("Task {} blocked after 3 failures (BLOCKED #3).", task.id);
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
                    println!("✗ BLOCKED #3: loop interrupted, manual resume required.");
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
    let _ = crate::harness::backlog::all_tasks_done(&dir)?;
    Ok(())
}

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
    let title = format!("Review verdict: {} — close action:", verdict.as_str());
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

/// What is missing to finish the current phase, if anything.
#[cfg(test)]
pub fn phase_completion_blocker(dir: &Path) -> Result<Option<String>> {
    phase_completion_blocker_with_pilot(dir, None)
}

/// A pilot of an earlier phase holds the phase back to its own.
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
            // The verdict is only indicative: the gate is the lock.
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
            // `audit: APPROVED` is not enough: the gate is the lock.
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
                    missing.push(format!("`backlog.yaml` APPROVED (current: {})", s.as_str()));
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
            if crate::harness::backlog::all_tasks_done(dir)? {
                Ok(None)
            } else {
                Ok(Some(
                    "Phase 4 not finished: all tasks in `backlog.yaml` must be `done`".to_string(),
                ))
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

/// Locks the current phase if needed, then moves to the next one.
#[async_recursion::async_recursion]
pub async fn next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    use crate::harness::state::{current_phase_with_pilot, update_state_typed};
    let dir = project_harness_dir()?;
    let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
    for f in &tampered {
        println!("⚠ Blackboard modified outside the harness: `{f}` — locks reset.");
    }
    let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
    let phase = current_phase_with_pilot(&dir, dev_pilot.as_deref())?;
    if let Some(missing) = phase_completion_blocker_with_pilot(&dir, dev_pilot.as_deref())? {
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
            let prompt_label = match phase {
                Phase::Phase3Plan => "Lock the backlog and move to Phase 4 (Exec)?".to_string(),
                _ => format!("Lock {file}{lock_desc} and move to {next_phase_name}?"),
            };
            match crate::utils::confirm(&prompt_label, true) {
                Some(true) => {
                    match phase {
                        Phase::Phase1Spec => {
                            update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")])?;
                        }
                        Phase::Phase2Audit => {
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
            // CHANGES_REQUESTED goes back to the specs, it never restarts the reviewer.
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

/// Asks only once, until the phase changes.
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

pub fn queue_message_while_running(line: &str) -> bool {
    if execution_in_progress() {
        enqueue_pending_message(line);
        println!("(message queued — {} message(s) pending)", pending_count());
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{Phase, phase_completion_blocker, phase_completion_blocker_with_pilot};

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

    /// With an explicit state.yaml, as a missing one would trigger the legacy migration.
    fn seed_state(dir: &std::path::Path, yaml: &str) {
        std::fs::write(dir.join("state.yaml"), yaml).unwrap();
    }

    #[test]
    fn blocker_phase1_requires_specs_locked() {
        let dir = tmp_bb("p1");
        seed_state(&dir, "specs:\n  status: DRAFT\n  base_branch: main\n");
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::state::update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")])
            .unwrap();
        let s = crate::harness::state::spec_state(&dir).unwrap().status;
        assert_eq!(s, Some(crate::harness::state::Status::Locked));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocker_phase2_requires_gate_approved_only() {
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
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::state::write_blackboard_file(
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Archi\n",
        )
        .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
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
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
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
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        crate::harness::state::update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")])
            .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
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
            crate::harness::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert_eq!(
            crate::harness::state::current_phase_with_pilot(&dir, Some("%planner%")).unwrap(),
            Phase::Phase3Plan
        );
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
}
