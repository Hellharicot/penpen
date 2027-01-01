use super::prompt::{
    build_delegate_user_message_for_role, delegate_role, is_delegate_tool, required_task_id,
    session_name,
};
use super::session::run_subagent_session_with_abort;
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::outline::{
    close_if_already_done, close_if_validation_only, describe_request_with_cache,
    has_usable_outline, is_outlined_in,
};
use crate::infra::harness::agents::tester_turn::{self, TesterTurn};
use crate::infra::harness::board::backlog::{BacklogTask, read_task, validate_dispatch_task};
use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::Path;

const MAX_OUTLINE_REQUESTS: usize = 2;

/// `None` if `tool` is not a delegation tool.
pub async fn eval_delegate_tool(
    config: &AppContext,
    tool: &str,
    arguments: &Value,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    if !is_delegate_tool(tool) {
        return Ok(None);
    }
    let role = delegate_role(tool)?;
    if tool == "dispatch_pendev" {
        let task_id = required_task_id(tool, arguments)?;
        if let Some(closed) = outline_task(config, &task_id, &abort_signal).await? {
            say!(Done, "{closed}");
            return Ok(Some(
                json!({"agent": "PenTrace", "tool": tool, "response": closed}),
            ));
        }
    }
    let pilot = dev_state(&config.conversation.read()).pilot.clone();
    let mut user_message = build_delegate_user_message_for_role(tool, arguments, pilot.as_deref())?;
    let (mut session_name, mut persistent) = session_name(role, arguments);
    let mut tester = None;
    if tool == "ask_pentest" {
        let answer = arguments["answer"]
            .as_str()
            .filter(|v| !v.trim().is_empty());
        let question = arguments["question"].as_str().unwrap_or_default();
        let waiting = match answer {
            Some(_) => tester_turn::resume(question)?,
            None => {
                tester_turn::forget(question);
                None
            }
        };
        match (answer, waiting) {
            (Some(answer), Some((session, turn))) => {
                user_message = format!("Answer to your question:\n\n{}", answer.trim());
                (session_name, tester) = (session, Some(turn));
            }
            _ if config.settings.harness.read().reviews_branch() => {
                let (turn, suite_report) = TesterTurn::start_with_suite(config)?;
                if !suite_report.is_empty() {
                    user_message = format!("{user_message}\n\n{}", suite_report.describe());
                }
                tester = Some(turn);
            }
            _ => tester = Some(TesterTurn::start(config)?),
        }
        // In RAM, so that it can be resumed if it asks the reviewer.
        persistent = true;
    }
    let context = tester
        .as_ref()
        .map_or_else(|| config.clone(), TesterTurn::context);
    let config = &context;
    let output = run_delegate(
        config,
        tool,
        role,
        &session_name,
        persistent,
        &user_message,
        abort_signal,
    )
    .await;
    let Some(turn) = tester else {
        return output.map(Some);
    };
    if output.is_ok() && crate::infra::harness::runtime::routing::is_caller_asked() {
        let mut output = output?;
        turn.bound_output(&mut output);
        let question = arguments["question"].as_str().unwrap_or_default();
        tester_turn::wait(question, &session_name, turn);
        return Ok(Some(output));
    }
    // Its conversation is not kept: the next question starts afresh.
    dev_state_mut(&mut config.conversation.write())
        .subagent_sessions
        .remove(&session_name);
    if let Ok(dir) = crate::infra::harness::workspace::project::project_harness_dir()
        && let Ok(phase) = crate::infra::harness::board::state::current_phase(&dir)
        && let Some(phase) = crate::infra::harness::board::state::phase_session_name(phase)
    {
        let path = crate::infra::harness::runtime::pilot_session::subagent_session_path(
            &dir,
            phase,
            &session_name,
        );
        let _ = std::fs::remove_file(path);
    }
    let mut output = output?;
    turn.report(&mut output)?;
    if config.settings.harness.read().reviews_branch() {
        let _ = turn.save_review_files();
    }
    Ok(Some(output))
}

/// Here rather than up to the lead, so that no task starts without its scope. Returns why
/// the task needs no developer, if so.
async fn outline_task(
    config: &AppContext,
    task_id: &str,
    abort_signal: &Option<AbortSignal>,
) -> Result<Option<String>> {
    let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
    let task = validate_dispatch_task(&dir, task_id)?;
    let project = std::env::current_dir()?;
    if !has_usable_outline(&project, &task)
        && let Some(closed) = close_if_validation_only(
            &config.settings,
            &dir,
            &project,
            &task,
            abort_signal.clone(),
        )
        .await?
    {
        return Ok(Some(closed));
    }
    loop {
        let task =
            write_outline(config, &dir, task_id, validate_dispatch_task, abort_signal).await?;
        let signal = abort_signal.clone();
        let closed = close_if_already_done(&config.settings, &dir, &task, signal).await?;
        if closed.is_some() || has_usable_outline(&project, &task) {
            return Ok(closed);
        }
    }
}

/// Writes the outline of `task` before its deliverable can start. It never runs its command.
pub async fn trace_ahead(
    config: &AppContext,
    dir: &Path,
    task: &BacklogTask,
    abort_signal: AbortSignal,
) -> Result<()> {
    let subject = format!("{}/{}", task.deliverable, task.id);
    let signal = Some(abort_signal);
    let trace = write_outline(config, dir, &task.id, read_task, &signal);
    let trace = crate::infra::harness::runtime::routing::scope_caller(trace);
    crate::infra::harness::logs::activity::with_subject(subject, trace).await?;
    Ok(())
}

/// `read` gives the task, or refuses it.
async fn write_outline(
    config: &AppContext,
    dir: &Path,
    task_id: &str,
    read: fn(&Path, &str) -> Result<BacklogTask>,
    abort_signal: &Option<AbortSignal>,
) -> Result<BacklogTask> {
    let mut task = read(dir, task_id)?;
    let project = std::env::current_dir()?;
    if has_usable_outline(&project, &task) {
        return Ok(task);
    }
    say!(Next, "PenTrace traces the scope of {task_id}");
    let session_name = format!("outliner-{task_id}");
    let run = crate::infra::harness::board::run::deliverable_run(dir, &task.deliverable)?;
    let mut request = describe_request_with_cache(dir, &project, &task, &run.changed_since_plan)
        + &crate::infra::harness::agents::blackboard_tools::describe_deliverable_explorations(
            dir,
            &task.deliverable,
        );
    for _ in 0..MAX_OUTLINE_REQUESTS {
        let signal = abort_signal.clone();
        let tool = "dispatch_pendev";
        run_delegate(
            config,
            tool,
            "PenTrace",
            &session_name,
            true,
            &request,
            signal,
        )
        .await?;
        crate::domain::ui_port::start_line();
        task = read(dir, task_id)?;
        if is_outlined_in(&project, &task) {
            return Ok(task);
        }
        request = format!("The outline of {task_id} is not recorded: call `write_outline`.");
    }
    bail!("PenTrace did not record the outline of {task_id}, so the task was not started")
}

async fn run_delegate(
    config: &AppContext,
    tool: &str,
    role: &str,
    session_name: &str,
    persistent: bool,
    user_message: &str,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let max_rounds_before_nudge = config
        .settings
        .harness
        .read()
        .max_rounds_before_nudge_for(role);
    crate::infra::harness::logs::activity::log_event(
        &config.settings.harness,
        &crate::infra::harness::logs::activity::HarnessEvent {
            role,
            event: "delegate_start",
            tool,
            detail: &format!("delegation start to _{role}_"),
            ..Default::default()
        },
    );
    let session = run_subagent_session_with_abort(
        config,
        role,
        session_name,
        persistent,
        user_message,
        max_rounds_before_nudge,
        abort_signal.clone(),
    )
    .await;
    if session.is_err()
        && abort_signal
            .as_ref()
            .map(|s| s.aborted_ctrlc())
            .unwrap_or(false)
    {
        crate::infra::harness::logs::activity::log_event(
            &config.settings.harness,
            &crate::infra::harness::logs::activity::HarnessEvent {
                role,
                event: "interrupted",
                tool,
                detail: "CTRL+C",
                ..Default::default()
            },
        );
        return session.map(|_| Value::Null);
    }
    let (text, in_tok, cached_tok, out_tok, cost) = session?;
    crate::infra::harness::logs::activity::log_event(
        &config.settings.harness,
        &crate::infra::harness::logs::activity::HarnessEvent {
            role,
            event: "delegate_end",
            tool,
            detail: &format!(
                "delegation end, back from _{role}_, in={in_tok} cached={cached_tok} out={out_tok}"
            ),
            // Each of its rounds has its own row.
            ..Default::default()
        },
    );
    let phase = crate::infra::harness::logs::activity::current_phase()
        .or_else(|| {
            crate::infra::harness::workspace::project::project_harness_dir()
                .ok()
                .and_then(|dir| crate::infra::harness::board::state::current_phase(&dir).ok())
        })
        .and_then(crate::infra::harness::board::state::phase_session_name)
        .map(|s| s.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    Ok(json!({
        "agent": role,
        "tool": tool,
        "response": text,
        "usage": {
            "input_tokens": in_tok,
            "cached_tokens": cached_tok,
            "output_tokens": out_tok,
            "cost_usd": cost,
        },
        "session": format!("persistent-pilot_sessions/{phase}/{session_name}.json"),
    }))
}
