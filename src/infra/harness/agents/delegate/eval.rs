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
    invalidate_outline, is_outlined_in, is_speculative_fresh, refresh_outline_commit,
};
use crate::infra::harness::agents::tester_turn::TesterTurn;
use crate::infra::harness::board::backlog::{BacklogTask, validate_dispatch_task};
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
        match (answer, crate::infra::harness::agents::tester_turn::resume()) {
            (Some(answer), Some((session, turn))) => {
                user_message = format!("Answer to your question:\n\n{}", answer.trim());
                (session_name, tester) = (session, Some(turn));
            }
            // A new question: a tester that waited for another answer is thrown away.
            _ => tester = Some(TesterTurn::start(config)?),
        }
        // In RAM, so that it can be resumed if it asks the reviewer.
        persistent = true;
    }
    let output = if tool == "dispatch_pendev" {
        let task_id = required_task_id(tool, arguments)?;
        run_dev_with_speculation(
            config,
            tool,
            role,
            &session_name,
            persistent,
            &user_message,
            &task_id,
            abort_signal,
        )
        .await
    } else {
        run_delegate(
            config,
            tool,
            role,
            &session_name,
            persistent,
            &user_message,
            abort_signal,
        )
        .await
    };
    let Some(turn) = tester else {
        return output.map(Some);
    };
    if output.is_ok() && crate::infra::harness::runtime::routing::is_caller_asked() {
        let mut output = output?;
        turn.bound_output(&mut output);
        crate::infra::harness::agents::tester_turn::wait(&session_name, turn);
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
    let mut task = validate_dispatch_task(&dir, task_id)?;
    let project = std::env::current_dir()?;
    if !is_outlined_in(&project, &task) && refresh_outline_commit(&dir, &project, task_id)? {
        crate::infra::harness::logs::activity::log_event(
            &config.settings.harness,
            &crate::infra::harness::logs::activity::HarnessEvent {
                role: "PenTrace",
                event: "speculative_reused",
                detail: task_id,
                ..Default::default()
            },
        );
        say!(
            Next,
            "PenTrace reused fresh speculative outline for {task_id}"
        );
        task = validate_dispatch_task(&dir, task_id)?;
    }
    if !is_outlined_in(&project, &task)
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
        let task = write_outline(config, &dir, task_id, false, abort_signal).await?;
        let signal = abort_signal.clone();
        let closed = close_if_already_done(&config.settings, &dir, &task, signal).await?;
        if closed.is_some() || is_outlined_in(&project, &task) {
            return Ok(closed);
        }
    }
}

/// Traces `task_id` speculatively while the previous task is coded. Never runs the task's
/// oracle or edits the worktree; discards the outline only if a global write or a write to one
/// of its snapshotted files occurred while tracing so saved blob hashes always match what
/// PenTrace read.
pub async fn speculate_outline(
    config: &AppContext,
    task_id: &str,
    abort_signal: AbortSignal,
) -> Result<()> {
    let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
    let project = std::env::current_dir()?;
    let task = validate_dispatch_task(&dir, task_id)?;
    if crate::infra::harness::board::attempts::scope_gap(task_id).is_some()
        || is_outlined_in(&project, &task)
        || is_speculative_fresh(&project, &task)
    {
        return Ok(());
    }
    let subject = format!("{}/{}", task.deliverable, task.id);
    let gen_before = crate::infra::harness::board::lock::worktree_gen();
    let traced = crate::infra::harness::logs::activity::with_subject(
        subject.clone(),
        write_outline(config, &dir, task_id, true, &Some(abort_signal)),
    )
    .await?;
    let paths: Vec<&str> = traced
        .run
        .outline
        .as_ref()
        .map(|outline| outline.blobs.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let conflict = crate::infra::harness::board::lock::worktree_conflict_since(gen_before, paths);
    let (event, detail) = match conflict.as_deref() {
        Some(reason) => ("speculative_discarded", reason),
        None => ("speculative_kept", task_id),
    };
    crate::infra::harness::logs::activity::with_subject(subject, async {
        crate::infra::harness::logs::activity::log_event(
            &config.settings.harness,
            &crate::infra::harness::logs::activity::HarnessEvent {
                role: "PenTrace",
                event,
                detail,
                ..Default::default()
            },
        );
    })
    .await;
    if conflict.is_some() {
        invalidate_outline(&dir, task_id)?;
    }
    Ok(())
}

async fn write_outline(
    config: &AppContext,
    dir: &Path,
    task_id: &str,
    speculative: bool,
    abort_signal: &Option<AbortSignal>,
) -> Result<BacklogTask> {
    let mut task = validate_dispatch_task(dir, task_id)?;
    let project = std::env::current_dir()?;
    if is_outlined_in(&project, &task) {
        return Ok(task);
    }
    if speculative {
        say!(Next, "PenTrace speculatively traces {task_id}");
    } else {
        say!(Next, "PenTrace traces the scope of {task_id}");
    }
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
        task = validate_dispatch_task(dir, task_id)?;
        if is_outlined_in(&project, &task) {
            return Ok(task);
        }
        request = format!("The outline of {task_id} is not recorded: call `write_outline`.");
    }
    bail!("PenTrace did not record the outline of {task_id}, so the task was not started")
}

#[expect(
    clippy::too_many_arguments,
    reason = "forwards run_delegate arguments alongside task_id"
)]
async fn run_dev_with_speculation(
    config: &AppContext,
    tool: &str,
    role: &str,
    session_name: &str,
    persistent: bool,
    user_message: &str,
    task_id: &str,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let enabled = config.settings.harness.read().speculative_trace;
    let next_id = if enabled {
        crate::infra::harness::workspace::project::project_harness_dir()
            .ok()
            .and_then(|dir| {
                let cur = validate_dispatch_task(&dir, task_id).ok()?;
                crate::infra::harness::board::backlog::next_speculative_task_in(
                    &dir,
                    Some(&cur.deliverable),
                    task_id,
                )
                .ok()
                .flatten()
                .map(|t| (dir, t.id.clone()))
            })
    } else {
        None
    };
    let Some((dir, next_id)) = next_id else {
        return run_delegate(
            config,
            tool,
            role,
            session_name,
            persistent,
            user_message,
            abort_signal,
        )
        .await;
    };
    let spec_config = crate::infra::harness::runtime::lanes::lane_context(config);
    let spec_abort = crate::base::create_abort_signal();
    let spec_abort_fwd = spec_abort.clone();
    let outer_abort = abort_signal.clone();
    let dev_fut = run_delegate(
        config,
        tool,
        role,
        session_name,
        persistent,
        user_message,
        abort_signal.clone(),
    );
    let spec_fut = async move {
        let forward = async {
            if let Some(ref outer) = outer_abort {
                crate::base::wait_abort_signal(outer).await;
                spec_abort_fwd.set_ctrlc();
            }
            std::future::pending::<()>().await
        };
        let work = crate::infra::harness::runtime::routing::scope_caller(speculate_outline(
            &spec_config,
            &next_id,
            spec_abort_fwd.clone(),
        ));
        let res = tokio::select! {
            res = work => res,
            _ = forward => unreachable!(),
        };
        if let Err(err) = res {
            // Speculation is best-effort: never fail the active task because of it.
            say!(Next, "speculative trace for {next_id} skipped: {err}");
        }
    };
    tokio::pin!(dev_fut);
    tokio::pin!(spec_fut);
    let mut spec_done = false;
    let dev_res = loop {
        tokio::select! {
            res = &mut dev_fut => break res,
            () = &mut spec_fut, if !spec_done => { spec_done = true; }
        }
    };
    if !spec_done {
        let stopped = abort_signal.as_ref().is_some_and(|s| s.aborted());
        let finished_ok = dev_res.is_ok()
            && !stopped
            && crate::infra::harness::board::backlog::read_task(&dir, task_id)
                .is_ok_and(|t| t.status() == crate::infra::harness::board::run::TaskStatus::Done);
        if !finished_ok {
            spec_abort.set_ctrlc();
        }
        spec_fut.await;
    }
    dev_res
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
