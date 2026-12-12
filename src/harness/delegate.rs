//! Inter-agent delegation of the harness:
//!
//! - `ask_explorer`, `dispatch_backlogger`, `ask_tester`, `ask_fixer`, `dispatch_dev`:
//!   open the sub-session of the role (one per phase and role, persisted under
//!   `pilot_sessions/<phase>/<role>.yaml`), build the role's system prompt from the
//!   embedded assets with the tools filtered by `harness_role_tool_cap` /
//!   `filter_tools_for_role`, loop over LLM calls + tool calls until the final
//!   answer, and report the answer + the token usage (DEV state `usage`).
//!
//! **No recursion**: a sub-agent never has access to the delegation tools
//! (`ask_*`, `dispatch_*` are removed from its tool list, and `delegate_agent`
//! is never exposed).
//!
//! The dispatch happens in `chat::eval_tool_calls`, like the Blackboard and
//! oracle tools.
use crate::chat::{AppContext, eval_tool_calls, patch_messages};
use crate::client::{
    ChatCompletionsData, FunctionDeclaration, Message, MessageContent, MessageRole, Model,
    ModelType, SseHandler, init_client,
};
use crate::harness::assets::{
    agent_card, agent_messages, filter_tools_for_role, harness_role_tool_cap, harness_tool_schema,
};
use crate::harness::dev_state::{dev_state, dev_state_mut};
use crate::harness::routing::{drain_pending_messages, format_pending_for_pilot, is_aborted};
use crate::render::render_stream;
use crate::utils::{AbortSignal, wait_abort_signal};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::sync::mpsc::unbounded_channel;

type SubagentFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(String, u64, u64, u64)>> + Send + 'a>,
>;

/// Names of the harness's native delegation tools.
pub const DELEGATE_TOOLS: [&str; 5] = [
    "ask_explorer",
    "dispatch_backlogger",
    "ask_tester",
    "ask_fixer",
    "dispatch_dev",
];

/// Target role of a delegation tool.
fn delegate_role(tool: &str) -> Result<&'static str> {
    match tool {
        "ask_explorer" => Ok("explorer"),
        "dispatch_backlogger" => Ok("backlogger"),
        "ask_tester" => Ok("tester"),
        "ask_fixer" => Ok("fixer"),
        "dispatch_dev" => Ok("dev"),
        other => bail!("Not a delegation tool: {other}"),
    }
}

/// `true` if `name` is one of the native delegation tools.
pub fn is_delegate_tool(name: &str) -> bool {
    DELEGATE_TOOLS.contains(&name)
}

/// Delegation tools to remove from a sub-agent's list (anti-recursion).
fn is_delegate_tool_name(name: &str) -> bool {
    is_delegate_tool(name)
}

/// `true` if `role` is a pilot role (can delegate, so it keeps its
/// `ask_*`/`dispatch_*` tools): specifier, auditor, planner, lead.
pub fn is_pilot_role(role: &str) -> bool {
    matches!(role, "specifier" | "auditor" | "planner" | "lead")
}

/// Builds the role's system prompt: agent card + embedded messages.
///
/// Returns an error if the role is unknown to the embedded assets.
pub fn build_subagent_system_prompt(role: &str) -> Result<String> {
    let card = agent_card(role).ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    let messages =
        agent_messages(role).ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    Ok(format!("{card}\n\n{messages}"))
}

/// Builds the list of a sub-agent's function declarations:
/// role cap filtered by `requested`, **minus** the delegation tools
/// (no recursion), resolved to embedded schemas when native.
pub fn build_subagent_functions(
    role: &str,
    requested: &[&str],
    available: &[FunctionDeclaration],
) -> Vec<FunctionDeclaration> {
    let cap = harness_role_tool_cap(role);
    let kept = filter_tools_for_role(role, requested);
    let mut out = vec![];
    for name in kept {
        if !is_pilot_role(role) && is_delegate_tool_name(name) {
            continue; // anti-recursion: never any delegation in a non-pilot sub-agent
        }
        if let Some(schema) = harness_tool_schema(name)
            && let Ok(decl) = serde_yaml_ng::from_str::<FunctionDeclaration>(schema)
        {
            out.push(decl);
            continue;
        }
        if let Some(decl) = available.iter().find(|d| d.name == name) {
            out.push(decl.clone());
        }
    }
    // Deterministic sort for test reproducibility.
    out.sort_by(|a, b| a.name.cmp(&b.name));
    let _ = cap;
    out
}

/// Extracts the required `task_id` of a `dispatch_dev`/`ask_fixer` tool call:
/// explicit error if missing or empty.
fn required_task_id(tool: &str, arguments: &Value) -> Result<String> {
    arguments
        .get("task_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `task_id` for {tool}"))
}

/// Builds the user message of a delegation:
/// - `dispatch_dev` / `ask_fixer`: **required** `task_id`, validated against
///   `backlog.yaml` (existing task, `pending`/`blocked`, `depends_on`
///   resolved); the context (title/description/oracle/dependencies/notes) is
///   built by the harness from `backlog.yaml`, never by the caller;
/// - other delegation tools: free-form `question`.
pub fn build_delegate_user_message(tool: &str, arguments: &Value) -> Result<String> {
    match tool {
        "dispatch_dev" | "ask_fixer" => {
            let task_id = required_task_id(tool, arguments)?;
            let dir = crate::harness::project_harness_dir()?;
            let task = crate::harness::backlog::validate_dispatch_task(&dir, &task_id)?;
            Ok(crate::harness::backlog::build_task_context(&task))
        }
        _ => {
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for {tool}")
                })?;
            Ok(question.to_string())
        }
    }
}

/// Main loop of a sub-session: LLM calls + tool calls until the final
/// answer (without tool calls).
///
/// `max_rounds` bounds the loop (safety against infinite loops).
/// Variant without `AbortSignal`, deliberately kept as an API for unit
/// tests (production calls go through
/// `run_subagent_session_with_abort` with the global signal).
#[allow(dead_code)]
pub fn run_subagent_session<'a>(
    config: &'a AppContext,
    role: &'a str,
    user_message: &'a str,
    max_rounds: i64,
) -> SubagentFuture<'a> {
    run_subagent_session_with_abort(config, role, user_message, max_rounds, None)
}

/// Variant with `AbortSignal`: the global signal is propagated to the
/// sub-agent loop to cancel the LLM call + tools in progress.
pub fn run_subagent_session_with_abort<'a>(
    config: &'a AppContext,
    role: &'a str,
    user_message: &'a str,
    max_rounds: i64,
    abort_signal: Option<AbortSignal>,
) -> SubagentFuture<'a> {
    Box::pin(async move {
        // Temporary session persisted per role and per phase, reloaded on
        // resume and accumulated on each call (never in `sessions/`,
        // persisted under `pilot_sessions/<phase>/<role>.yaml`).
        let harness_dir = crate::harness::project_harness_dir().ok();
        let phase_name = harness_dir.as_ref().and_then(|dir| {
            crate::harness::state::current_phase(dir)
                .ok()
                .and_then(crate::harness::pilot_session::phase_session_name)
                .map(|s| s.to_string())
        });
        // 1. Resolve the role's session: RAM first, then disk.
        let mut session = {
            let cfg = config.conversation.read();
            dev_state(&cfg).subagent_sessions.get(role).cloned()
        };
        if session.is_none() {
            session = harness_dir
                .as_ref()
                .zip(phase_name.as_ref())
                .and_then(|(dir, phase)| {
                    crate::harness::pilot_session::load_subagent_session(dir, phase, role)
                });
        }
        let mut session = session.unwrap_or_default();
        session.set_save_session(Some(false));
        // Anti-duplication guard: the system prompt is only pushed if the
        // reloaded session is empty (resume after PenPen was closed).
        if session.messages_mut().is_empty() {
            let system_prompt = build_subagent_system_prompt(role)?;
            session.push_message(Message::new(
                MessageRole::System,
                MessageContent::Text(system_prompt),
            ));
        }
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text(user_message.to_string()),
        ));
        // 2. Loop on the persistent session (accumulated user+assistant):
        // work on a copy taken out of the map during the call (the write guard
        // is not Send, so it is never held across an .await).
        let mut session = session;
        let result = run_subagent_session_inner(
            config,
            role,
            session.messages_mut(),
            max_rounds,
            abort_signal,
        )
        .await;
        let result = match result {
            Ok((text, in_tok, cached_tok, out_tok, _new)) => {
                if !text.is_empty() {
                    session.push_message(Message::new(
                        MessageRole::Assistant,
                        MessageContent::Text(text.clone()),
                    ));
                }
                Ok((text, in_tok, cached_tok, out_tok))
            }
            Err(e) => Err(e),
        };
        dev_state_mut(&mut config.conversation.write())
            .subagent_sessions
            .insert(role.to_string(), session);
        // 3. On exit (success AND error/abort): persist the session so the
        // history is not lost.
        if let (Some(dir), Some(phase)) = (harness_dir.as_ref(), phase_name.as_ref()) {
            let cfg = config.conversation.read();
            if let Some(session) = dev_state(&cfg).subagent_sessions.get(role) {
                let _ =
                    crate::harness::pilot_session::save_subagent_session(dir, phase, role, session);
            }
        }
        let (text, in_tok, cached_tok, out_tok) = result?;
        Ok((text, in_tok, cached_tok, out_tok))
    })
}
/// Builds a sub-agent's LLM request: propagates the `stream` flag of the
/// global config so that harness agents stream like CHAT mode when
/// `stream: true`.
pub fn build_subagent_completion_data(
    config: &AppContext,
    messages: &[Message],
    functions: &[FunctionDeclaration],
) -> ChatCompletionsData {
    let (stream, temperature, top_p) = {
        let cfg = config.conversation.read();
        // Temperature/top_p from the active pilot's agent override.
        (
            cfg.settings.run.read().stream,
            dev_state(&cfg).pilot_temperature,
            dev_state(&cfg).pilot_top_p,
        )
    };
    ChatCompletionsData {
        messages: messages.to_vec(),
        temperature,
        top_p,
        functions: if functions.is_empty() {
            None
        } else {
            Some(functions.to_vec())
        },
        stream,
    }
}

/// Max number of attempts for a sub-agent LLM call
/// (1 initial attempt + 2 retries).
const LLM_MAX_ATTEMPTS: u32 = 3;
/// Short backoff between retries (500ms after the 1st error, 1s after the 2nd).
const LLM_RETRY_BACKOFF_MS: [u64; 2] = [500, 1000];

/// `true` if the error is transient and deserves a retry:
/// network (connection), timeout, or HTTP 5xx. Never retries on HTTP 4xx.
fn is_transient_llm_error(err: &anyhow::Error) -> bool {
    static STATUS_RE: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"status: (\d{3})").unwrap());
    let mut saw_5xx = false;
    for cause in err.chain() {
        if let Some(req_err) = cause.downcast_ref::<reqwest::Error>()
            && (req_err.is_timeout() || req_err.is_connect())
        {
            return true; // network / timeout
        }
        let msg = cause.to_string();
        for cap in STATUS_RE.captures_iter(&msg) {
            if let Some(m) = cap.ok().and_then(|c| c.get(1))
                && let Ok(code) = m.as_str().parse::<u16>()
            {
                if (500..600).contains(&code) {
                    saw_5xx = true;
                } else if (400..500).contains(&code) {
                    return false; // 4xx: never retry
                }
            }
        }
    }
    saw_5xx
}

/// One sub-agent LLM call as an SSE stream (a single attempt).
async fn subagent_stream_once(
    client: &dyn crate::client::Client,
    config: &AppContext,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::client::ChatCompletionsOutput> {
    let (tx, rx) = unbounded_channel();
    let signal = abort_signal.unwrap_or_else(crate::utils::create_abort_signal);
    let mut handler = SseHandler::new(tx, signal.clone());
    let (send_ret, render_ret) = tokio::join!(
        async {
            tokio::select! {
                ret = client.chat_completions_streaming(&mut handler, data) => {
                    handler.done();
                    ret
                }
                _ = wait_abort_signal(&signal) => {
                    handler.done();
                    Ok(())
                }
            }
        },
        render_stream(rx, &config.settings.display, signal.clone()),
    );
    if handler.abort().aborted() {
        bail!("Sub-agent interrupted (CTRL+C)");
    }
    render_ret?;
    send_ret.context("Sub-agent chat-completions streaming call failed")?;
    let (text, tool_calls, usage) = handler.take_with_usage();
    Ok(crate::client::ChatCompletionsOutput {
        text,
        tool_calls,
        id: None,
        input_tokens: usage.map(|(i, _, _)| i),
        output_tokens: usage.map(|(_, _, o)| o),
        cached_tokens: usage.map(|(_, c, _)| c),
    })
}

/// Calls a sub-agent's LLM honoring the global `stream` flag:
/// if `stream` is on, goes through the SSE stream (with live rendering) and
/// rebuilds a `ChatCompletionsOutput` from the handler; otherwise falls back
/// to the non-streaming call.
///
/// 2 retries (3 attempts max) on transient errors only
/// (network, timeout, HTTP 5xx, never 4xx), with a 500ms then 1s backoff,
/// whether the call is streaming or not. Each retry is logged (`llm_retry`).
async fn subagent_chat_completions(
    client: &dyn crate::client::Client,
    config: &AppContext,
    role: &str,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::client::ChatCompletionsOutput> {
    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        let result = if !data.stream {
            client
                .chat_completions(data.clone())
                .await
                .context("Failed to call chat-completions api")
                .context("Sub-agent chat-completions call failed")
        } else {
            subagent_stream_once(client, config, data.clone(), abort_signal.clone()).await
        };
        match result {
            Ok(output) => return Ok(output),
            Err(e) => {
                if attempt < LLM_MAX_ATTEMPTS && is_transient_llm_error(&e) {
                    let backoff = LLM_RETRY_BACKOFF_MS[(attempt - 1) as usize];
                    crate::harness::activity::log_event(
                        &config.settings.harness,
                        role,
                        "llm_retry",
                        "",
                        &format!(
                            "attempt {attempt}/{LLM_MAX_ATTEMPTS} — transient error: {e} — retrying in {backoff}ms"
                        ),
                        &client.model().id(),
                        0,
                        0,
                        0,
                        0.0,
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(backoff)).await;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// Sets `dev_pilot = %{role}%` while `f` runs, then restores the previous
/// value on exit, even if `f` returns an error (propagated through the
/// return value, not through `?`). During the `eval_tool_calls` of a
/// sub-session, the pilot must be the sub-agent, otherwise the role's tools
/// (e.g. `add_task` for `%backlogger%`) are denied.
#[allow(dead_code)]
pub(crate) fn with_subagent_pilot<R>(config: &AppContext, role: &str, f: impl FnOnce() -> R) -> R {
    let saved_pilot = dev_state(&config.conversation.read()).pilot.clone();
    crate::harness::set_dev_pilot(config, &format!("%{role}%"));
    let res = f();
    dev_state_mut(&mut config.conversation.write()).pilot = saved_pilot;
    res
}

/// RAII guard: restores `dev_pilot` on `Drop`, so on normal exit as well as
/// on an error propagated by `?` in an async function.
struct SubagentPilotGuard {
    config: AppContext,
    saved_pilot: Option<String>,
}

impl SubagentPilotGuard {
    fn new(config: &AppContext, role: &str) -> Self {
        let saved_pilot = dev_state(&config.conversation.read()).pilot.clone();
        crate::harness::set_dev_pilot(config, &format!("%{role}%"));
        // The calling pilot (saved_pilot) is exposed globally so that a
        // sub-agent's request_info/escalate_user route to it.
        crate::harness::routing::set_caller_pilot(saved_pilot.clone());
        Self {
            config: config.clone(),
            saved_pilot,
        }
    }
}

impl Drop for SubagentPilotGuard {
    fn drop(&mut self) {
        dev_state_mut(&mut self.config.conversation.write()).pilot = self.saved_pilot.clone();
        crate::harness::routing::set_caller_pilot(None);
    }
}

/// Inner loop of a sub-session: operates on `messages` (provided by the
/// caller) and returns the final text, the usage and the new messages, i.e.
/// those added to the session (assistant tool_calls, tool results, pending
/// messages), so the caller can accumulate them in its own persistent
/// session.
pub(crate) async fn run_subagent_session_inner(
    config: &AppContext,
    role: &str,
    messages: &mut Vec<Message>,
    max_rounds: i64,
    abort_signal: Option<AbortSignal>,
) -> Result<(String, u64, u64, u64, Vec<Message>)> {
    // `agents/%role%/config.yaml` override of the sub-agent (model +
    // temperature + top_p), otherwise the global dev_model.
    crate::harness::load_pilot_agent_override(config, &format!("%{role}%"));
    let model = {
        let cfg = config.conversation.read();
        let model_id = dev_state(&cfg)
            .pilot_model
            .clone()
            .unwrap_or_else(|| cfg.dev_model_id().to_string());
        Model::retrieve_model(&cfg.settings.providers.read(), &model_id, ModelType::Chat)
            .context("Unable to resolve dev model for sub-agent")?
    };
    let client = init_client(&config.settings.providers, model.clone())?;

    // Sub-agent tools: role cap, never any delegation (anti-recursion).
    let requested: Vec<&str> = harness_role_tool_cap(role).to_vec();
    let functions = {
        let cfg = config.conversation.read();
        build_subagent_functions(
            role,
            &requested,
            cfg.tool_registry.read().functions.declarations(),
        )
    };

    let mut new_messages: Vec<Message> = Vec::new();
    let mut total_in = 0u64;
    let mut total_cached = 0u64;
    let mut total_out = 0u64;
    let mut final_text = String::new();

    // During the whole round loop, the active pilot is the sub-agent
    // (RAII guard, restored on normal exit AND on error).
    let _pilot_guard = SubagentPilotGuard::new(config, role);
    // `max_rounds < 0` = unlimited (no bound, CTRL+C is the only stop).
    let mut round: i64 = 0;
    // `completed` distinguishes a normal exit (final answer without tool
    // calls) from an exit caused by reaching `max_rounds`.
    let mut completed = false;
    loop {
        if max_rounds >= 0 && round >= max_rounds {
            break;
        }
        let _round = round;
        round += 1;
        // A global CTRL+C cancels the sub-agent in progress.
        if let Some(ref signal) = abort_signal
            && is_aborted(signal)
        {
            bail!("Sub-agent `%{role}%` interrupted (CTRL+C)");
        }
        let system_prompt_date = config.settings.run.read().system_prompt_date;
        patch_messages(messages, &model, system_prompt_date);
        let data = build_subagent_completion_data(config, messages, &functions);
        // CTRL+C: interrupts the current agent without leaving the process;
        // the request in progress is cancelled and control returns to the pilot.
        let output = tokio::select! {
            biased;
            _ = tokio::signal::ctrl_c() => {
                println!("⏸ interrupted — back to the pilot");
                if let Some(ref signal) = abort_signal {
                    signal.set_ctrlc();
                }
                bail!("Sub-agent `%{role}%` interrupted (CTRL+C)")
            }
            ret = subagent_chat_completions(&*client, config, role, data, abort_signal.clone()) => {
                ret.context("Sub-agent chat-completions call failed")?
            }
        };
        if let (Some(in_tok), Some(out_tok)) = (output.input_tokens, output.output_tokens) {
            total_in += in_tok;
            total_out += out_tok;
            total_cached += output.cached_tokens.unwrap_or(0);
            // `llm_round` log per round (usage + cost via Model::calculate_cost).
            let cached = output.cached_tokens.unwrap_or(0);
            let cost = model.calculate_cost(in_tok, cached, out_tok).unwrap_or(0.0);
            crate::harness::activity::log_event(
                &config.settings.harness,
                role,
                "llm_round",
                "",
                &format!("round {_round}"),
                &model.id(),
                in_tok,
                cached,
                out_tok,
                cost,
            );
        }
        if output.tool_calls.is_empty() {
            final_text = output.text;
            completed = true;
            break;
        }
        // Tool call loop: evaluated inside the sub-session.
        // The visible log of each tool call is done by eval_tool_calls
        // (single display point, src/function.rs), so no double display.
        let results = eval_tool_calls(config, output.tool_calls.clone(), abort_signal.clone())
            .await
            .context("Sub-agent tool call evaluation failed")?;
        // The assistant ToolCalls message embeds the tool_results: each
        // client (mistral, openai, claude, bedrock, vertexai) generates the
        // assistant tool_calls + tool results pair itself from this message.
        // No separate `MessageRole::Tool` message is pushed: mistral.rs
        // does not handle this role and would emit it as `{"role":"user",...}`,
        // which breaks the tool_calls/tool sequence expected by the API.
        // Fallback: if `results` is empty (`is_all_null` case of
        // eval_tool_calls), dummy ToolResults are rebuilt from
        // `output.tool_calls` to keep tool_calls non-empty.
        let results = if results.is_empty() {
            output
                .tool_calls
                .iter()
                .map(|call| crate::client::ToolResult::new(call.clone(), json!("DONE")))
                .collect()
        } else {
            results
        };
        let assistant_msg = Message::new(
            MessageRole::Assistant,
            MessageContent::ToolCalls(crate::client::MessageContentToolCalls::new(
                results,
                output.text.clone(),
            )),
        );
        messages.push(assistant_msg.clone());
        new_messages.push(assistant_msg);
        // When the sub-agent returns, injects the messages typed during
        // the execution into the pilot's context.
        let pending = drain_pending_messages();
        if !pending.is_empty() {
            let pending_msg = Message::new(
                MessageRole::User,
                MessageContent::Text(format_pending_for_pilot(&pending)),
            );
            messages.push(pending_msg.clone());
            new_messages.push(pending_msg);
        }
        final_text = output.text;
    }

    // Exit by reaching `max_rounds` without a final answer -> explicit
    // warning + last partial response returned (no blocking Err).
    if !completed && max_rounds >= 0 {
        let warning = format!(
            "Sub-agent %{role}% reached the limit of {max_rounds} rounds — partial response returned; increase max_rounds in config.yaml to go further"
        );
        println!("⚠ {warning}");
        crate::harness::activity::log_event(
            &config.settings.harness,
            role,
            "max_rounds_reached",
            "",
            &format!("round {round}"),
            &model.id(),
            total_in,
            total_cached,
            total_out,
            0.0,
        );
        final_text = format!("{final_text}\n\n⚠ {warning}");
    }

    Ok((final_text, total_in, total_cached, total_out, new_messages))
}

/// Executes a native delegation tool: runs the role's sub-session, then
/// reports the answer + the token usage.
///
/// Returns `Ok(None)` if `tool` is not a delegation tool.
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
    let user_message = build_delegate_user_message(tool, arguments)?;
    let max_rounds = config.settings.harness.read().max_rounds;
    crate::harness::activity::log_event(
        &config.settings.harness,
        role,
        "delegate_start",
        tool,
        &format!("delegation start to %{role}%"),
        "",
        0,
        0,
        0,
        0.0,
    );
    let session = run_subagent_session_with_abort(
        config,
        role,
        &user_message,
        max_rounds,
        abort_signal.clone(),
    )
    .await;
    // CTRL+C interruption -> distinct `interrupted` event, no standard
    // `delegate_end`.
    if session.is_err()
        && abort_signal
            .as_ref()
            .map(|s| s.aborted_ctrlc())
            .unwrap_or(false)
    {
        crate::harness::activity::log_event(
            &config.settings.harness,
            role,
            "interrupted",
            tool,
            "CTRL+C",
            "",
            0,
            0,
            0,
            0.0,
        );
        return session.map(|_| None);
    }
    let (text, in_tok, cached_tok, out_tok) = session?;
    crate::harness::activity::log_event(
        &config.settings.harness,
        role,
        "delegate_end",
        tool,
        &format!("delegation end, back from %{role}%"),
        "",
        in_tok,
        cached_tok,
        out_tok,
        0.0,
    );
    let cost = {
        let cfg = config.conversation.read();
        let model = Model::retrieve_model(
            &cfg.settings.providers.read(),
            cfg.dev_model_id(),
            ModelType::Chat,
        )?;
        model
            .calculate_cost(in_tok, cached_tok, out_tok)
            .unwrap_or(0.0)
    };
    // Single feeding point of the harness usage (cached tokens included).
    // `record_subagent_usage` is not called here: it would count twice in
    // DEV mode.
    dev_state_mut(&mut config.conversation.write())
        .usage
        .add(in_tok, cached_tok, out_tok, cost);
    // The sub-session is persistent (per phase and per role).
    let phase = crate::harness::project_harness_dir()
        .ok()
        .and_then(|dir| {
            crate::harness::state::current_phase(&dir)
                .ok()
                .and_then(crate::harness::pilot_session::phase_session_name)
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    Ok(Some(json!({
        "agent": format!("%{role}%"),
        "tool": tool,
        "response": text,
        "usage": {
            "input_tokens": in_tok,
            "cached_tokens": cached_tok,
            "output_tokens": out_tok,
            "cost_usd": cost,
        },
        "session": format!("persistent-pilot_sessions/{phase}/{role}.yaml"),
    })))
}

/// Version testable without an LLM call: validates the arguments and builds
/// the user message + the target role. Deliberate API for unit tests
/// (the REPL wiring goes through `eval_delegate_tool`).
#[allow(dead_code)]
pub fn prepare_delegate_call(tool: &str, arguments: &Value) -> Result<(&'static str, String)> {
    if !is_delegate_tool(tool) {
        bail!("Not a delegation tool: {tool}");
    }
    let role = delegate_role(tool)?;
    let msg = build_delegate_user_message(tool, arguments)?;
    Ok((role, msg))
}

#[cfg(test)]
mod tests {
    use super::{
        AbortSignal, AppContext, ChatCompletionsData, DELEGATE_TOOLS, Message, MessageContent,
        MessageRole, Model, Result, SseHandler, SubagentPilotGuard, bail,
        build_subagent_completion_data, build_subagent_functions, build_subagent_system_prompt,
        delegate_role, eval_tool_calls, harness_role_tool_cap, is_aborted, is_delegate_tool,
        is_pilot_role, json, patch_messages, prepare_delegate_call, subagent_chat_completions,
        with_subagent_pilot,
    };
    use crate::client::FunctionDeclaration;
    use crate::harness::dev_state::{dev_state, dev_state_mut};
    use anyhow::Context;

    fn decl(name: &str) -> FunctionDeclaration {
        serde_yaml_ng::from_str(&format!(
            "name: {name}\ndescription: test\nparameters:\n  type: object\n  properties: {{}}\n  required: []\n"
        ))
        .unwrap()
    }

    #[test]
    fn delegate_tools_recognized() {
        for t in DELEGATE_TOOLS {
            assert!(is_delegate_tool(t));
        }
        assert!(!is_delegate_tool("read_spec"));
        assert!(!is_delegate_tool("delegate_agent"));
    }

    #[test]
    fn delegate_role_mapping() {
        assert_eq!(delegate_role("ask_explorer").unwrap(), "explorer");
        assert_eq!(delegate_role("dispatch_backlogger").unwrap(), "backlogger");
        assert_eq!(delegate_role("ask_tester").unwrap(), "tester");
        assert_eq!(delegate_role("ask_fixer").unwrap(), "fixer");
        assert_eq!(delegate_role("dispatch_dev").unwrap(), "dev");
        assert!(delegate_role("read_spec").is_err());
    }

    #[test]
    fn system_prompt_contains_card_and_messages() {
        for role in ["explorer", "backlogger", "tester", "dev", "fixer"] {
            let prompt = build_subagent_system_prompt(role).unwrap();
            assert!(prompt.contains("name:"), "missing card for {role}");
            assert!(!prompt.is_empty());
        }
        assert!(build_subagent_system_prompt("unknown").is_err());
    }

    #[test]
    fn subagent_functions_never_include_delegation() {
        // Even when the delegation tools are explicitly requested, they are removed.
        let requested = vec![
            "ask_explorer",
            "dispatch_backlogger",
            "ask_tester",
            "ask_fixer",
            "dispatch_dev",
            "read_spec",
            "run_read",
            "run_write",
            "run_oracle",
        ];
        let available = vec![decl("code_read"), decl("fs_write")];
        for role in [
            "explorer",
            "backlogger",
            "tester",
            "dev",
            "fixer",
            "reviewer",
        ] {
            let fns = build_subagent_functions(role, &requested, &available);
            for f in &fns {
                assert!(
                    !is_delegate_tool(&f.name),
                    "delegation exposed to {role}: {}",
                    f.name
                );
                assert_ne!(f.name, "delegate_agent");
            }
        }
    }

    #[test]
    fn pilot_roles_keep_their_delegation_tools() {
        // Pilots (specifier, auditor, planner, lead) keep their ask_* tools.
        let planner_cap = harness_role_tool_cap("planner");
        let fns = build_subagent_functions("planner", planner_cap, &[]);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert!(
            names.contains(&"dispatch_backlogger"),
            "planner must keep dispatch_backlogger"
        );
        assert!(
            names.contains(&"ask_explorer"),
            "planner must keep ask_explorer"
        );

        let lead_cap = harness_role_tool_cap("lead");
        let fns = build_subagent_functions("lead", lead_cap, &[]);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"dispatch_dev"));
        assert!(names.contains(&"ask_explorer"));
        assert!(names.contains(&"ask_fixer"));

        assert!(is_pilot_role("specifier"));
        assert!(is_pilot_role("auditor"));
        assert!(is_pilot_role("planner"));
        assert!(is_pilot_role("lead"));
        assert!(!is_pilot_role("explorer"));
        assert!(!is_pilot_role("dev"));
        assert!(!is_pilot_role("tester"));
        assert!(!is_pilot_role("fixer"));
        assert!(!is_pilot_role("backlogger"));
        assert!(!is_pilot_role("reviewer"));
    }

    #[test]
    fn subagent_functions_respect_role_cap() {
        // dev: cap = run_read + run_write + run_oracle + report_task; read_spec requested but outside the cap.
        let requested = vec![
            "read_spec",
            "run_read",
            "run_write",
            "run_oracle",
            "report_task",
            "fs_write",
        ];
        let fns = build_subagent_functions("dev", &requested, &[]);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"run_read"));
        assert!(names.contains(&"run_write"));
        assert!(names.contains(&"run_oracle"));
        assert!(names.contains(&"report_task"));
        assert!(!names.contains(&"read_spec"));
        assert!(!names.contains(&"fs_write"));
    }

    #[test]
    fn subagent_functions_use_embedded_schema_for_native_tools() {
        let fns = build_subagent_functions("dev", &["run_oracle"], &[]);
        assert_eq!(fns.len(), 1);
        assert_eq!(fns[0].name, "run_oracle");
        assert!(!fns[0].description.is_empty());
    }

    #[test]
    fn unknown_role_yields_no_functions_fail_closed() {
        let fns = build_subagent_functions("%nope%", &["read_spec", "run_read", "run_oracle"], &[]);
        assert!(fns.is_empty());
    }

    #[test]
    fn dev_never_gets_ask_explorer_even_if_available() {
        // An `ask_explorer` schema present in `available`
        // (e.g. ~/.config/penpen/tools/) must NEVER leak to %dev%, even
        // if `requested` contains it: the role cap filters upstream.
        let available = vec![decl("ask_explorer"), decl("run_read")];
        let requested = vec![
            "ask_explorer",
            "run_read",
            "run_write",
            "run_oracle",
            "report_task",
            "read_architecture",
        ];
        let fns = build_subagent_functions("dev", &requested, &available);
        let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        assert!(
            !names.contains(&"ask_explorer"),
            "ask_explorer leaked to dev: {names:?}"
        );
        assert!(names.contains(&"run_read"));
        assert_eq!(fns.len(), 5, "dev cap = 5 tools, got: {names:?}");
    }

    #[test]
    fn ask_fixer_is_a_delegate_tool_routed_to_fixer() {
        assert!(DELEGATE_TOOLS.contains(&"ask_fixer"));
        assert!(is_delegate_tool("ask_fixer"));
        assert_eq!(delegate_role("ask_fixer").unwrap(), "fixer");
        // ask_fixer requires a task_id (context built by the harness).
        assert!(prepare_delegate_call("ask_fixer", &json!({"question": "T-3 blocked"})).is_err());
    }

    #[test]
    fn delegate_user_message_question() {
        let (_, msg) =
            prepare_delegate_call("ask_explorer", &json!({"question": "Where is main?"})).unwrap();
        assert_eq!(msg, "Where is main?");
    }

    #[test]
    fn delegate_missing_params_error() {
        assert!(prepare_delegate_call("ask_explorer", &json!({})).is_err());
        // dispatch_dev/ask_fixer without task_id -> error.
        assert!(prepare_delegate_call("dispatch_dev", &json!({})).is_err());
        assert!(prepare_delegate_call("dispatch_dev", &json!({"instructions": "x"})).is_err());
        assert!(prepare_delegate_call("ask_fixer", &json!({})).is_err());
        assert!(prepare_delegate_call("ask_fixer", &json!({"question": "x"})).is_err());
        assert!(prepare_delegate_call("read_spec", &json!({})).is_err());
    }

    #[test]
    fn dispatch_dev_requires_existing_pending_task() {
        // Without backlog.yaml (project cwd without a harness): unknown task_id -> error.
        let err = prepare_delegate_call("dispatch_dev", &json!({"task_id": "T-999"})).unwrap_err();
        assert!(
            err.to_string().contains("T-999") || err.to_string().contains("backlog"),
            "got: {err}"
        );
        let err = prepare_delegate_call("ask_fixer", &json!({"task_id": "T-999"})).unwrap_err();
        assert!(err.to_string().contains("T-999"), "got: {err}");
    }

    #[test]
    fn subagent_completion_data_propagates_global_stream() {
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        let messages = vec![Message::new(
            MessageRole::User,
            MessageContent::Text("hello".to_string()),
        )];
        // stream: true (default) → propagated to the sub-agent request.
        config.settings.run.write().stream = true;
        let data = build_subagent_completion_data(&config, &messages, &[]);
        assert!(data.stream, "global stream=true must be propagated");
        assert!(data.functions.is_none());
        // stream: false → propagated as is.
        config.settings.run.write().stream = false;
        let data = build_subagent_completion_data(&config, &messages, &[]);
        assert!(!data.stream, "global stream=false must be propagated");
        // With functions: Some(...) kept.
        config.settings.run.write().stream = true;
        let fns = vec![decl("run_oracle")];
        let data = build_subagent_completion_data(&config, &messages, &fns);
        assert!(data.stream);
        assert_eq!(data.functions.as_ref().unwrap().len(), 1);
    }

    /// Mock `Client` that fails N times with a transient error
    /// (HTTP 503) then succeeds: checks the 2 retries (3 calls in total).
    struct FlakyThenOkClient {
        model: Model,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        failures: usize,
    }

    #[async_trait::async_trait]
    impl crate::client::Client for FlakyThenOkClient {
        fn model(&self) -> &Model {
            &self.model
        }
        fn model_mut(&mut self) -> &mut Model {
            &mut self.model
        }
        async fn chat_completions(
            &self,
            _data: ChatCompletionsData,
        ) -> Result<crate::client::ChatCompletionsOutput> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if n <= self.failures {
                bail!("Service Unavailable (status: 503)");
            }
            Ok(crate::client::ChatCompletionsOutput::new("ok after retry"))
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut SseHandler,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming not supported by the mock")
        }
    }

    #[tokio::test]
    async fn llm_call_retries_twice_on_transient_then_success() {
        // 2 transient failures (503) then success -> 3 calls, final Ok.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        config.settings.run.write().stream = false;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let client = FlakyThenOkClient {
            model: Model::new("mock", "mock-model"),
            calls: calls.clone(),
            failures: 2,
        };
        let data = ChatCompletionsData {
            messages: vec![Message::new(
                MessageRole::User,
                MessageContent::Text("hello".to_string()),
            )],
            temperature: None,
            top_p: None,
            functions: None,
            stream: false,
        };
        let out = subagent_chat_completions(&client, &config, "explorer", data, None)
            .await
            .expect("the 3rd call must succeed");
        assert_eq!(out.text, "ok after retry");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            3,
            "1 attempt + 2 retries = 3 calls"
        );
    }

    #[tokio::test]
    async fn llm_call_does_not_retry_on_4xx() {
        // HTTP 400 -> never any retry, the error is returned immediately.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        config.settings.run.write().stream = false;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        struct Always400 {
            model: Model,
            calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        }
        #[async_trait::async_trait]
        impl crate::client::Client for Always400 {
            fn model(&self) -> &Model {
                &self.model
            }
            fn model_mut(&mut self) -> &mut Model {
                &mut self.model
            }
            async fn chat_completions(
                &self,
                _data: ChatCompletionsData,
            ) -> Result<crate::client::ChatCompletionsOutput> {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                bail!("Bad Request (status: 400)");
            }
            async fn chat_completions_streaming(
                &self,
                _handler: &mut SseHandler,
                _data: ChatCompletionsData,
            ) -> Result<()> {
                bail!("streaming not supported by the mock")
            }
        }
        let client = Always400 {
            model: Model::new("mock", "mock-model"),
            calls: calls.clone(),
        };
        let data = ChatCompletionsData {
            messages: vec![Message::new(
                MessageRole::User,
                MessageContent::Text("hello".to_string()),
            )],
            temperature: None,
            top_p: None,
            functions: None,
            stream: false,
        };
        let err = subagent_chat_completions(&client, &config, "explorer", data, None)
            .await
            .expect_err("400 must not be retried");
        let full = format!("{err:#}");
        assert!(full.contains("400"), "got: {full}");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "no retry on 4xx"
        );
    }

    #[test]
    fn with_subagent_pilot_sets_and_restores_pilot() {
        // Inside, dev_pilot is the sub-agent's role; afterwards it is
        // restored, even if the closure returns Err.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%planner%".to_string());

        let inside = with_subagent_pilot(&config, "backlogger", || {
            dev_state(&config.conversation.read()).pilot.clone()
        });
        assert_eq!(inside.as_deref(), Some("%backlogger%"));
        assert_eq!(
            dev_state(&config.conversation.read()).pilot.as_deref(),
            Some("%planner%")
        );

        let res: Result<()> = with_subagent_pilot(&config, "backlogger", || {
            assert_eq!(
                dev_state(&config.conversation.read()).pilot.as_deref(),
                Some("%backlogger%")
            );
            Err(anyhow::anyhow!("boom"))
        });
        assert!(res.is_err());
        assert_eq!(
            dev_state(&config.conversation.read()).pilot.as_deref(),
            Some("%planner%")
        );
    }

    #[test]
    fn record_subagent_usage_accumulates() {
        use crate::chat::session::Session;
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        {
            let mut cfg = config.conversation.write();
            cfg.session = Some(Session::new(&cfg, "test-subagent"));
        }
        config
            .conversation
            .write()
            .record_subagent_usage(10, 2, 5, 0.001);
        config
            .conversation
            .write()
            .record_subagent_usage(20, 0, 7, 0.002);
        let cfg = config.conversation.read();
        let session = cfg.session.as_ref().unwrap();
        assert_eq!(session.subagent_usage_tokens(), (30, 2, 12));
        assert!((session.subagent_cost() - 0.003).abs() < 1e-9);
    }

    #[test]
    fn subagent_system_prompt_pushed_only_once_on_reload() {
        // When a non-empty session is reloaded (resume), the system prompt
        // must NOT be pushed a second time.
        use crate::chat::session::Session;
        let mut session = Session::default();
        session.set_save_session(Some(false));
        // Non-empty reloaded session: a system prompt + one exchange already present.
        session.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text("existing system".to_string()),
        ));
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("old question".to_string()),
        ));
        let before = session.messages_mut().len();
        // Anti-duplication guard: non-empty messages -> no new system prompt.
        if session.messages_mut().is_empty() {
            session.push_message(Message::new(
                MessageRole::System,
                MessageContent::Text(build_subagent_system_prompt("explorer").unwrap()),
            ));
        }
        assert_eq!(
            session.messages_mut().len(),
            before,
            "no duplicated system prompt on reload"
        );
        let system_count = session
            .messages_mut()
            .iter()
            .filter(|m| m.role == MessageRole::System)
            .count();
        assert_eq!(system_count, 1);
    }

    /// Mock LLM that always returns a tool call (never a final answer).
    struct AlwaysToolCallClient {
        model: Model,
    }

    #[async_trait::async_trait]
    impl crate::client::Client for AlwaysToolCallClient {
        fn model(&self) -> &Model {
            &self.model
        }
        fn model_mut(&mut self) -> &mut Model {
            &mut self.model
        }
        async fn chat_completions(
            &self,
            _data: ChatCompletionsData,
        ) -> Result<crate::client::ChatCompletionsOutput> {
            Ok(crate::client::ChatCompletionsOutput {
                text: "partial response".to_string(),
                tool_calls: vec![crate::client::ToolCall::new(
                    "read_spec".to_string(),
                    json!({"spec_id": "S-1"}),
                    Some(format!(
                        "call-{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_nanos()
                    )),
                )],
                id: None,
                input_tokens: Some(1),
                output_tokens: Some(1),
                cached_tokens: Some(0),
            })
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut SseHandler,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming not supported by the mock")
        }
    }

    #[tokio::test]
    async fn max_rounds_reached_returns_partial_with_warning() {
        // max_rounds = 1 + an LLM that always returns tool_calls ->
        // the loop stops at the limit, the last partial response is
        // returned with an explicit warning (no blocking Err).
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        config.settings.run.write().stream = false;
        config.conversation.write().chat_model = "mock:mock-model".to_string();
        config.tool_registry.write().functions = {
            let mut f = crate::function::Functions::default();
            // Registers read_spec so that eval_tool_calls does not bail.
            let decl: FunctionDeclaration = serde_yaml_ng::from_str(
                "name: read_spec\ndescription: test\nparameters:\n  type: object\n  properties: {}\n  required: []\n",
            )
            .unwrap();
            f.add_for_test(decl);
            f
        };
        let mut messages = vec![Message::new(
            MessageRole::User,
            MessageContent::Text("question test".to_string()),
        )];
        // run_subagent_session_inner calls init_client, which cannot be
        // mocked, so this goes through a dedicated test path
        // (see run_inner_with_mock below).
        let client = AlwaysToolCallClient {
            model: Model::new("mock", "mock-model"),
        };
        let (text, _in, _cached, _out, _new) =
            run_inner_with_mock(&config, "explorer", &mut messages, 1, None, &client)
                .await
                .expect("expected no blocking Err");
        assert!(
            text.contains("partial response"),
            "the partial response must be returned, got: {text}"
        );
        assert!(
            text.contains("reached the limit of 1 rounds"),
            "the explicit warning must be present, got: {text}"
        );
        assert!(
            text.contains("max_rounds"),
            "the warning must mention max_rounds, got: {text}"
        );
    }

    /// Mock LLM that captures the last `ChatCompletionsData` sent and
    /// immediately returns a final answer (no tool call).
    struct CapturingClient {
        model: Model,
        last_data: std::sync::Arc<std::sync::Mutex<Option<ChatCompletionsData>>>,
    }

    #[async_trait::async_trait]
    impl crate::client::Client for CapturingClient {
        fn model(&self) -> &Model {
            &self.model
        }
        fn model_mut(&mut self) -> &mut Model {
            &mut self.model
        }
        async fn chat_completions(
            &self,
            data: ChatCompletionsData,
        ) -> Result<crate::client::ChatCompletionsOutput> {
            *self.last_data.lock().unwrap() = Some(data);
            Ok(crate::client::ChatCompletionsOutput::new("end"))
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut SseHandler,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming not supported by the mock")
        }
    }

    #[tokio::test]
    async fn subagent_system_message_contains_current_date() {
        // The current date must be injected (`Current date:` line) into the
        // system message of the delegated agent: run_subagent_session_inner calls
        // patch_messages(messages, &model, system_prompt_date) on each round.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        config.settings.run.write().stream = false;
        // system_prompt_date enabled by default (DEFAULT_SYSTEM_PROMPT_DATE).
        assert!(config.settings.run.read().system_prompt_date);
        let mut messages = vec![Message::new(
            MessageRole::System,
            MessageContent::Text(build_subagent_system_prompt("explorer").unwrap()),
        )];
        messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text("question test".to_string()),
        ));
        let last_data = std::sync::Arc::new(std::sync::Mutex::new(None));
        let client = CapturingClient {
            model: Model::new("mock", "mock-model"),
            last_data: last_data.clone(),
        };
        let (text, _in, _cached, _out, _new) =
            run_inner_with_mock(&config, "explorer", &mut messages, 1, None, &client)
                .await
                .expect("mock call succeeded");
        assert_eq!(text, "end");
        let data = last_data.lock().unwrap().clone().expect("captured data");
        let system = data
            .messages
            .iter()
            .find(|m| m.role == MessageRole::System)
            .expect("a system message present");
        let sys_text = system.content.to_text();
        assert!(
            sys_text.lines().any(|l| l.starts_with("Current date: ")),
            "the delegated agent's system message must contain a `Current date:` line, got: {sys_text}"
        );
        // The messages[0] passed to patch_messages was also patched in place.
        let sys0 = messages
            .first()
            .filter(|m| m.role == MessageRole::System)
            .expect("leading system message");
        assert!(
            sys0.content.to_text().lines().any(|l| l.starts_with("Current date: ")),
            "patch_messages must have injected the date into messages[0], got: {}",
            sys0.content.to_text()
        );
    }

    /// Testable variant of `run_subagent_session_inner` accepting a mock
    /// client (avoids init_client, which requires a real provider config).
    async fn run_inner_with_mock(
        config: &AppContext,
        role: &str,
        messages: &mut Vec<Message>,
        max_rounds: i64,
        abort_signal: Option<AbortSignal>,
        client: &dyn crate::client::Client,
    ) -> Result<(String, u64, u64, u64, Vec<Message>)> {
        let model = client.model().clone();
        let requested: Vec<&str> = harness_role_tool_cap(role).to_vec();
        let functions = {
            let cfg = config.conversation.read();
            build_subagent_functions(
                role,
                &requested,
                cfg.tool_registry.read().functions.declarations(),
            )
        };
        let mut new_messages: Vec<Message> = Vec::new();
        let mut total_in = 0u64;
        let mut total_cached = 0u64;
        let mut total_out = 0u64;
        let mut final_text = String::new();
        let _pilot_guard = SubagentPilotGuard::new(config, role);
        let mut round: i64 = 0;
        let mut completed = false;
        loop {
            if max_rounds >= 0 && round >= max_rounds {
                break;
            }
            let _round = round;
            round += 1;
            if let Some(ref signal) = abort_signal
                && is_aborted(signal)
            {
                bail!("Sub-agent `%{role}%` interrupted (CTRL+C)");
            }
            let system_prompt_date = config.settings.run.read().system_prompt_date;
            patch_messages(messages, &model, system_prompt_date);
            let data = build_subagent_completion_data(config, messages, &functions);
            let output = client
                .chat_completions(data)
                .await
                .context("Sub-agent chat-completions call failed")?;
            if let (Some(in_tok), Some(out_tok)) = (output.input_tokens, output.output_tokens) {
                total_in += in_tok;
                total_out += out_tok;
                total_cached += output.cached_tokens.unwrap_or(0);
            }
            if output.tool_calls.is_empty() {
                final_text = output.text;
                completed = true;
                break;
            }
            let results = eval_tool_calls(config, output.tool_calls.clone(), abort_signal.clone())
                .await
                .context("Sub-agent tool call evaluation failed")?;
            let results = if results.is_empty() {
                output
                    .tool_calls
                    .iter()
                    .map(|call| crate::client::ToolResult::new(call.clone(), json!("DONE")))
                    .collect()
            } else {
                results
            };
            let assistant_msg = Message::new(
                MessageRole::Assistant,
                MessageContent::ToolCalls(crate::client::MessageContentToolCalls::new(
                    results,
                    output.text.clone(),
                )),
            );
            messages.push(assistant_msg.clone());
            new_messages.push(assistant_msg);
            final_text = output.text;
        }
        if !completed && max_rounds >= 0 {
            let warning = format!(
                "Sub-agent %{role}% reached the limit of {max_rounds} rounds — partial response returned; increase max_rounds in config.yaml to go further"
            );
            println!("⚠ {warning}");
            crate::harness::activity::log_event(
                &config.settings.harness,
                role,
                "max_rounds_reached",
                "",
                &format!("round {round}"),
                &model.id(),
                total_in,
                total_cached,
                total_out,
                0.0,
            );
            final_text = format!("{final_text}\n\n⚠ {warning}");
        }
        Ok((final_text, total_in, total_cached, total_out, new_messages))
    }

    #[test]
    fn harness_usage_accumulates_without_double_counting() {
        // The DEV state usage accumulates in/cached/out/cost without
        // double counting.
        let config = AppContext::default()
            .with_native_tools(std::sync::Arc::new(crate::harness::tools::HarnessTools));
        dev_state_mut(&mut config.conversation.write())
            .usage
            .add(10, 2, 5, 0.001);
        dev_state_mut(&mut config.conversation.write())
            .usage
            .add(20, 0, 7, 0.002);
        let cfg = config.conversation.read();
        let u = &dev_state(&cfg).usage;
        assert_eq!(
            (u.input_tokens, u.cached_tokens, u.output_tokens),
            (30, 2, 12)
        );
        assert!((u.cost_usd - 0.003).abs() < 1e-9);
    }

    #[test]
    fn patch_messages_injects_current_date_when_enabled() {
        // Checks that patch_messages injects the `Current date:` line into the
        // system message of a sub-agent conversation when
        // system_prompt_date=true (delegation: delegate.rs calls
        // patch_messages(messages, &model, system_prompt_date) on each round).
        let model = Model::new("mock", "mock-model");
        let mut messages = vec![
            Message::new(
                MessageRole::System,
                MessageContent::Text("You are a sub-agent.".to_string()),
            ),
            Message::new(
                MessageRole::User,
                MessageContent::Text("question test".to_string()),
            ),
        ];
        patch_messages(&mut messages, &model, true);
        let sys_text = messages[0].content.to_text();
        assert!(
            sys_text.lines().any(|l| l.starts_with("Current date:")),
            "the system message must contain a `Current date:` line, got: {sys_text}"
        );

        // Idempotence: a second call replaces the line instead of adding one.
        let count_before = sys_text.lines().filter(|l| l.starts_with("Current date:")).count();
        patch_messages(&mut messages, &model, true);
        let sys_text2 = messages[0].content.to_text();
        let count_after = sys_text2
            .lines()
            .filter(|l| l.starts_with("Current date:"))
            .count();
        assert_eq!(count_before, 1);
        assert_eq!(count_after, 1);

        // Without a leading system message, the date is injected by creating a system message.
        let mut no_sys = vec![Message::new(
            MessageRole::User,
            MessageContent::Text("hello".to_string()),
        )];
        patch_messages(&mut no_sys, &model, true);
        assert!(no_sys[0].role.is_system());
        assert!(
            no_sys[0]
                .content
                .to_text()
                .lines()
                .any(|l| l.starts_with("Current date:"))
        );

        // system_prompt_date=false: no `Current date:` line injected.
        let mut messages_off = vec![Message::new(
            MessageRole::System,
            MessageContent::Text("You are a sub-agent.".to_string()),
        )];
        patch_messages(&mut messages_off, &model, false);
        assert!(
            !messages_off[0]
                .content
                .to_text()
                .lines()
                .any(|l| l.starts_with("Current date:"))
        );
    }
}
