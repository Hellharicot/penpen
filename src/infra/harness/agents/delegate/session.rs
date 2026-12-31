use super::compress::{compress_after_code_turn, maybe_compress_code_session};
use super::prompt::{
    build_subagent_completion_data_for_round_with_date, build_subagent_functions,
    build_subagent_system_prompt, is_delegate_tool, note_interruption,
};
use super::stream::{
    SubagentPilotGuard, resolve_subagent_model, subagent_chat_completions, wait_optional_abort,
};
use crate::base::{AbortSignal, strip_think_tag};
use crate::domain::client::{Message, MessageContent, MessageRole, Model};
use crate::domain::conversation::role::RoleLike;
use crate::domain::conversation::usage::Request;
use crate::domain::harness::assets::harness_role_tool_cap;
use crate::domain::session::state::Session;
use crate::domain::ui_port::say;
use crate::infra::chat::{ANSWER_CUT, AppContext, eval_tool_calls};
use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};
use crate::infra::harness::runtime::routing::{is_aborted, is_caller_asked};
use crate::infra::harness::sandbox::code_check::describe_check_tool;
use crate::infra::tools::lsp::{ServersGuard, describe_code_tools, is_code_tool};
use crate::infra::tools::shell::{describe_listed_commands, is_oracle_tool};
use crate::infra::tools::web_search::describe_web_search;
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::path::Path;

type SubagentFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(String, u64, u64, u64, f64)>> + Send + 'a>,
>;

pub(crate) fn run_subagent_session_with_abort<'a>(
    config: &'a AppContext,
    role: &'a str,
    session_name: &'a str,
    persistent: bool,
    user_message: &'a str,
    max_rounds_before_nudge: usize,
    abort_signal: Option<AbortSignal>,
) -> SubagentFuture<'a> {
    Box::pin(async move {
        let _servers = ServersGuard::acquire();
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
            SubagentFinishCtx {
                role,
                session_name,
                persistent,
                harness_dir: harness_dir.as_deref(),
                phase_name: phase_name.as_deref(),
            },
            session,
            result,
            abort_signal,
        )
        .await
    })
}

pub(super) struct SubagentFinishCtx<'a> {
    pub(super) role: &'a str,
    pub(super) session_name: &'a str,
    pub(super) persistent: bool,
    pub(super) harness_dir: Option<&'a Path>,
    pub(super) phase_name: Option<&'a str>,
}

pub(super) async fn finish_subagent_session(
    config: &AppContext,
    ctx: SubagentFinishCtx<'_>,
    mut session: Session,
    result: Result<(String, u64, u64, u64, f64, Vec<Message>)>,
    abort_signal: Option<AbortSignal>,
) -> Result<(String, u64, u64, u64, f64)> {
    let SubagentFinishCtx {
        role,
        session_name,
        persistent,
        harness_dir,
        phase_name,
    } = ctx;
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

pub(super) struct RoundNudge {
    limit: usize,
    sent: bool,
}

impl RoundNudge {
    pub(super) fn new(limit: usize) -> Self {
        Self { limit, sent: false }
    }

    /// Injects a single wrap-up nudge per invocation once `round >= limit` (when `limit > 0`),
    /// without cutting off the session.
    pub(super) fn apply(
        &mut self,
        config: &AppContext,
        role: &str,
        model_id: &str,
        round: usize,
        usage: (u64, u64, u64),
        messages: &mut Vec<Message>,
    ) -> Option<Message> {
        if self.sent || self.limit == 0 || round < self.limit {
            return None;
        }
        self.sent = true;
        let (total_in, total_cached, total_out) = usage;
        let limit = self.limit;
        say!(
            Warning,
            "Sub-agent _{role}_ reached {limit} rounds (max_rounds_before_nudge) — sending a wrap-up nudge; adjust agents.{role}.max_rounds_before_nudge or max_rounds_before_nudge in code.toml if needed"
        );
        crate::infra::harness::logs::activity::log_event(
            &config.settings.harness,
            &crate::infra::harness::logs::activity::HarnessEvent {
                role,
                event: "max_rounds_nudge",
                detail: &format!(
                    "nudge sent at round {round}, in={total_in} cached={total_cached} out={total_out}"
                ),
                model: model_id,
                // Each round has its own row.
                ..Default::default()
            },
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
    describe_check_tool(&mut functions, &config.settings.harness.read());
    describe_web_search(&mut functions, &config.settings.search.read());
    functions
}

fn record_subagent_round(
    config: &AppContext,
    role: &str,
    model: &Model,
    output: &crate::domain::client::ChatCompletionsOutput,
    round: usize,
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
        &crate::infra::harness::logs::activity::HarnessEvent {
            role,
            event: "llm_round",
            detail: &detail,
            model: &model.id(),
            input_tokens: in_tok,
            cached_tokens: cached,
            output_tokens: out_tok,
            cost_usd: spent.cost_usd,
            ..Default::default()
        },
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
    let outline_written = role == "PenTrace"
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
    max_rounds_before_nudge: usize,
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
    let mut round: usize = 0;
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
