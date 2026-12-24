//! Delegation between agents: each `ask_*` or `dispatch_*` tool runs a sub-agent until
//! its final answer. A sub-agent has one session per phase and role, or per task for
//! those that work on one, kept in `pilot_sessions/<phase>/`.
//!
//! A sub-agent never gets a delegation tool, so there is no recursion.
use crate::base::{AbortSignal, strip_think_tag, wait_abort_signal};
use crate::domain::client::{
    ChatCompletionsData, Client, FunctionDeclaration, Message, MessageContent, MessageRole, Model,
    StreamSink,
};
use crate::domain::conversation::role::RoleLike;
use crate::domain::conversation::system_prompt::patch_messages_with_date;
use crate::domain::conversation::usage::Request;
use crate::domain::harness::assets::{
    agent_card, agent_messages, filter_tools_for_role, harness_role_tool_cap, harness_tool_schema,
};
use crate::domain::session::state::Session;
use crate::domain::ui_port::say;
use crate::infra::chat::{
    ANSWER_CUT, AppContext, compress_code_session, eval_tool_calls, sse_handler,
};
use crate::infra::harness::agents::outline::{
    close_if_already_done, close_if_validation_only, describe_request_with_cache, is_outlined,
};
use crate::infra::harness::agents::tester_turn::TesterTurn;
use crate::infra::harness::board::backlog::{BacklogTask, validate_dispatch_task};
use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};
use crate::infra::harness::runtime::routing::{is_aborted, is_caller_asked};
use crate::infra::tools::lsp::{ServersGuard, describe_code_tools, is_code_tool};
use crate::infra::tools::shell::{describe_listed_commands, is_oracle_tool};
use crate::infra::tools::web_search::describe_web_search;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::sync::mpsc::unbounded_channel;

use std::path::Path;

type SubagentFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(String, u64, u64, u64, f64)>> + Send + 'a>,
>;

const MAX_OUTLINE_REQUESTS: usize = 2;

pub const DELEGATE_TOOLS: [&str; 5] = [
    "ask_explorer",
    "dispatch_backlogger",
    "ask_tester",
    "dispatch_fixer",
    "dispatch_dev",
];

fn delegate_role(tool: &str) -> Result<&'static str> {
    match tool {
        "ask_explorer" => Ok("explorer"),
        "dispatch_backlogger" => Ok("backlogger"),
        "ask_tester" => Ok("tester"),
        "dispatch_fixer" => Ok("fixer"),
        "dispatch_dev" => Ok("dev"),
        other => bail!("Not a delegation tool: {other}"),
    }
}

pub fn is_delegate_tool(name: &str) -> bool {
    DELEGATE_TOOLS.contains(&name)
}

pub fn build_subagent_system_prompt(role: &str) -> Result<String> {
    let card = agent_card(role).ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    let messages =
        agent_messages(role).ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    Ok(format!("{card}\n\n{messages}"))
}

/// The requested tools within the role's cap, which is what keeps a sub-agent from
/// delegating.
pub fn build_subagent_functions(
    role: &str,
    requested: &[&str],
    available: &[FunctionDeclaration],
) -> Vec<FunctionDeclaration> {
    let mut out = vec![];
    for name in filter_tools_for_role(role, requested) {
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
    // Keeps requests reproducible.
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn required_task_id(tool: &str, arguments: &Value) -> Result<String> {
    arguments
        .get("task_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `task_id` for {tool}"))
}

/// A task has sessions of its own: its attempts go on from each other, but the next task
/// does not pay for them again.
fn session_name(role: &str, arguments: &Value) -> (String, bool) {
    match arguments["task_id"].as_str() {
        Some(task_id) => (format!("{role}-{task_id}"), true),
        // No task: a throwaway session, never reloaded nor saved, so the context
        // does not grow from one question to the next.
        None => (
            format!(
                "{role}-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default()
            ),
            false,
        ),
    }
}

/// The context of `dispatch_dev` and `dispatch_fixer` is built from `backlog.yaml`, never by
/// the caller, who only gives a `task_id`. The other tools take a free `question`.
#[cfg(test)]
pub fn build_delegate_user_message(tool: &str, arguments: &Value) -> Result<String> {
    build_delegate_user_message_for_role(tool, arguments, None)
}

pub(crate) fn build_delegate_user_message_for_role(
    tool: &str,
    arguments: &Value,
    role: Option<&str>,
) -> Result<String> {
    match tool {
        "dispatch_fixer" if arguments["deliverable"].is_string() => {
            let id = arguments["deliverable"].as_str().unwrap_or_default().trim();
            if let Some(answer) = arguments["answer"]
                .as_str()
                .filter(|v| !v.trim().is_empty())
            {
                return Ok(format!("Answer to your question:\n\n{}", answer.trim()));
            }
            let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
            let tasks = crate::infra::harness::board::backlog::load_backlog(&dir)?;
            let deliverables = crate::infra::harness::board::backlog::load_deliverables(&dir)?;
            let Some(deliverable) = deliverables.iter().find(|d| d.id == id) else {
                bail!("Deliverable `{id}` not found in `backlog.yaml`");
            };
            let subject =
                crate::infra::harness::agents::lead::Subject::acceptance(deliverable, &tasks);
            let failures = crate::infra::harness::board::attempts::describe_failures(id);
            let explorations = if failures.is_empty() {
                crate::infra::harness::agents::blackboard_tools::describe_deliverable_explorations(
                    &dir, id,
                )
            } else {
                String::new()
            };
            let mut message = subject.context + &explorations + &failures;
            if let Some(focus) = arguments["focus"].as_str().filter(|v| !v.trim().is_empty()) {
                message += &format!(
                    "\n## What the lead asks you to look at first\n\n{}\n",
                    focus.trim()
                );
            }
            Ok(message)
        }
        "dispatch_dev" | "dispatch_fixer" => {
            let task_id = required_task_id(tool, arguments)?;
            let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
            let task = validate_dispatch_task(&dir, &task_id)?;
            if let Some(answer) = arguments["answer"]
                .as_str()
                .filter(|v| !v.trim().is_empty())
            {
                return Ok(format!("Answer to your question:\n\n{}", answer.trim()));
            }
            let failures = crate::infra::harness::board::attempts::describe_failures(&task_id);
            let explorations = if failures.is_empty() {
                crate::infra::harness::agents::blackboard_tools::describe_deliverable_explorations(
                    &dir,
                    &task.deliverable,
                )
            } else {
                String::new()
            };
            let mut message = crate::infra::harness::board::backlog::build_task_context(&task)
                + &explorations
                + &failures;
            if let Some(focus) = arguments["focus"].as_str().filter(|v| !v.trim().is_empty()) {
                message += &format!(
                    "\n## What the lead asks you to look at first\n\n{}\n",
                    focus.trim()
                );
            }
            Ok(message)
        }
        "dispatch_backlogger" => {
            let question = arguments["question"].as_str().unwrap_or_default().trim();
            if question.is_empty() {
                bail!("Missing required parameter `question` for {tool}");
            }
            let id = arguments["deliverable"].as_str().unwrap_or_default().trim();
            if id.is_empty() {
                bail!("Missing required parameter `deliverable` for {tool}");
            }
            let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
            crate::infra::harness::agents::blackboard_tools::ensure_lead_deliverable_scope(
                &dir, role, id,
            )?;
            let tasks = crate::infra::harness::board::backlog::load_backlog(&dir)?;
            let deliverables = crate::infra::harness::board::backlog::load_deliverables(&dir)?;
            let Some(deliverable) = deliverables.iter().find(|d| d.id == id) else {
                bail!(
                    "Deliverable `{id}` not found in `backlog.yaml`: add it with `add_deliverable`"
                );
            };
            let context =
                crate::infra::harness::board::backlog::describe_deliverable(deliverable, &tasks);
            Ok(format!("{context}\n## Request\n\n{question}\n"))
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

pub fn run_subagent_session_with_abort<'a>(
    config: &'a AppContext,
    role: &'a str,
    session_name: &'a str,
    persistent: bool,
    user_message: &'a str,
    max_rounds_before_nudge: i64,
    abort_signal: Option<AbortSignal>,
) -> SubagentFuture<'a> {
    Box::pin(async move {
        let _servers = ServersGuard;
        let harness_dir = crate::infra::harness::workspace::project::project_harness_dir().ok();
        let phase_name = crate::infra::harness::logs::activity::current_phase()
            .or_else(|| {
                harness_dir
                    .as_ref()
                    .and_then(|dir| crate::infra::harness::board::state::current_phase(dir).ok())
            })
            .and_then(crate::infra::harness::board::state::phase_session_name)
            .map(|s| s.to_string());
        let mut session = if persistent {
            let cfg = config.conversation.read();
            dev_state(&cfg).subagent_sessions.get(session_name).cloned()
        } else {
            None
        };
        if persistent && session.is_none() {
            session = harness_dir
                .as_ref()
                .zip(phase_name.as_ref())
                .and_then(|(dir, phase)| {
                    crate::infra::harness::runtime::pilot_session::load_subagent_session(
                        dir,
                        phase,
                        session_name,
                    )
                });
        }
        let mut session = session.unwrap_or_default();
        session.set_save_session(Some(false));
        // A session reloaded from disk already has its system prompt.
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
        // Work on a copy taken out of the map: the write guard is not `Send`, so it
        // cannot be held across an await.
        let mut session = session;
        let result = run_subagent_session_inner(
            config,
            role,
            &mut session,
            max_rounds_before_nudge,
            abort_signal.clone(),
        )
        .await;
        finish_subagent_session(
            config,
            role,
            session_name,
            persistent,
            harness_dir.as_deref(),
            phase_name.as_deref(),
            session,
            result,
            abort_signal,
        )
        .await
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes sub-agent session completion context without an extra wrapper struct"
)]
async fn finish_subagent_session(
    config: &AppContext,
    role: &str,
    session_name: &str,
    persistent: bool,
    harness_dir: Option<&Path>,
    phase_name: Option<&str>,
    mut session: Session,
    result: Result<(String, u64, u64, u64, f64, Vec<Message>)>,
    abort_signal: Option<AbortSignal>,
) -> Result<(String, u64, u64, u64, f64)> {
    if result.is_err() && abort_signal.as_ref().is_some_and(is_aborted) {
        note_interruption(session.messages_mut());
    }
    let result = match result {
        Ok((text, in_tok, cached_tok, out_tok, cost, _new)) => {
            if !text.is_empty() {
                session.push_message(Message::new(
                    MessageRole::Assistant,
                    MessageContent::Text(text.clone()),
                ));
            }
            if persistent
                && compress_after_code_turn(config, role, &mut session, abort_signal.clone()).await
            {
                note_interruption(session.messages_mut());
                Err(anyhow::anyhow!("Sub-agent `_{role}_` interrupted (CTRL+C)"))
            } else {
                Ok((text, in_tok, cached_tok, out_tok, cost))
            }
        }
        Err(e) => Err(e),
    };
    if persistent {
        dev_state_mut(&mut config.conversation.write())
            .subagent_sessions
            .insert(session_name.to_string(), session);
    }
    // Also after an error or an abort, so the history is not lost.
    if persistent && let (Some(dir), Some(phase)) = (harness_dir, phase_name) {
        let cfg = config.conversation.read();
        if let Some(session) = dev_state(&cfg).subagent_sessions.get(session_name) {
            let _ = crate::infra::harness::runtime::pilot_session::save_subagent_session(
                dir,
                phase,
                session_name,
                session,
            );
        }
    }
    result
}
pub fn build_subagent_completion_data(
    config: &AppContext,
    messages: &[Message],
    functions: &[FunctionDeclaration],
) -> ChatCompletionsData {
    let (stream, temperature, top_p) = {
        let cfg = config.conversation.read();
        (
            cfg.settings.run.read().stream,
            dev_state(&cfg).pilot_temperature,
            dev_state(&cfg).pilot_top_p,
        )
    };
    let mut masked = messages.to_vec();
    let keep = config.settings.tools.read().tool_output_mask_keep_last;
    crate::domain::session::messages::mask_old_tool_outputs(&mut masked, keep);
    ChatCompletionsData {
        messages: masked,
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

pub(crate) fn build_subagent_completion_data_for_round_with_date(
    config: &AppContext,
    session: &mut Session,
    model: &Model,
    functions: &[FunctionDeclaration],
    current_date: &str,
) -> ChatCompletionsData {
    let system_prompt_date = config.settings.run.read().system_prompt_date;
    let session_date = if system_prompt_date {
        session.adopt_prompt_date();
        session.initialize_prompt_date(current_date)
    } else {
        session.prompt_date()
    };
    let mut messages = session.messages().clone();
    patch_messages_with_date(
        &mut messages,
        model,
        system_prompt_date,
        session_date.as_deref().unwrap_or(current_date),
    );
    build_subagent_completion_data(config, &messages, functions)
}

const LLM_MAX_ATTEMPTS: u32 = 3;
const LLM_RETRY_BACKOFF_MS: [u64; 2] = [500, 1000];

/// Network errors, timeouts and HTTP 5xx.
fn is_transient_llm_error(err: &anyhow::Error) -> bool {
    let mut saw_5xx = false;
    for cause in err.chain() {
        if let Some(req_err) = cause.downcast_ref::<reqwest::Error>()
            && (req_err.is_timeout() || req_err.is_connect())
        {
            return true; // network / timeout
        }
        let msg = cause.to_string();
        match classify_http_status(&msg) {
            Some(false) => return false, // 4xx: never retry
            Some(true) => saw_5xx = true,
            None => {}
        }
    }
    saw_5xx
}

/// Returns `Some(true)` if a 5xx status was found, `Some(false)` on 4xx, or `None`.
fn classify_http_status(msg: &str) -> Option<bool> {
    static STATUS_RE: std::sync::LazyLock<fancy_regex::Regex> =
        std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"status: (\d{3})").unwrap());
    let mut saw_5xx = false;
    for cap in STATUS_RE.captures_iter(msg) {
        let Some(code) = cap
            .ok()
            .and_then(|c| c.get(1))
            .and_then(|m| m.as_str().parse::<u16>().ok())
        else {
            continue;
        };
        if (400..500).contains(&code) {
            return Some(false);
        }
        if (500..600).contains(&code) {
            saw_5xx = true;
        }
    }
    saw_5xx.then_some(true)
}

async fn subagent_stream_once(
    client: &dyn Client,
    config: &AppContext,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::domain::client::ChatCompletionsOutput> {
    let (tx, rx) = unbounded_channel();
    let signal = abort_signal.unwrap_or_else(crate::base::create_abort_signal);
    let mut handler = sse_handler(tx, signal.clone());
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
        // Not shown in the build, whose UI says so.
        config.render_stream(rx, signal.clone()),
    );
    if handler.abort().aborted() {
        bail!("Sub-agent interrupted (CTRL+C)");
    }
    render_ret?;
    send_ret.context("Sub-agent chat-completions streaming call failed")?;
    Ok(handler.into_output())
}

async fn wait_optional_abort(abort_signal: &Option<AbortSignal>) {
    match abort_signal {
        Some(signal) => wait_abort_signal(signal).await,
        None => std::future::pending().await,
    }
}

/// Streams when the global `stream` flag is on. Transient errors are retried.
async fn subagent_chat_completions(
    client: &dyn Client,
    config: &AppContext,
    role: &str,
    data: ChatCompletionsData,
    abort_signal: Option<AbortSignal>,
) -> Result<crate::domain::client::ChatCompletionsOutput> {
    let mut attempt: u32 = 0;
    loop {
        attempt += 1;
        let result = if !data.stream {
            tokio::select! {
                biased;
                _ = wait_optional_abort(&abort_signal) => {
                    bail!("Sub-agent interrupted (CTRL+C)");
                }
                res = client.chat_completions(data.clone()) => {
                    res.context("Failed to call chat-completions api")
                        .context("Sub-agent chat-completions call failed")
                }
            }
        } else {
            subagent_stream_once(client, config, data.clone(), abort_signal.clone()).await
        };
        match result {
            Ok(output) => return Ok(output),
            Err(e) => {
                if abort_signal.as_ref().is_some_and(is_aborted) {
                    return Err(e);
                }
                if attempt < LLM_MAX_ATTEMPTS && is_transient_llm_error(&e) {
                    let backoff = LLM_RETRY_BACKOFF_MS[(attempt - 1) as usize];
                    crate::infra::harness::logs::activity::log_event(
                        &config.settings.harness,
                        role,
                        "llm_retry",
                        "",
                        &format!(
                            "attempt {attempt}/{LLM_MAX_ATTEMPTS} — transient error: {e:#} — retrying in {backoff}ms"
                        ),
                        &client.model().id(),
                        0,
                        0,
                        0,
                        0.0,
                    );
                    tokio::select! {
                        biased;
                        _ = wait_optional_abort(&abort_signal) => {
                            bail!("Sub-agent interrupted (CTRL+C)");
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_millis(backoff)) => {}
                    }
                    continue;
                }
                return Err(e);
            }
        }
    }
}

/// The pilot identity and API parameters to restore after a nested agent turn.
struct SavedPilot {
    pilot: Option<String>,
    model: Option<String>,
    reasoning: Option<Value>,
    temperature: Option<f64>,
    top_p: Option<f64>,
}

impl SavedPilot {
    fn capture(config: &AppContext) -> Self {
        let cfg = config.conversation.read();
        let state = dev_state(&cfg);
        Self {
            pilot: state.pilot.clone(),
            model: state.pilot_model.clone(),
            reasoning: state.pilot_reasoning.clone(),
            temperature: state.pilot_temperature,
            top_p: state.pilot_top_p,
        }
    }

    fn restore(&self, config: &AppContext) {
        let Some(pilot) = self.pilot.as_deref() else {
            dev_state_mut(&mut config.conversation.write()).clear_pilot();
            return;
        };
        crate::infra::harness::runtime::pilot::restore_dev_pilot(config, pilot);
        let mut cfg = config.conversation.write();
        let state = dev_state_mut(&mut cfg);
        state.pilot_model = self.model.clone();
        state.pilot_reasoning = self.reasoning.clone();
        state.pilot_temperature = self.temperature;
        state.pilot_top_p = self.top_p;
    }
}

/// Makes the sub-agent the active pilot, and restores the previous one on drop, so also
/// when `?` leaves the async function early.
struct SubagentPilotGuard {
    config: AppContext,
    saved_pilot: SavedPilot,
}

impl SubagentPilotGuard {
    fn new(config: &AppContext, role: &str) -> Self {
        let saved_pilot = SavedPilot::capture(config);
        crate::infra::harness::runtime::pilot::set_dev_pilot(config, &format!("_{role}"));
        Self {
            config: config.clone(),
            saved_pilot,
        }
    }
}

impl Drop for SubagentPilotGuard {
    fn drop(&mut self) {
        self.saved_pilot.restore(&self.config);
    }
}

/// Ends the turn of an agent, so that its session can go on with a new message: some
/// APIs refuse one right after a tool result.
pub fn note_interruption(messages: &mut Vec<Message>) {
    messages.push(Message::new(
        MessageRole::Assistant,
        MessageContent::Text("(interrupted by the user)".to_string()),
    ));
}

/// The active pilot's model from the provider settings, with its optional reasoning override.
fn resolve_subagent_model(config: &AppContext) -> Result<Model> {
    let (model_id, pilot_reasoning) = {
        let cfg = config.conversation.read();
        let state = dev_state(&cfg);
        (
            state
                .pilot_model
                .clone()
                .unwrap_or_else(|| cfg.code_model_id().to_string()),
            state.pilot_reasoning.clone(),
        )
    };
    let mut model = config
        .retrieve_model(&model_id)
        .context("Unable to resolve dev model for sub-agent")?;
    if let Some(reasoning) = pilot_reasoning {
        model.data_mut().reasoning = Some(reasoning);
    }
    Ok(model)
}

async fn maybe_compress_code_session(
    config: &AppContext,
    role: &str,
    session: &mut Session,
    model: &Model,
    in_tool_loop: bool,
    abort_signal: Option<AbortSignal>,
) -> Result<()> {
    if abort_signal.as_ref().is_some_and(is_aborted) {
        bail!("Sub-agent `_{role}_` interrupted (CTRL+C)");
    }
    let is_design =
        crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Design;
    let outcome = tokio::select! {
        biased;
        _ = wait_optional_abort(&abort_signal) => {
            bail!("Sub-agent `_{role}_` interrupted (CTRL+C)")
        }
        _ = tokio::signal::ctrl_c(), if is_design => {
            if let Some(ref signal) = abort_signal {
                signal.set_ctrlc();
            }
            bail!("Sub-agent `_{role}_` interrupted (CTRL+C)")
        }
        ret = compress_code_session(config, role, session, model, in_tool_loop) => ret,
    };
    match outcome {
        Ok(Some((before, after))) => {
            let threshold = config.settings.compression_for_code_agent(role).threshold;
            let delta = after as isize - before as isize;
            crate::infra::harness::logs::activity::log_event(
                &config.settings.harness,
                role,
                "compress",
                "",
                &format!(
                    "compressed session from {before} to {after} tokens ({delta:+} tokens, threshold {threshold})"
                ),
                &model.id(),
                0,
                0,
                0,
                0.0,
            );
        }
        Ok(None) => {}
        Err(err) => {
            log::warn!("Failed to compress _{role}_ session: {err:#}");
        }
    }
    Ok(())
}

/// Compresses at the end of a CODE turn; returns `true` when aborted by CTRL+C.
pub(crate) async fn compress_after_code_turn(
    config: &AppContext,
    role: &str,
    session: &mut Session,
    abort_signal: Option<AbortSignal>,
) -> bool {
    let _pilot_guard = SubagentPilotGuard::new(config, role);
    let Ok(model) = resolve_subagent_model(config) else {
        return false;
    };
    maybe_compress_code_session(config, role, session, &model, false, abort_signal)
        .await
        .is_err()
}

struct RoundNudge {
    limit: i64,
    sent: bool,
}

impl RoundNudge {
    fn new(limit: i64) -> Self {
        Self { limit, sent: false }
    }

    /// Injects a single wrap-up nudge per invocation once `round >= limit` (when `limit >= 0`),
    /// without cutting off the session.
    fn apply(
        &mut self,
        config: &AppContext,
        role: &str,
        model_id: &str,
        round: i64,
        usage: (u64, u64, u64),
        messages: &mut Vec<Message>,
    ) -> Option<Message> {
        if self.sent || self.limit < 0 || round < self.limit {
            return None;
        }
        self.sent = true;
        let (total_in, total_cached, total_out) = usage;
        let limit = self.limit;
        say!(
            Warning,
            "Sub-agent _{role}_ reached {limit} rounds (max_rounds_before_nudge) — sending a wrap-up nudge; adjust code.agents.{role}.max_rounds_before_nudge or code.max_rounds_before_nudge in config.yaml if needed"
        );
        crate::infra::harness::logs::activity::log_event(
            &config.settings.harness,
            role,
            "max_rounds_nudge",
            "",
            &format!(
                "nudge sent at round {round}, in={total_in} cached={total_cached} out={total_out}"
            ),
            model_id,
            // Each round has its own row.
            0,
            0,
            0,
            0.0,
        );
        let nudge = format!(
            "You have reached {limit} rounds (`max_rounds_before_nudge`). Wrap up now with a concise, complete final answer using what you already have. Do not start new exploration; only call a tool if it is strictly required to record your final result (such as writing an outline, exploration note, or task report), otherwise reply directly without tool calls."
        );
        if let Some(last) = messages.last_mut()
            && last.role == MessageRole::User
            && let MessageContent::Text(text) = &mut last.content
        {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&nudge);
            return None;
        }
        let msg = Message::new(MessageRole::User, MessageContent::Text(nudge));
        messages.push(msg.clone());
        Some(msg)
    }
}

fn prepare_subagent_functions(
    config: &AppContext,
    role: &str,
) -> Vec<crate::domain::client::FunctionDeclaration> {
    let requested: Vec<&str> = harness_role_tool_cap(role).to_vec();
    let mut functions = {
        let cfg = config.conversation.read();
        build_subagent_functions(
            role,
            &requested,
            cfg.tool_registry.read().functions.declarations(),
        )
    };
    describe_listed_commands(&mut functions, &config.settings.harness.read());
    let root = config.project().unwrap_or_default();
    describe_code_tools(&mut functions, &config.settings.harness.read(), &root);
    describe_web_search(&mut functions, &config.settings.search.read());
    functions
}

fn record_subagent_round(
    config: &AppContext,
    role: &str,
    model: &Model,
    output: &crate::domain::client::ChatCompletionsOutput,
    round: i64,
) -> Option<(u64, u64, u64, f64)> {
    let spent = {
        let mut conversation = config.conversation.write();
        // Its totals are kept there.
        dev_state_mut(&mut conversation);
        conversation.record_request(Request::CodeAgent, model, output)
    }?;
    let (in_tok, cached, out_tok) = (spent.input_tokens, spent.cached_tokens, spent.output_tokens);
    let cache_pct = if in_tok == 0 {
        0.0
    } else {
        cached as f64 / in_tok as f64 * 100.0
    };
    let mut detail = format!("round {round}, cache {cache_pct:.0}%");
    if spent.has_unknown_cost {
        detail.push_str(crate::base::activity::WITHOUT_PRICE);
    }
    crate::infra::harness::logs::activity::log_event(
        &config.settings.harness,
        role,
        "llm_round",
        "",
        &detail,
        &model.id(),
        in_tok,
        cached,
        out_tok,
        spent.cost_usd,
    );
    Some((in_tok, cached, out_tok, spent.cost_usd))
}

async fn eval_subagent_tool_calls(
    config: &AppContext,
    role: &str,
    tool_calls: &[crate::domain::client::ToolCall],
    is_design: bool,
    abort_signal: &Option<AbortSignal>,
) -> Result<Vec<crate::domain::client::ToolResult>> {
    // Commands and sub-agents handle CTRL+C themselves: it must only stop them.
    let handles_ctrl_c = tool_calls
        .iter()
        .any(|v| is_delegate_tool(&v.name) || is_oracle_tool(&v.name) || is_code_tool(&v.name));
    tokio::select! {
        biased;
        _ = wait_optional_abort(abort_signal), if !handles_ctrl_c => {
            bail!("Sub-agent `_{role}_` interrupted (CTRL+C)")
        }
        _ = tokio::signal::ctrl_c(), if is_design && !handles_ctrl_c => {
            if let Some(signal) = abort_signal {
                signal.set_ctrlc();
            }
            bail!("Sub-agent `_{role}_` interrupted (CTRL+C)")
        }
        ret = eval_tool_calls(config, tool_calls.to_vec(), abort_signal.clone()) => {
            ret.context("Sub-agent tool call evaluation failed")
        }
    }
}

fn record_subagent_tool_round(
    role: &str,
    session: &mut Session,
    tool_calls: &[crate::domain::client::ToolCall],
    results: Vec<crate::domain::client::ToolResult>,
    text: &str,
    new_messages: &mut Vec<Message>,
) -> Result<Option<String>> {
    let earlier = session
        .messages()
        .iter()
        .rev()
        .map_while(|v| match &v.content {
            MessageContent::ToolCalls(round) => Some(round.tool_results.as_slice()),
            _ => None,
        });
    crate::infra::chat::check_invalid_streak(earlier, &results)?;
    // One assistant message holds the calls and their results: each client
    // splits it as its API expects. `eval_tool_calls` returns nothing when
    // every result is null, so results are then synthesized.
    let results = if results.is_empty() {
        tool_calls
            .iter()
            .map(|call| crate::domain::client::ToolResult::new(call.clone(), json!("DONE")))
            .collect()
    } else {
        results
    };
    let outline_written = role == "outliner"
        && results.iter().any(|r| {
            r.call.name == "write_outline" && r.output["status"].as_str() == Some("written")
        });
    let assistant_msg = Message::new(
        MessageRole::Assistant,
        MessageContent::ToolCalls(crate::domain::client::MessageContentToolCalls::new(
            results,
            text.to_string(),
        )),
    );
    session.push_message(assistant_msg.clone());
    new_messages.push(assistant_msg);
    if is_caller_asked() {
        return Ok(Some("(waiting for the answer to my question)".to_string()));
    }
    if outline_written {
        return Ok(Some("Outline recorded.".to_string()));
    }
    Ok(None)
}

/// Returns the final text, the usage, and the messages to add to the session.
pub(crate) async fn run_subagent_session_inner(
    config: &AppContext,
    role: &str,
    session: &mut Session,
    max_rounds_before_nudge: i64,
    abort_signal: Option<AbortSignal>,
) -> Result<(String, u64, u64, u64, f64, Vec<Message>)> {
    let _pilot_guard = SubagentPilotGuard::new(config, role);
    let model = resolve_subagent_model(config)?;
    let client = config.init_client(model.clone())?;
    session.set_model(model.clone());
    let functions = prepare_subagent_functions(config, role);

    let mut new_messages: Vec<Message> = Vec::new();
    let (mut total_in, mut total_cached, mut total_out, mut total_cost) =
        (0u64, 0u64, 0u64, 0.0f64);
    let mut final_text;
    let mut round: i64 = 0;
    let mut nudge = RoundNudge::new(max_rounds_before_nudge);
    loop {
        if let Some(ref signal) = abort_signal
            && is_aborted(signal)
        {
            bail!("Sub-agent `_{role}_` interrupted (CTRL+C)");
        }
        maybe_compress_code_session(config, role, session, &model, true, abort_signal.clone())
            .await?;
        if let Some(nudge_msg) = nudge.apply(
            config,
            role,
            &model.id(),
            round,
            (total_in, total_cached, total_out),
            session.messages_mut(),
        ) {
            new_messages.push(nudge_msg);
        }
        let current_round = round;
        round += 1;
        let data = build_subagent_completion_data_for_round_with_date(
            config,
            session,
            &model,
            &functions,
            &crate::base::current_date(),
        );
        let is_design =
            crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Design;
        let output = tokio::select! {
            biased;
            _ = wait_optional_abort(&abort_signal) => {
                bail!("Sub-agent `_{role}_` interrupted (CTRL+C)")
            }
            _ = tokio::signal::ctrl_c(), if is_design => {
                if let Some(ref signal) = abort_signal {
                    signal.set_ctrlc();
                }
                bail!("Sub-agent `_{role}_` interrupted (CTRL+C)")
            }
            ret = subagent_chat_completions(&*client, config, role, data, abort_signal.clone()) => {
                ret.context("Sub-agent chat-completions call failed")?
            }
        };
        if let Some((in_tok, cached, out_tok, cost)) =
            record_subagent_round(config, role, &model, &output, current_round)
        {
            total_in += in_tok;
            total_cached += cached;
            total_out += out_tok;
            total_cost += cost;
        }
        if output.is_cut {
            say!(Warning, "{ANSWER_CUT}");
        }
        if output.tool_calls.is_empty() {
            final_text = output.text;
            if output.is_cut {
                // Its caller would take it for the whole answer.
                final_text.push_str(&format!("\n\nWarning: {ANSWER_CUT}"));
            }
            break;
        }
        let results =
            eval_subagent_tool_calls(config, role, &output.tool_calls, is_design, &abort_signal)
                .await?;
        if let Some(stop_text) = record_subagent_tool_round(
            role,
            session,
            &output.tool_calls,
            results,
            &output.text,
            &mut new_messages,
        )? {
            final_text = stop_text;
            break;
        }
    }

    // Strip leading `<think>...</think>` only on the value returned to the parent;
    // the sub-agent's own session history keeps its raw messages for continuity.
    let final_text = strip_think_tag(&final_text).trim().to_string();

    Ok((
        final_text,
        total_in,
        total_cached,
        total_out,
        total_cost,
        new_messages,
    ))
}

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
    if tool == "dispatch_dev" {
        let task_id = required_task_id(tool, arguments)?;
        if let Some(closed) = outline_task(config, &task_id, &abort_signal).await? {
            say!(Done, "{closed}");
            return Ok(Some(
                json!({"agent": "_outliner", "tool": tool, "response": closed}),
            ));
        }
    }
    let pilot = dev_state(&config.conversation.read()).pilot.clone();
    let mut user_message = build_delegate_user_message_for_role(tool, arguments, pilot.as_deref())?;
    let (mut session_name, mut persistent) = session_name(role, arguments);
    let mut tester = None;
    if tool == "ask_tester" {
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
        crate::infra::harness::agents::tester_turn::wait(&session_name, turn);
        return output.map(Some);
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
    let task = validate_dispatch_task(&dir, task_id)?;
    if !is_outlined(&task) {
        let project = std::env::current_dir()?;
        if let Some(closed) = close_if_validation_only(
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
    }
    loop {
        let task = write_outline(config, &dir, task_id, abort_signal).await?;
        let signal = abort_signal.clone();
        let closed = close_if_already_done(&config.settings, &dir, &task, signal).await?;
        if closed.is_some() || is_outlined(&task) {
            return Ok(closed);
        }
    }
}

async fn write_outline(
    config: &AppContext,
    dir: &Path,
    task_id: &str,
    abort_signal: &Option<AbortSignal>,
) -> Result<BacklogTask> {
    let mut task = validate_dispatch_task(dir, task_id)?;
    if is_outlined(&task) {
        return Ok(task);
    }
    say!(Next, "_outliner traces the scope of {task_id}");
    let session_name = format!("outliner-{task_id}");
    let run = crate::infra::harness::board::run::deliverable_run(dir, &task.deliverable)?;
    let project = std::env::current_dir()?;
    let mut request = describe_request_with_cache(dir, &project, &task, &run.changed_since_plan)
        + &crate::infra::harness::agents::blackboard_tools::describe_deliverable_explorations(
            dir,
            &task.deliverable,
        );
    for _ in 0..MAX_OUTLINE_REQUESTS {
        let signal = abort_signal.clone();
        let tool = "dispatch_dev";
        run_delegate(
            config,
            tool,
            "outliner",
            &session_name,
            true,
            &request,
            signal,
        )
        .await?;
        crate::domain::ui_port::start_line();
        task = validate_dispatch_task(dir, task_id)?;
        if is_outlined(&task) {
            return Ok(task);
        }
        request = format!("The outline of {task_id} is not recorded: call `write_outline`.");
    }
    bail!("_outliner did not record the outline of {task_id}, so the task was not started")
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
        role,
        "delegate_start",
        tool,
        &format!("delegation start to _{role}_"),
        "",
        0,
        0,
        0,
        0.0,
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
        return session.map(|_| Value::Null);
    }
    let (text, in_tok, cached_tok, out_tok, cost) = session?;
    crate::infra::harness::logs::activity::log_event(
        &config.settings.harness,
        role,
        "delegate_end",
        tool,
        &format!(
            "delegation end, back from _{role}_, in={in_tok} cached={cached_tok} out={out_tok}"
        ),
        "",
        // Each of its rounds has its own row.
        0,
        0,
        0,
        0.0,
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
        "agent": format!("_{role}"),
        "tool": tool,
        "response": text,
        "usage": {
            "input_tokens": in_tok,
            "cached_tokens": cached_tok,
            "output_tokens": out_tok,
            "cost_usd": cost,
        },
        "session": format!("persistent-pilot_sessions/{phase}/{session_name}.yaml"),
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        AbortSignal, AppContext, ChatCompletionsData, Message, MessageContent, MessageRole, Model,
        Result, RoundNudge, SubagentPilotGuard, bail, build_subagent_completion_data,
        build_subagent_completion_data_for_round_with_date, build_subagent_functions,
        build_subagent_system_prompt, eval_tool_calls, harness_role_tool_cap, is_aborted,
        is_delegate_tool, json, patch_messages_with_date, resolve_subagent_model,
        subagent_chat_completions,
    };
    use crate::domain::client::{Client, FunctionDeclaration, StreamSink};
    use crate::domain::harness::assets::{HARNESS_ROLES, HARNESS_TOOLS};

    use anyhow::Context;

    #[test]
    fn every_role_is_offered_exactly_its_tools() {
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            let mut expected: Vec<&str> = cap.to_vec();
            expected.sort_unstable();
            let functions = build_subagent_functions(role, &HARNESS_TOOLS, &[]);
            let names: Vec<&str> = functions.iter().map(|v| v.name.as_str()).collect();
            assert_eq!(names, expected, "{role}");
        }
        let can_delegate = |role: &&str| {
            harness_role_tool_cap(role)
                .iter()
                .any(|v| is_delegate_tool(v))
        };
        let delegating: Vec<&str> = HARNESS_ROLES.into_iter().filter(can_delegate).collect();
        // Never an agent that another one calls, or they could call each other for ever.
        assert_eq!(
            delegating,
            ["auditor", "lead", "planner", "reviewer", "specifier"]
        );
    }

    #[test]
    fn subagent_functions_respect_role_cap() {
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
    fn unknown_role_yields_no_functions_fail_closed() {
        let fns = build_subagent_functions("_nope", &["read_spec", "run_read", "run_oracle"], &[]);
        assert!(fns.is_empty());
    }

    struct FlakyThenOkClient {
        model: Model,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        failures: usize,
    }

    #[async_trait::async_trait]
    impl Client for FlakyThenOkClient {
        fn model(&self) -> &Model {
            &self.model
        }
        async fn chat_completions(
            &self,
            _data: ChatCompletionsData,
        ) -> Result<crate::domain::client::ChatCompletionsOutput> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if n <= self.failures {
                bail!("Service Unavailable (status: 503)");
            }
            Ok(crate::domain::client::ChatCompletionsOutput::new(
                "ok after retry",
            ))
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut dyn StreamSink,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming not supported by the mock")
        }
    }

    #[tokio::test]
    async fn llm_call_retries_twice_on_transient_then_success() {
        let config = AppContext::default().with_native_tools(std::sync::Arc::new(
            crate::infra::harness::agents::tools::HarnessTools::default(),
        ));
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

    struct Always400 {
        model: Model,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl Client for Always400 {
        fn model(&self) -> &Model {
            &self.model
        }
        async fn chat_completions(
            &self,
            _data: ChatCompletionsData,
        ) -> Result<crate::domain::client::ChatCompletionsOutput> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            bail!("Bad Request (status: 400)");
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut dyn StreamSink,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming not supported by the mock")
        }
    }

    #[tokio::test]
    async fn llm_call_does_not_retry_on_4xx() {
        let config = AppContext::default().with_native_tools(std::sync::Arc::new(
            crate::infra::harness::agents::tools::HarnessTools::default(),
        ));
        config.settings.run.write().stream = false;
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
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
    fn subagent_system_prompt_pushed_only_once_on_reload() {
        use crate::domain::session::state::Session;
        let mut session = Session::default();
        session.set_save_session(Some(false));
        session.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text("existing system".to_string()),
        ));
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("old question".to_string()),
        ));
        let before = session.messages_mut().len();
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

    struct NudgeThenFinishClient {
        model: Model,
        calls: std::sync::atomic::AtomicUsize,
        finish_on_call: usize,
        nudge_counts: std::sync::Mutex<Vec<usize>>,
    }

    impl NudgeThenFinishClient {
        fn new(finish_on_call: usize) -> Self {
            Self {
                model: Model::new("mock", "mock-model"),
                calls: std::sync::atomic::AtomicUsize::new(0),
                finish_on_call,
                nudge_counts: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl Client for NudgeThenFinishClient {
        fn model(&self) -> &Model {
            &self.model
        }
        async fn chat_completions(
            &self,
            data: ChatCompletionsData,
        ) -> Result<crate::domain::client::ChatCompletionsOutput> {
            let count = data
                .messages
                .iter()
                .filter(|m| match &m.content {
                    MessageContent::Text(t) => t.contains("max_rounds_before_nudge"),
                    _ => false,
                })
                .count();
            self.nudge_counts.lock().unwrap().push(count);
            let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if call >= self.finish_on_call {
                return Ok(crate::domain::client::ChatCompletionsOutput {
                    text: "clean wrapped response".to_string(),
                    tool_calls: vec![],
                    input_tokens: Some(1),
                    output_tokens: Some(1),
                    cached_tokens: Some(0),
                    cache_write_extra: 0,
                    is_cut: false,
                });
            }
            Ok(crate::domain::client::ChatCompletionsOutput {
                text: "working".to_string(),
                tool_calls: vec![crate::domain::client::ToolCall::new(
                    "read_spec".to_string(),
                    json!({"spec_id": "S-1"}),
                    Some(format!("call-{call}")),
                )],
                input_tokens: Some(1),
                output_tokens: Some(1),
                cached_tokens: Some(0),
                cache_write_extra: 0,
                is_cut: false,
            })
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut dyn StreamSink,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            bail!("streaming not supported by the mock")
        }
    }

    #[tokio::test]
    async fn max_rounds_before_nudge_sends_single_nudge_without_truncating() {
        let config = AppContext::default().with_native_tools(std::sync::Arc::new(
            crate::infra::harness::agents::tools::HarnessTools::default(),
        ));
        config.settings.run.write().stream = false;
        config.conversation.write().chat_model = "mock:mock-model".to_string();
        config.tool_registry.write().functions = {
            let mut f = crate::domain::tools::registry::Functions::default();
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
        // Finishes on call 3 even though the nudge triggers after round 1: no hard cutoff
        // and the nudge is only injected once.
        let client = NudgeThenFinishClient::new(3);
        let (text, _in, _cached, _out, _new) = run_inner_with_mock(
            &config,
            "explorer",
            &mut messages,
            1,
            None,
            "2026-12-21",
            &client,
        )
        .await
        .expect("expected no blocking Err");
        assert_eq!(text, "clean wrapped response");
        assert_eq!(*client.nudge_counts.lock().unwrap(), vec![0, 1, 1]);
    }

    #[test]
    fn round_nudge_zero_merges_into_trailing_user_message() {
        let config = AppContext::default();
        let mut messages = vec![Message::new(
            MessageRole::User,
            MessageContent::Text("initial prompt".to_string()),
        )];
        let mut nudge = RoundNudge::new(0);
        let pushed = nudge.apply(&config, "explorer", "mock:m", 0, (0, 0, 0), &mut messages);
        assert!(pushed.is_none());
        assert_eq!(messages.len(), 1);
        match &messages[0].content {
            MessageContent::Text(t) => {
                assert!(t.contains("initial prompt"), "{t}");
                assert!(t.contains("max_rounds_before_nudge"), "{t}");
            }
            other => panic!("expected text message, got {other:?}"),
        }
    }

    async fn run_inner_with_mock(
        config: &AppContext,
        role: &str,
        messages: &mut Vec<Message>,
        max_rounds_before_nudge: i64,
        abort_signal: Option<AbortSignal>,
        current_date: &str,
        client: &dyn Client,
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
        let final_text;
        let _pilot_guard = SubagentPilotGuard::new(config, role);
        let mut round: i64 = 0;
        let mut nudge = RoundNudge::new(max_rounds_before_nudge);
        loop {
            if let Some(ref signal) = abort_signal
                && is_aborted(signal)
            {
                bail!("Sub-agent `_{role}_` interrupted (CTRL+C)");
            }
            if let Some(nudge_msg) = nudge.apply(
                config,
                role,
                &model.id(),
                round,
                (total_in, total_cached, total_out),
                messages,
            ) {
                new_messages.push(nudge_msg);
            }
            round += 1;
            let system_prompt_date = config.settings.run.read().system_prompt_date;
            patch_messages_with_date(messages, &model, system_prompt_date, current_date);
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
                break;
            }
            let results = eval_tool_calls(config, output.tool_calls.clone(), abort_signal.clone())
                .await
                .context("Sub-agent tool call evaluation failed")?;
            let results = if results.is_empty() {
                output
                    .tool_calls
                    .iter()
                    .map(|call| crate::domain::client::ToolResult::new(call.clone(), json!("DONE")))
                    .collect()
            } else {
                results
            };
            let assistant_msg = Message::new(
                MessageRole::Assistant,
                MessageContent::ToolCalls(crate::domain::client::MessageContentToolCalls::new(
                    results,
                    output.text.clone(),
                )),
            );
            messages.push(assistant_msg.clone());
            new_messages.push(assistant_msg);
        }
        Ok((final_text, total_in, total_cached, total_out, new_messages))
    }

    #[test]
    fn code_session_date_midnight() {
        use crate::domain::session::state::Session;

        let config = AppContext::default();
        config.settings.run.write().system_prompt_date = true;
        let mut model = Model::new("mock", "code");
        model.data_mut().no_system_message = true;
        let mut session = Session::default();
        session.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text("CODE system".to_string()),
        ));
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("first CODE request".to_string()),
        ));

        let build_request = |session: &mut Session, current_date: &str| {
            let raw_before = serde_json::to_string(session.messages()).unwrap();
            let data = build_subagent_completion_data_for_round_with_date(
                &config,
                session,
                &model,
                &[],
                current_date,
            );
            assert_eq!(
                serde_json::to_string(session.messages()).unwrap(),
                raw_before,
                "request construction must not mutate raw session history"
            );
            let request_text = data
                .messages
                .iter()
                .map(|message| message.content.to_text())
                .collect::<Vec<_>>()
                .join("\n");
            let date_lines: Vec<&str> = request_text
                .lines()
                .filter(|line| line.starts_with("Current date:"))
                .collect();
            assert_eq!(date_lines, vec!["Current date: 2026-12-21"]);
            assert!(!request_text.contains("Current date: 2026-12-22"));
        };

        build_request(&mut session, "2026-12-21");
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("second CODE request".to_string()),
        ));
        build_request(&mut session, "2026-12-22");
    }

    fn agent_model_config() -> AppContext {
        use crate::domain::config::providers::{ModelData, ProviderEntry};

        let config = AppContext::default();
        config.conversation.write().client_runtime =
            std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
        let mut base = ModelData::new("base");
        base.reasoning = Some(json!("low"));
        let mut other = ModelData::new("other");
        other.reasoning = Some(json!("low"));
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("mock", vec![base, other])];
        {
            let mut conversation = config.conversation.write();
            conversation.working_mode = crate::domain::config::WorkingMode::Dev;
            conversation.code_model = Some("mock:base".to_string());
        }
        config
    }

    #[test]
    fn code_agent_reasoning_overrides_the_model_and_empty_settings_use_client_defaults() {
        use crate::domain::config::settings::AgentSettings;

        let config = agent_model_config();
        let reasoning = json!({ "reasoning_effort": "high", "prompt_mode": "reasoning" });
        config.settings.harness.write().agents.insert(
            "reviewer".to_string(),
            AgentSettings {
                model: Some("mock:other".to_string()),
                reasoning: Some(reasoning.clone()),
                temperature: Some(0.2),
                top_p: Some(0.8),
                ..Default::default()
            },
        );
        config
            .settings
            .harness
            .write()
            .agents
            .insert("specifier".to_string(), AgentSettings::default());

        crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "_reviewer");
        let model = resolve_subagent_model(&config).unwrap();
        assert_eq!(model.id(), "mock:other");
        assert_eq!(model.reasoning(), Some(&reasoning));
        let data = build_subagent_completion_data(&config, &[], &[]);
        assert_eq!(data.temperature, Some(0.2));
        assert_eq!(data.top_p, Some(0.8));

        crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "_specifier");
        let inherited = resolve_subagent_model(&config).unwrap();
        assert_eq!(inherited.id(), "mock:base");
        assert_eq!(inherited.reasoning(), Some(&json!("low")));
        let data = build_subagent_completion_data(&config, &[], &[]);
        assert_eq!(data.temperature, None);
        assert_eq!(data.top_p, None);
    }

    #[test]
    fn empty_agent_reasoning_uses_the_client_model_default() {
        use crate::domain::config::WorkingMode;
        use crate::domain::config::providers::{ModelData, ProviderEntry};
        use crate::domain::config::settings::AgentSettings;

        let config = AppContext::default();
        config.conversation.write().client_runtime =
            std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
        let mut listed = ModelData::new("base");
        listed.reasoning = Some(json!("low"));
        config.settings.providers.write().clients = vec![ProviderEntry::new("mock", vec![listed])];
        {
            let mut conversation = config.conversation.write();
            conversation.working_mode = WorkingMode::Dev;
            conversation.code_model = Some("mock:base".to_string());
            conversation.model = Model::new("mock", "base");
            // A live conversation override must not become the agent's default.
            conversation.model.data_mut().reasoning = Some(json!("high"));
        }
        for model_id in [None, Some("mock:base".to_string())] {
            config.settings.harness.write().agents.insert(
                "specifier".to_string(),
                AgentSettings {
                    model: model_id,
                    ..Default::default()
                },
            );
            crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "_specifier");
            let model = resolve_subagent_model(&config).unwrap();
            assert_eq!(model.id(), "mock:base");
            assert_eq!(model.reasoning(), Some(&json!("low")));
        }
    }

    #[test]
    fn subagent_pilot_guard_restores_current_turn_and_next_turn_reloads() {
        use crate::domain::config::settings::AgentSettings;
        use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};

        let config = agent_model_config();
        config.settings.harness.write().agents.insert(
            "reviewer".to_string(),
            AgentSettings {
                model: Some("mock:base".to_string()),
                reasoning: Some(json!("high")),
                temperature: Some(0.1),
                top_p: Some(0.9),
                ..Default::default()
            },
        );
        config.settings.harness.write().agents.insert(
            "dev".to_string(),
            AgentSettings {
                model: Some("mock:other".to_string()),
                reasoning: Some(json!("medium")),
                temperature: Some(0.7),
                top_p: Some(0.2),
                ..Default::default()
            },
        );
        crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "_reviewer");
        {
            let guard = SubagentPilotGuard::new(&config, "dev");
            assert_eq!(
                resolve_subagent_model(&config).unwrap().reasoning(),
                Some(&json!("medium"))
            );
            // A reload during the child turn must not change the parent turn being restored.
            config.settings.harness.write().agents.insert(
                "reviewer".to_string(),
                AgentSettings {
                    model: Some("mock:other".to_string()),
                    reasoning: Some(json!("low")),
                    temperature: Some(0.2),
                    top_p: Some(0.3),
                    ..Default::default()
                },
            );
            drop(guard);
        }
        {
            let conversation = config.conversation.read();
            let state = dev_state(&conversation);
            assert_eq!(state.pilot.as_deref(), Some("_reviewer"));
            assert_eq!(state.pilot_model.as_deref(), Some("mock:base"));
            assert_eq!(state.pilot_reasoning, Some(json!("high")));
            assert_eq!(state.pilot_temperature, Some(0.1));
            assert_eq!(state.pilot_top_p, Some(0.9));
        }

        // The next complete parent turn loads the reloaded YAML.
        crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "_reviewer");
        let next_turn = resolve_subagent_model(&config).unwrap();
        assert_eq!(next_turn.id(), "mock:other");
        assert_eq!(next_turn.reasoning(), Some(&json!("low")));
        let data = build_subagent_completion_data(&config, &[], &[]);
        assert_eq!(data.temperature, Some(0.2));
        assert_eq!(data.top_p, Some(0.3));

        dev_state_mut(&mut config.conversation.write()).clear_pilot();
        {
            let _guard = SubagentPilotGuard::new(&config, "dev");
        }
        let conversation = config.conversation.read();
        let state = dev_state(&conversation);
        assert_eq!(state.pilot, None);
        assert_eq!(state.pilot_model, None);
        assert_eq!(state.pilot_reasoning, None);
        assert_eq!(state.pilot_temperature, None);
        assert_eq!(state.pilot_top_p, None);
    }

    #[test]
    fn build_subagent_completion_data_masks_old_tool_outputs_in_copy_only() {
        use crate::domain::client::{MessageContentToolCalls, ToolCall, ToolResult};
        use crate::domain::config::settings::DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST;

        let turns = 8;
        let mut messages: Vec<Message> = Vec::new();
        for i in 0..turns {
            messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("question {i}")),
            ));
            let output = serde_json::Value::String(format!("output of turn {i}"));
            let call = ToolCall::new(format!("tool_{i}"), serde_json::json!({}), None);
            let tool_calls =
                MessageContentToolCalls::new(vec![ToolResult::new(call, output)], String::new());
            messages.push(Message::new(
                MessageRole::Tool,
                MessageContent::ToolCalls(tool_calls),
            ));
        }
        let source_before = messages.clone();

        let config = AppContext::default();
        let data = build_subagent_completion_data(&config, &messages, &[]);

        let tool_messages: Vec<&Message> = data
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::Tool)
            .collect();
        assert_eq!(tool_messages.len(), turns);
        let masked_count = turns - DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST;
        for (i, m) in tool_messages.iter().enumerate() {
            let MessageContent::ToolCalls(tc) = &m.content else {
                panic!("expected ToolCalls content");
            };
            let output = tc.tool_results[0].output.as_str().unwrap();
            if i < masked_count {
                assert!(
                    output.starts_with("[MASKED: output of "),
                    "old turn {i} must be masked, got: {output}"
                );
            } else {
                assert_eq!(
                    output,
                    format!("output of turn {i}"),
                    "recent turn {i} must keep its real output"
                );
            }
        }
        assert_eq!(
            serde_json::to_string(&messages).unwrap(),
            serde_json::to_string(&source_before).unwrap(),
            "source Vec must be unchanged"
        );
    }

    #[tokio::test]
    async fn code_agent_compression_respects_per_agent_threshold() {
        use super::compress_code_session;
        use crate::domain::config::providers::{ModelData, ProviderEntry};
        use crate::domain::config::settings::AgentSettings;
        use crate::domain::session::state::Session;

        let config = AppContext::default();
        config.conversation.write().client_runtime =
            std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
        {
            let mut conversation = config.conversation.write();
            conversation.working_mode = crate::domain::config::WorkingMode::Dev;
            conversation.code_model = Some("openai:gpt-4o".to_string());
        }
        config.settings.run.write().echo = true;
        config.settings.sessions.write().compress_threshold = 1;
        config.settings.sessions.write().compress_keep_last = 1;
        config.settings.harness.write().agents.insert(
            "dev".to_string(),
            AgentSettings {
                compress_threshold: Some(0),
                ..Default::default()
            },
        );

        let model = config.retrieve_model("openai:gpt-4o").unwrap();
        let make_session = || {
            let mut s = Session::default();
            s.push_message(Message::new(
                MessageRole::System,
                MessageContent::Text("sys".into()),
            ));
            s.push_message(Message::new(
                MessageRole::User,
                MessageContent::Text("task 1".into()),
            ));
            s.push_message(Message::new(
                MessageRole::Assistant,
                MessageContent::Text("reply 1".into()),
            ));
            s.push_message(Message::new(
                MessageRole::User,
                MessageContent::Text("task 2".into()),
            ));
            s.push_message(Message::new(
                MessageRole::Assistant,
                MessageContent::Text("reply 2".into()),
            ));
            s
        };

        // `dev` has compress_threshold: 0 -> never compresses despite global threshold 1.
        let mut dev_session = make_session();
        assert!(
            compress_code_session(&config, "dev", &mut dev_session, &model, false)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(dev_session.compressed_up_to, 0);

        // `planner` has no override -> inherits global threshold 1 and compresses.
        let mut planner_session = make_session();
        assert!(
            compress_code_session(&config, "planner", &mut planner_session, &model, false)
                .await
                .unwrap()
                .is_some()
        );
        assert!(planner_session.compressed_up_to > 0);
        assert!(planner_session.has_compressed_messages());
    }

    #[tokio::test]
    async fn interrupted_post_turn_compression_still_persists_subagent_session() {
        use super::finish_subagent_session;
        use crate::base::create_abort_signal;
        use crate::domain::config::providers::{ModelData, ProviderEntry};
        use crate::domain::session::state::Session;

        let config = AppContext::default();
        config.conversation.write().client_runtime =
            std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
        {
            let mut conversation = config.conversation.write();
            conversation.working_mode = crate::domain::config::WorkingMode::Dev;
            conversation.code_model = Some("openai:gpt-4o".to_string());
        }

        let dir = std::env::temp_dir().join(format!(
            "penpen-subagent-abort-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let mut session = Session::default();
        session.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text("sys".into()),
        ));
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("do task".into()),
        ));

        let signal = create_abort_signal();
        signal.set_ctrlc();

        let err = finish_subagent_session(
            &config,
            "dev",
            "dev-T-1",
            true,
            Some(&dir),
            Some("exec"),
            session,
            Ok(("finished answer".into(), 10, 0, 5, 0.0, vec![])),
            Some(signal),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("interrupted"), "{err:#}");

        let saved_mem = {
            let cfg = config.conversation.read();
            super::dev_state(&cfg)
                .subagent_sessions
                .get("dev-T-1")
                .cloned()
        }
        .expect("session must still be persisted in memory on post-turn compression abort");
        let texts: Vec<String> = saved_mem
            .messages()
            .iter()
            .map(|m| m.content.to_text())
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("finished answer")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t.contains("interrupted")), "{texts:?}");
        assert!(
            crate::infra::harness::runtime::pilot_session::load_subagent_session(
                &dir, "exec", "dev-T-1"
            )
            .is_some()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_backlogger_is_scoped_to_current_deliverable_for_lead_only() {
        use crate::infra::harness::board::backlog::{Deliverable, add_deliverable};
        use crate::infra::harness::board::run;

        let root = std::env::temp_dir().join(format!(
            "penpen-lead-bl-scope-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let bb = root.join(".penpen/harness");
        std::fs::create_dir_all(&bb).unwrap();
        let d1 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            Deliverable {
                title: "D1".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let d2 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            Deliverable {
                title: "D2".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        run::start_deliverable(&bb, &d1, "base").unwrap();

        let _guard = crate::infra::harness::test_support::CWD_TEST_LOCK
            .lock()
            .unwrap();
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();

        let args_d2 = json!({"deliverable": d2, "question": "split task"});
        let err = super::build_delegate_user_message_for_role(
            "dispatch_backlogger",
            &args_d2,
            Some("_lead"),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains(&d1) && err.contains(&d2), "{err}");

        // `_lead` CAN dispatch for the active deliverable D-1, and `_planner` CAN dispatch for D-2.
        assert!(
            super::build_delegate_user_message_for_role(
                "dispatch_backlogger",
                &json!({"deliverable": d1, "question": "refine"}),
                Some("_lead"),
            )
            .is_ok()
        );
        assert!(
            super::build_delegate_user_message_for_role(
                "dispatch_backlogger",
                &args_d2,
                Some("_planner"),
            )
            .is_ok()
        );

        let _ = std::env::set_current_dir(cwd);
        let _ = std::fs::remove_dir_all(&root);
    }
}
