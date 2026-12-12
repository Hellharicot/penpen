//! The harness side of the `NativeTools` socket: pilot logging, role caps and the
//! dispatch of every harness tool.
use crate::chat::{AppContext, NativeTools};
use crate::client::{ToolCall, ToolResult};
use crate::harness::activity::log_event;
use crate::harness::assets::{HARNESS_TOOLS, harness_role_tool_cap};
use crate::harness::backlog::read_task;
use crate::harness::blackboard::{eval_blackboard_tool, is_blackboard_tool};
use crate::harness::command_runner::Job;
use crate::harness::control::{ReplPrompter, UserPrompter, eval_control_tool_in, is_control_tool};
use crate::harness::delegate::{eval_delegate_tool, is_delegate_tool};
use crate::harness::dev_state::dev_state;
use crate::harness::oracle::{
    Decision, decide, eval_git_diff, is_oracle_tool, run_command, verify_task,
};
use crate::harness::project_harness_dir;
use crate::harness::routing::{caller_pilot, enqueue_pending_message};
use crate::utils::{
    AbortSignal, IS_STDIN_TERMINAL, create_abort_signal, ensure_newline_if_needed, select_menu,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

const REFUSED: &str = "command denied by the user (NO)";

#[derive(Debug, Clone, Copy)]
pub struct HarnessTools;

#[async_trait::async_trait]
impl NativeTools for HarnessTools {
    /// Order matters: a sub-agent's question is routed to its pilot before the
    /// role cap is checked, and the cap is checked before anything runs.
    async fn try_eval(
        &self,
        context: &AppContext,
        call: &ToolCall,
        abort_signal: Option<AbortSignal>,
    ) -> Option<Value> {
        if abort_signal.as_ref().is_some_and(|v| v.aborted()) {
            return Some(json!({"error": "not run: the user interrupted"}));
        }
        log_tool_event(context, "tool_call", call, &preview(&call.arguments, 120));
        if is_question(call) {
            let question = str_argument(call, "question");
            print_intervention_banner(context, &format!("is waiting for your answer: {question}"));
        }
        if let Some(output) = route_question_to_pilot(context, call) {
            return Some(output);
        }
        if let Some(output) = refuse_outside_role_cap(context, call) {
            return Some(output);
        }
        if is_control_tool(&call.name) {
            return Some(match check_report(context, call, abort_signal).await {
                Ok(None) => eval_control(call),
                Ok(Some(refusal)) => refusal,
                Err(err) => json!({"error": err.to_string()}),
            });
        }
        if is_blackboard_tool(&call.name) {
            return Some(to_output(eval_blackboard_tool(&call.name, &call.arguments)));
        }
        if is_oracle_tool(&call.name) {
            let result = match call.name.as_str() {
                "get_git_diff" => eval_git_diff(&context.settings, &call.arguments),
                _ => eval_shell_command(context, call, abort_signal).await,
            };
            return Some(to_output(result.map(Some)));
        }
        if is_delegate_tool(&call.name) {
            return Some(delegate(context, call, abort_signal).await);
        }
        None
    }

    fn after_calls(&self, context: &AppContext, results: &[ToolResult]) {
        for result in results {
            let detail = preview(&result.output, 200);
            log_tool_event(context, "tool_result", &result.call, &detail);
        }
    }
}

fn current_pilot(context: &AppContext) -> Option<String> {
    dev_state(&context.conversation.read()).pilot.clone()
}

fn preview(value: &Value, max_chars: usize) -> String {
    let raw = value.to_string();
    match raw.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &raw[..end]),
        None => raw,
    }
}

fn log_tool_event(context: &AppContext, event: &str, call: &ToolCall, detail: &str) {
    let pilot = current_pilot(context).unwrap_or_default();
    log_event(
        &context.settings.harness,
        pilot.trim_matches('%'),
        event,
        &call.name,
        detail,
        "",
        0,
        0,
        0,
        0.0,
    );
}

fn to_output(result: Result<Option<Value>>) -> Value {
    match result {
        Ok(output) => output.unwrap_or(Value::Null),
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn str_argument<'a>(call: &'a ToolCall, name: &str) -> &'a str {
    call.arguments
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

fn is_question(call: &ToolCall) -> bool {
    call.name == "request_info" || call.name == "escalate_user"
}

fn print_intervention_banner(context: &AppContext, message: &str) {
    let pilot = current_pilot(context).unwrap_or_else(|| "%lead%".to_string());
    println!("\n───── INTERVENTION REQUIRED ─────");
    println!("{pilot} {message}");
    println!("────────────────────────────────");
}

/// A sub-agent never blocks on the user: its question is queued for the pilot
/// that called it.
fn route_question_to_pilot(context: &AppContext, call: &ToolCall) -> Option<Value> {
    if !is_question(call) {
        return None;
    }
    let pilot = caller_pilot()?;
    if current_pilot(context).as_deref() == Some(pilot.as_str()) {
        return None;
    }
    let question = str_argument(call, "question");
    enqueue_pending_message(&format!("[request_info from {pilot}] {question}"));
    Some(json!({
        "routed_to": pilot,
        "status": "pending",
        "answer": "(question forwarded to the pilot; its answer will be injected on the next turn)"
    }))
}

/// Fail-closed: with an active pilot, a harness tool must be in that role's cap.
fn refuse_outside_role_cap(context: &AppContext, call: &ToolCall) -> Option<Value> {
    let name = call.name.as_str();
    if !HARNESS_TOOLS.contains(&name) {
        return None;
    }
    let pilot = current_pilot(context)?;
    if harness_role_tool_cap(pilot.trim_matches('%')).contains(&name) {
        return None;
    }
    Some(json!({"error": format!(
        "Tool `{name}` is not declared for the current role `{pilot}` (role cap enforced, fail-closed)"
    )}))
}

/// An agent saying that a task is done is not enough. Returns why it is refused, if so.
async fn check_report(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    if call.name != "report_task" || str_argument(call, "status") != "done" {
        return Ok(None);
    }
    let task = read_task(&project_harness_dir()?, str_argument(call, "task_id"))?;
    let project = std::env::current_dir().context("Unable to read current directory")?;
    verify_task(&context.settings, &project, &task, abort_signal).await
}

fn eval_control(call: &ToolCall) -> Value {
    let Ok(dir) = project_harness_dir() else {
        return json!({"error": format!("Unable to evaluate control tool `{}`", call.name)});
    };
    eval_control_tool_in(&dir, &mut ReplPrompter, &call.name, &call.arguments)
        .unwrap_or_else(|err| json!({"error": err.to_string()}))
}

/// CTRL+C stops the sub-agent only, so it gets a signal of its own. The user then tells
/// the pilot how to go on, or stops it too.
async fn delegate(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Value {
    let signal = create_abort_signal();
    let result =
        eval_delegate_tool(context, &call.name, &call.arguments, Some(signal.clone())).await;
    if result.is_ok() || !signal.aborted_ctrlc() {
        return to_output(result);
    }
    let pilot = current_pilot(context).unwrap_or_default();
    print!("{}", ensure_newline_if_needed());
    println!(
        "⏸ sub-agent interrupted ({}), its session is kept.",
        call.name
    );
    let question = format!("Message for {pilot} (Enter to stop it too):");
    let message = spawn_blocking(move || ReplPrompter.prompt(&question)).await;
    let mut output = json!({
        "interrupted": format!(
            "The user stopped the sub-agent. Calling `{}` again resumes its session.",
            call.name
        ),
    });
    match message {
        Ok(Ok(text)) if !text.trim().is_empty() => output["user_message"] = text.trim().into(),
        _ => {
            if let Some(signal) = abort_signal {
                signal.set_ctrlc();
            }
        }
    }
    output
}

async fn eval_shell_command(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let line = str_argument(call, "command").to_string();
    let cwd = std::env::current_dir().context("Unable to read current directory")?;
    let decision = decide(&context.settings.harness.read(), &cwd, &call.name, &line);
    let mut warning = None;
    let job = match decision {
        Decision::Run(plan) => Job::Plan(plan),
        Decision::Refuse(reason) => bail!("Command not run: {reason}"),
        Decision::Ask(reason) => {
            if let Some(refusal) = ask_authorization(context, call, &line, &reason).await {
                return Ok(refusal);
            }
            if call.name == "run_oracle" && line.contains(['|', ';']) {
                warning = Some(
                    "`|`, `||` and `;` can hide a failure: check the output, not only `exit_code`",
                );
            }
            Job::Approved { line, cwd }
        }
    };
    let timeout_secs = call.arguments.get("timeout_secs").and_then(|v| v.as_u64());
    let mut output = run_command(&context.settings, job, timeout_secs, abort_signal).await?;
    if let Some(warning) = warning {
        output["warning"] = warning.into();
    }
    Ok(output)
}

/// Control characters could hide a part of the command from the user.
fn printable(line: &str) -> String {
    line.chars()
        .map(|c| {
            if c.is_control() && c != '\n' {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}

/// Returns the refusal, if any. Only an explicit yes allows the command: without a TTY,
/// or if the menu is cancelled, the answer is no.
async fn ask_authorization(
    context: &AppContext,
    call: &ToolCall,
    line: &str,
    reason: &str,
) -> Option<Value> {
    if !*IS_STDIN_TERMINAL {
        return Some(json!({"error": REFUSED, "reason": reason}));
    }
    let tool = call.name.clone();
    print_intervention_banner(
        context,
        &format!(
            "wants to run ({tool}):\n\n{}\n\nNot automatic: {reason}.",
            printable(line)
        ),
    );
    let decision = spawn_blocking(move || {
        select_menu(
            &format!("{tool}: allow this command to run?"),
            vec![
                // First, as Enter picks it.
                "❌ deny  [default]".to_string(),
                "✅ allow".to_string(),
                "✏️ clarify".to_string(),
            ],
        )
    })
    .await;
    match decision {
        Ok(Some(1)) => None,
        Ok(Some(2)) => {
            let feedback =
                spawn_blocking(|| ReplPrompter.prompt("Clarification to send to the model:")).await;
            match feedback {
                Ok(Ok(text)) if !text.trim().is_empty() => Some(json!({
                    "error": "command denied",
                    "user_feedback": text.trim(),
                })),
                _ => Some(json!({"error": REFUSED})),
            }
        }
        _ => Some(json!({"error": REFUSED})),
    }
}

#[cfg(test)]
mod tests {
    use super::HarnessTools;
    use crate::chat::{AppContext, eval_tool_calls};
    use crate::client::ToolCall;
    use crate::harness::dev_state::dev_state_mut;
    use crate::utils::create_abort_signal;

    use serde_json::{Value, json};

    use std::sync::Arc;

    fn test_config() -> AppContext {
        AppContext::default().with_native_tools(Arc::new(HarnessTools))
    }

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall::new(name.to_string(), args, Some(format!("id-{name}")))
    }

    #[tokio::test]
    async fn harness_tool_outside_role_cap_is_refused() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("ask_explorer", json!({"question": "x"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        let err = results[0].output["error"].as_str().unwrap();
        assert!(
            err.contains("not declared for the current role"),
            "err: {err}"
        );
        assert!(err.contains("ask_explorer"), "err: {err}");
        assert!(err.contains("%dev%"), "err: {err}");
        assert!(err.contains("fail-closed"), "err: {err}");
    }

    #[tokio::test]
    async fn run_oracle_write_command_requires_authorization() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call(
                "run_write",
                json!({"command": "echo x | tee /tmp/penpen-teeT > /dev/null     && echo done &"}),
            )],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].output["error"].as_str().unwrap(),
            "command denied by the user (NO)"
        );
    }

    #[tokio::test]
    async fn a_command_runs_or_says_why_not() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        for (line, key, expected) in [
            ("echo ok | cat", "output", "ok\n"),
            (
                "echo $(echo no)",
                "error",
                "Command not run: it runs a command inside another one",
            ),
        ] {
            let calls = vec![call("run_read", json!({"command": line}))];
            let results = eval_tool_calls(&config, calls, None).await.unwrap();
            assert_eq!(results[0].output[key], expected, "{line}");
        }
    }

    #[tokio::test]
    async fn nothing_more_runs_after_an_interruption() {
        let signal = create_abort_signal();
        signal.set_ctrlc();
        let calls = vec![call("run_read", json!({"command": "echo no"}))];
        let results = eval_tool_calls(&test_config(), calls, Some(signal))
            .await
            .unwrap();
        assert_eq!(results[0].output["error"], "not run: the user interrupted");
    }

    #[test]
    fn all_39_harness_tools_are_dispatched_internally() {
        // Otherwise it would fall through to the external executor.
        for name in crate::harness::assets::HARNESS_TOOLS {
            let internal = crate::harness::control::is_control_tool(name)
                || crate::harness::blackboard::is_blackboard_tool(name)
                || crate::harness::oracle::is_oracle_tool(name)
                || crate::harness::delegate::is_delegate_tool(name)
                || name == "web_search";
            assert!(internal, "harness tool `{name}` not dispatched internally");
        }
    }

    #[tokio::test]
    async fn request_info_from_subagent_is_routed_to_caller_pilot() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        crate::harness::routing::set_caller_pilot(Some("%lead%".to_string()));
        let before = crate::harness::routing::pending_count();
        let results = eval_tool_calls(
            &config,
            vec![call("request_info", json!({"question": "which approach?"}))],
            None,
        )
        .await
        .unwrap();
        crate::harness::routing::set_caller_pilot(None);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].output["routed_to"], "%lead%");
        assert_eq!(results[0].output["status"], "pending");
        assert_eq!(crate::harness::routing::pending_count(), before + 1);
        let drained = crate::harness::routing::drain_pending_messages();
        assert!(
            drained
                .last()
                .unwrap()
                .contains("[request_info from %lead%] which approach?")
        );
    }
}
