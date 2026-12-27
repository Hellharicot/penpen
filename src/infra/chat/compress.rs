//! Summarizing and compressing long CHAT and CODE sessions.
use crate::base::icons::WORKING;
use crate::base::strip_think_tag;
use crate::domain::client::{MessageContent, MessageRole, Model};
use crate::domain::conversation::role::{Role, RoleLike};
use crate::domain::conversation::usage::Request;
use crate::domain::session::compress::{
    SESSION_STATE_CLOSE_TAG, SESSION_STATE_OPEN_TAG, extract_session_state_block,
};
use crate::domain::session::messages::mask_old_tool_outputs;
use crate::domain::session::state::Session;
use crate::infra::chat::{AppContext, Input, chat_completions};

use anyhow::{Context, Result, bail};
use log::warn;

const MAX_TRANSCRIPT_TOOL_CHARS: usize = 600;

pub(in crate::infra::chat) const SUMMARIZE_PROMPT: &str = r#"You compress a chat transcript into a resumable state block. The transcript follows, one turn per line, prefixed "turn N USER:" / "turn N ASSISTANT:".
"turn N TOOL:" lines are the tool calls that ran, with their results, shortened.
Extract only the current state needed to resume work without re-reading prior turns. Keep the latest valid state; drop abandoned plans, resolved errors, duplicates.
Preserve verbatim: file paths, symbol names, CLI commands, config keys, active error messages. Line numbers only in NEXT.
Output ONLY bullet lines, one concise clause per bullet, tags in this order, omit empty tags:
- INTENT: why the user wants this (stable across pivots)
- GOAL: immediate target of the current step
- FACTS: confirmed constants (paths, signatures, versions, observed behavior)
- CONSTRAINTS: active rules and strict negations
- DONE: changes confirmed by an executed tool call, diff, or test output
- NEXT: remaining tasks, unverified edits, active errors
No prose, no headers, no other text. Wrap the bullets in <session_state>…</session_state>.
"#;

pub(in crate::infra::chat) const MERGE_PROMPT: &str = r#"You merge two state blocks into one. Block A (older) and block B (newer) follow inside <block_a>…</block_a> and <block_b>…</block_b>.
Rules per tag: INTENT keep A unless B explicitly shifts it; GOAL keep only B's; FACTS dedupe, on conflict for the same symbol/file/value keep B; CONSTRAINTS keep both unless B revokes one; DONE keep A+B unless B reverted an item; NEXT drop A items present in B's DONE or dropped by B, keep the rest, add B's.
Output ONLY bullet lines with the same tags and order as the compression format (- INTENT:, - GOAL:, - FACTS:, - CONSTRAINTS:, - DONE:, - NEXT:), omit empty tags. No prose.
"#;

/// Formats session messages as a transcript for the compression prompt:
/// one line per message, `turn N USER:` / `turn N ASSISTANT:` (turns share N), and
/// `turn N TOOL:` for each call, shortened. System messages are skipped.
pub(in crate::infra::chat) fn format_compress_transcript(
    messages: &[crate::domain::client::Message],
) -> String {
    let mut lines = Vec::new();
    let mut turn = 0usize;
    for message in messages {
        if let MessageContent::ToolCalls(round) = &message.content {
            if !round.text.is_empty() {
                lines.push(format!("turn {turn} ASSISTANT: {}", round.text));
            }
            for result in &round.tool_results {
                lines.push(format!(
                    "turn {turn} TOOL: {} {} -> {}",
                    result.call.name,
                    shorten(&result.call.arguments.to_string()),
                    shorten(&result.output.to_string())
                ));
            }
            continue;
        }
        match message.role {
            MessageRole::User => {
                turn += 1;
                lines.push(format!("turn {turn} USER: {}", message.content.to_text()));
            }
            MessageRole::Assistant => {
                lines.push(format!(
                    "turn {turn} ASSISTANT: {}",
                    message.content.to_text()
                ));
            }
            _ => {}
        }
    }
    lines.join("\n")
}

/// Enough to tell what was done.
fn shorten(text: &str) -> String {
    match text.char_indices().nth(MAX_TRANSCRIPT_TOOL_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// Wraps a summary in `<session_state>…</session_state>` (idempotent).
pub(in crate::infra::chat) fn wrap_session_state(summary: &str) -> String {
    let trimmed = summary.trim();
    if trimmed.starts_with(SESSION_STATE_OPEN_TAG) && trimmed.ends_with(SESSION_STATE_CLOSE_TAG) {
        return trimmed.to_string();
    }
    format!("{SESSION_STATE_OPEN_TAG}\n{trimmed}\n{SESSION_STATE_CLOSE_TAG}")
}

fn prompt_of(
    agent_store: &dyn crate::domain::conversation::agents::AgentStore,
    system_env: &dyn crate::domain::conversation::system_prompt::SystemEnv,
    role: Option<&str>,
    default: &str,
) -> Result<String> {
    match role {
        Some(agent) => {
            let Some(text) = agent_store.agent_text(agent) else {
                bail!("Unknown agent `{agent}`");
            };
            Ok(
                Role::new_with(agent, &text, |s| system_env.interpolate_variables(s))
                    .prompt()
                    .to_string(),
            )
        }
        None => Ok(default.to_string()),
    }
}

/// Token/cost metrics for a single summarization or merge LLM call.
#[derive(Debug, Clone)]
pub(crate) struct CompressCallStats {
    pub label: &'static str,
    pub model: String,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
    pub has_usage: bool,
    pub has_unknown_cost: bool,
}

impl CompressCallStats {
    pub fn detail(&self) -> String {
        if !self.has_usage {
            return format!("compress ({}), usage unavailable", self.label);
        }
        let cache_pct = if self.input_tokens == 0 {
            0.0
        } else {
            self.cached_tokens as f64 / self.input_tokens as f64 * 100.0
        };
        let mut detail = format!("compress ({}), cache {cache_pct:.0}%", self.label);
        if self.has_unknown_cost {
            detail.push_str(crate::base::activity::WITHOUT_PRICE);
        }
        detail
    }
}

/// Result of a compression attempt (used for logging and UI reporting).
#[derive(Debug, Clone)]
pub struct CompressReport {
    pub applied: bool,
    pub skip_reason: Option<&'static str>,
    pub model: String,
    pub raw_before: usize,
    pub before: usize,
    pub after: usize,
    pub evicted_count: usize,
    pub kept_count: usize,
    pub threshold: usize,
    pub effective_threshold: usize,
    pub in_tool_loop: bool,
    pub merge: bool,
    pub(crate) calls: Vec<CompressCallStats>,
}

impl CompressReport {
    pub fn delta(&self) -> isize {
        self.after as isize - self.before as isize
    }

    pub fn format_detail(&self) -> String {
        let mode = if self.in_tool_loop {
            "tool_loop"
        } else {
            "turn"
        };
        let calls = self.calls.len();
        let delta = self.delta();
        if self.applied {
            format!(
                "compressed session from {} to {} tokens ({delta:+} tokens, threshold {}/{}, raw {}, evicted {}, kept {}, {mode}, merge {}, {calls} call(s))",
                self.before,
                self.after,
                self.threshold,
                self.effective_threshold,
                self.raw_before,
                self.evicted_count,
                self.kept_count,
                self.merge,
            )
        } else {
            let reason = self.skip_reason.unwrap_or("skipped");
            format!(
                "skipped compression ({reason}): {} -> {} tokens ({delta:+} tokens, threshold {}/{}, raw {}, evicted {}, kept {}, {mode}, merge {}, {calls} call(s))",
                self.before,
                self.after,
                self.threshold,
                self.effective_threshold,
                self.raw_before,
                self.evicted_count,
                self.kept_count,
                self.merge,
            )
        }
    }
}

/// Minimum masked tokens in the evictable slice before auto-compression calls the LLM.
fn min_evictable_tokens(threshold: usize) -> usize {
    (threshold / 4).min(8_000)
}

/// Calls the compression model on `input`: with the dedicated `compress_model`
/// when set, otherwise `input`'s model (active session/role model in CHAT,
/// agent/pilot model in CODE).
async fn call_compress_model(
    config: &AppContext,
    compress_model: &Option<String>,
    input: &Input,
    label: &'static str,
    on_call: Option<&(dyn Fn(&CompressCallStats) + Send + Sync)>,
) -> Result<(String, CompressCallStats)> {
    let client = match compress_model.as_deref() {
        Some(model_id) => {
            let model = config
                .retrieve_model(model_id)
                .with_context(|| format!("Unable to resolve compress model '{model_id}'"))?;
            config.init_client(model)?
        }
        None => input.create_client()?,
    };
    let model_id = client.model().id();
    let output = chat_completions(&*client, input).await?;
    let spent =
        config
            .conversation
            .write()
            .record_request(Request::Compression, client.model(), &output);
    let stats = match spent {
        Some(ref spent) => CompressCallStats {
            label,
            model: model_id.clone(),
            input_tokens: spent.input_tokens,
            cached_tokens: spent.cached_tokens,
            output_tokens: spent.output_tokens,
            cost_usd: spent.cost_usd,
            has_usage: true,
            has_unknown_cost: spent.has_unknown_cost,
        },
        None => CompressCallStats {
            label,
            model: model_id.clone(),
            input_tokens: 0,
            cached_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            has_usage: false,
            has_unknown_cost: false,
        },
    };
    if let Some(cb) = on_call {
        cb(&stats);
    } else if stats.has_usage {
        let detail = stats.detail();
        crate::infra::chat::activity_log::log_event(
            config,
            crate::infra::chat::activity_log::ChatEvent {
                event: "llm_round",
                detail: &detail,
                model: &stats.model,
                input_tokens: stats.input_tokens,
                cached_tokens: stats.cached_tokens,
                output_tokens: stats.output_tokens,
                cost_usd: stats.cost_usd,
                ..Default::default()
            },
        );
    }
    Ok((strip_think_tag(&output.text).to_string(), stats))
}

/// Snapshot identifying the exact session state that triggered an async compression.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionSnapshot {
    name: Option<String>,
    compress_gen: u64,
    compressed_up_to: usize,
    compressing_id: u64,
}

impl SessionSnapshot {
    fn of(session: &Session) -> Self {
        Self {
            name: session.name().map(str::to_string),
            compress_gen: session.compress_gen,
            compressed_up_to: session.compressed_up_to,
            compressing_id: session.compressing_id,
        }
    }

    fn matches(&self, session: &Session) -> bool {
        session.name() == self.name.as_deref()
            && session.compress_gen == self.compress_gen
            && session.compressed_up_to == self.compressed_up_to
            && session.compressing_id == self.compressing_id
    }
}

fn should_auto_compress(
    session: &Session,
    threshold: usize,
    keep_last: usize,
    mask_keep: usize,
) -> bool {
    if session.compressing() || threshold < 1 {
        return false;
    }
    let effective = session.effective_compress_threshold(threshold);
    let mut masked = session.messages().to_vec();
    mask_old_tool_outputs(&mut masked, mask_keep);
    let tokens = Model::total_tokens(&masked);
    if !session.can_compress(keep_last) {
        if tokens > threshold {
            log::debug!(
                "skipping auto-compress: keep_last ({keep_last}) leaves nothing to evict ({} messages, {tokens} masked tokens)",
                session.messages().len()
            );
        }
        return false;
    }
    if tokens <= effective {
        if tokens > threshold {
            log::debug!(
                "skipping auto-compress due to cooldown ({tokens} <= effective threshold {effective}, configured {threshold})"
            );
        }
        return false;
    }
    let Some(cut) = session.compression_cut(keep_last, false) else {
        return false;
    };
    let evicted_masked = cut.slice_evicted(&masked);
    let evictable = Model::total_tokens(&evicted_masked);
    let min_evictable = min_evictable_tokens(threshold);
    if evictable < min_evictable {
        log::debug!(
            "skipping auto-compress: evictable slice ({evictable} tokens) below minimum ({min_evictable})"
        );
        return false;
    }
    true
}

struct CompressingGuard {
    config: AppContext,
    id: u64,
}

impl Drop for CompressingGuard {
    fn drop(&mut self) {
        if let Some(session) = self.config.conversation.write().session.as_mut() {
            session.end_compressing(self.id);
        }
    }
}

pub fn maybe_compress_session(config: AppContext) {
    let mut started = None;
    {
        let mut config_guard = config.conversation.write();
        let (compress_threshold, default_keep_last) = {
            let sessions = config_guard.settings.sessions.read();
            (sessions.compress_threshold, sessions.compress_keep_last)
        };
        let mask_keep = config_guard
            .settings
            .tools
            .read()
            .tool_output_mask_keep_last;
        if let Some(session) = config_guard.session.as_mut() {
            let threshold = session.compress_threshold().unwrap_or(compress_threshold);
            let keep_last = session.compress_keep_last().unwrap_or(default_keep_last);
            if should_auto_compress(session, threshold, keep_last, mask_keep) {
                let id = session.begin_compressing();
                started = Some((SessionSnapshot::of(session), id));
            }
        }
    };
    let Some((snapshot, compress_id)) = started else {
        return;
    };
    let guard = CompressingGuard {
        config: config.clone(),
        id: compress_id,
    };
    let text = format!("{WORKING} Compressing the session.");
    crate::domain::ui_port::show!();
    crate::domain::ui_port::note(crate::domain::ui_port::Kind::Dim, &text);
    tokio::spawn(async move {
        let _guard = guard;
        if let Err(err) = compress_session_inner(&config, Some(&snapshot)).await {
            warn!("Failed to compress the session: {err}");
        }
    });
}

#[cfg(test)]
pub async fn compress_session(config: &AppContext) -> Result<()> {
    compress_session_inner(config, None).await?;
    Ok(())
}

/// Manual `:compress` entry point returning detailed token and call stats.
pub async fn compress_session_with_stats(config: &AppContext) -> Result<CompressReport> {
    compress_session_inner(config, None).await
}

struct CompressInput {
    messages: Vec<crate::domain::client::Message>,
    compressed_messages: Vec<crate::domain::client::Message>,
    threshold: usize,
    keep_last: usize,
    compress_merge: bool,
    cooldown_threshold: usize,
    mask_keep: usize,
    fallback_model: Model,
    effective_model: String,
    raw_before: usize,
    before: usize,
    masked: Vec<crate::domain::client::Message>,
    cut: Option<crate::domain::session::compress::CompressionCut>,
    summarize_slice: Vec<crate::domain::client::Message>,
}

fn prepare_compress_input(config: &AppContext) -> Result<CompressInput> {
    let (default_keep_last, default_merge, default_threshold, compress_model_cfg) = {
        let sessions = config.settings.sessions.read();
        (
            sessions.compress_keep_last,
            sessions.compress_merge,
            sessions.compress_threshold,
            sessions.compress_model.clone(),
        )
    };
    let mask_keep = config.settings.tools.read().tool_output_mask_keep_last;
    let (
        messages,
        compressed_messages,
        session_threshold,
        session_keep_last,
        session_merge,
        cooldown_threshold,
        cut,
        fallback_model,
    ) = {
        let conversation = config.conversation.read();
        let session = match conversation.session.as_ref() {
            Some(session) if !session.has_user_messages() => {
                bail!("No need to compress since there are no messages in the session")
            }
            Some(session) => session,
            None => bail!("No session"),
        };
        let threshold = session.compress_threshold().unwrap_or(default_threshold);
        let keep_last = session.compress_keep_last().unwrap_or(default_keep_last);
        (
            session.messages().to_vec(),
            session.compressed_messages().to_vec(),
            session.compress_threshold(),
            session.compress_keep_last(),
            session.compress_merge(),
            session.effective_compress_threshold(threshold),
            session.compression_cut(keep_last, false),
            conversation.extract_role().model().clone(),
        )
    };
    let threshold = session_threshold.unwrap_or(default_threshold);
    let keep_last = session_keep_last.unwrap_or(default_keep_last);
    let compress_merge = session_merge.unwrap_or(default_merge);
    let effective_model = compress_model_cfg.unwrap_or_else(|| fallback_model.id());
    let raw_before = Model::total_tokens(&messages);
    let mut masked = messages.clone();
    mask_old_tool_outputs(&mut masked, mask_keep);
    let before = Model::total_tokens(&masked);
    // Summarize the UNMASKED evicted slice so facts inside masked tool outputs are preserved.
    let summarize_slice = cut.map_or_else(|| messages.clone(), |c| c.slice_evicted(&messages));
    Ok(CompressInput {
        messages,
        compressed_messages,
        threshold,
        keep_last,
        compress_merge,
        cooldown_threshold,
        mask_keep,
        fallback_model,
        effective_model,
        raw_before,
        before,
        masked,
        cut,
        summarize_slice,
    })
}

fn commit_chat_compression(
    config: &AppContext,
    auto_snapshot: Option<&SessionSnapshot>,
    input: &CompressInput,
    merged_block: String,
    preview_after_tokens: usize,
) -> (bool, Option<&'static str>, usize) {
    if let Some(snapshot) = auto_snapshot {
        let (live_threshold, live_keep_last) = {
            let sessions = config.settings.sessions.read();
            (sessions.compress_threshold, sessions.compress_keep_last)
        };
        let mut conv = config.conversation.write();
        let Some(session) = conv.session.as_mut() else {
            return (false, Some("session_changed"), preview_after_tokens);
        };
        if !snapshot.matches(session) {
            return (false, Some("session_changed"), preview_after_tokens);
        }
        let eff_threshold = session.compress_threshold().unwrap_or(live_threshold);
        let eff_keep_last = session.compress_keep_last().unwrap_or(live_keep_last);
        if eff_threshold < 1 || !session.can_compress(eff_keep_last) {
            return (false, Some("config_changed"), preview_after_tokens);
        }
        if preview_after_tokens >= input.before {
            session.record_compress_outcome(
                eff_threshold,
                input.before,
                preview_after_tokens,
                false,
            );
            return (false, Some("did_not_shrink"), preview_after_tokens);
        }
        session.compress(merged_block, eff_keep_last);
        let tokens_after = masked_tokens(session.messages(), input.mask_keep);
        session.record_compress_outcome(eff_threshold, input.before, tokens_after, true);
        conv.discontinuous_last_message();
        (true, None, tokens_after)
    } else {
        let mut conv = config.conversation.write();
        let after = if let Some(session) = conv.session.as_mut() {
            session.compress(merged_block, input.keep_last);
            let tokens_after = masked_tokens(session.messages(), input.mask_keep);
            session.record_compress_outcome(input.threshold, input.before, tokens_after, true);
            tokens_after
        } else {
            preview_after_tokens
        };
        conv.discontinuous_last_message();
        (true, None, after)
    }
}

fn masked_tokens(messages: &[crate::domain::client::Message], mask_keep: usize) -> usize {
    let mut masked = messages.to_vec();
    mask_old_tool_outputs(&mut masked, mask_keep);
    Model::total_tokens(&masked)
}

async fn compress_session_inner(
    config: &AppContext,
    auto_snapshot: Option<&SessionSnapshot>,
) -> Result<CompressReport> {
    let input = prepare_compress_input(config)?;
    let (merged_block, calls) = summarize_for_compression_with_stats(
        config,
        &input.summarize_slice,
        &input.compressed_messages,
        &input.messages,
        None,
        &input.fallback_model,
        input.compress_merge,
        None,
    )
    .await?;

    let preview_cut = input.cut.unwrap_or_else(|| {
        let mut tmp = Session::default();
        tmp.messages_mut().extend(input.messages.iter().cloned());
        tmp.turn_compression_cut(input.keep_last)
    });
    let merged_system = {
        let conv = config.conversation.read();
        conv.session
            .as_ref()
            .map(|s| s.merged_system_prompt(merged_block.clone()))
            .unwrap_or_else(|| merged_block.clone())
    };
    let preview_after = preview_cut.preview_messages(&input.masked, merged_system);
    let preview_after_tokens = Model::total_tokens(&preview_after);
    let evicted_count = preview_cut.evicted_count();
    let kept_count = input.messages.len().saturating_sub(evicted_count) + 1;

    let (applied, skip_reason, after) = commit_chat_compression(
        config,
        auto_snapshot,
        &input,
        merged_block,
        preview_after_tokens,
    );

    let report = CompressReport {
        applied,
        skip_reason,
        model: input.effective_model,
        raw_before: input.raw_before,
        before: input.before,
        after,
        evicted_count,
        kept_count,
        threshold: input.threshold,
        effective_threshold: input.cooldown_threshold,
        in_tool_loop: false,
        merge: input.compress_merge,
        calls,
    };
    crate::infra::chat::activity_log::log_event(
        config,
        crate::infra::chat::activity_log::ChatEvent {
            event: if applied {
                "compress"
            } else {
                "compress_skipped"
            },
            detail: &report.format_detail(),
            model: &report.model,
            ..Default::default()
        },
    );
    Ok(report)
}

#[cfg(test)]
pub(crate) async fn summarize_for_compression(
    config: &AppContext,
    messages: &[crate::domain::client::Message],
    compressed_messages: &[crate::domain::client::Message],
    fallback_model: &Model,
    compress_merge: bool,
) -> Result<String> {
    let (block, _) = summarize_for_compression_with_stats(
        config,
        messages,
        compressed_messages,
        messages,
        None,
        fallback_model,
        compress_merge,
        None,
    )
    .await?;
    Ok(block)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal compression helper avoiding an extra config struct"
)]
pub(crate) async fn summarize_for_compression_with_stats(
    config: &AppContext,
    messages: &[crate::domain::client::Message],
    compressed_messages: &[crate::domain::client::Message],
    prior_search_messages: &[crate::domain::client::Message],
    retained_user: Option<&crate::domain::client::Message>,
    fallback_model: &Model,
    compress_merge: bool,
    on_call: Option<&(dyn Fn(&CompressCallStats) + Send + Sync)>,
) -> Result<(String, Vec<CompressCallStats>)> {
    let summarize_role = config.settings.sessions.read().summarize_agent.clone();
    let (agent_store, system_env) = {
        let conv = config.conversation.read();
        (conv.agent_store.clone(), conv.system_env.clone())
    };
    let prompt = prompt_of(
        agent_store.as_ref(),
        system_env.as_ref(),
        summarize_role.as_deref(),
        SUMMARIZE_PROMPT,
    )?;
    // When mid-tool-loop eviction drops rounds without evicting `last_user`, prepend
    // `last_user` for summarization context and accurate `turn 1` numbering.
    let transcript_messages;
    let transcript_slice = if let Some(user_msg) = retained_user {
        let mut combined = Vec::with_capacity(messages.len() + 1);
        let mut inserted = false;
        for m in messages {
            if !inserted && m.role != MessageRole::System {
                combined.push(user_msg.clone());
                inserted = true;
            }
            combined.push(m.clone());
        }
        if !inserted {
            combined.push(user_msg.clone());
        }
        transcript_messages = combined;
        &transcript_messages[..]
    } else {
        messages
    };
    let transcript = format_compress_transcript(transcript_slice);
    let previous_block = compressed_messages
        .iter()
        .chain(prior_search_messages)
        .rev()
        .find_map(|m| {
            if m.role == MessageRole::System {
                let text = m.content.to_text();
                extract_session_state_block(&text).map(|block| block.to_string())
            } else {
                None
            }
        });
    // Preserve prior context when no `<session_state>` block exists yet (legacy raw
    // `compressed_messages`), or when `compress_merge` is disabled and a prior block exists.
    let transcript = if let Some(ref block) = previous_block {
        if !compress_merge {
            format!("Prior state:\n{block}\n\n{transcript}")
        } else {
            transcript
        }
    } else if !compressed_messages.is_empty() {
        let older = format_compress_transcript(compressed_messages);
        if older.is_empty() {
            transcript
        } else {
            format!("{older}\n{transcript}")
        }
    } else {
        transcript
    };
    // On its own: with the session, the model would get the history twice, and its tools.
    let alone = |text: &str| {
        let mut role = Role::parse("compress", "");
        role.set_model(fallback_model.clone());
        Input::from_str(config, text, Some(role))
    };
    let input = alone(&format!("{prompt}\n{transcript}"));
    let compress_model = config.settings.sessions.read().compress_model.clone();
    let mut calls = Vec::new();
    let (summary, sum_stats) =
        call_compress_model(config, &compress_model, &input, "summarize", on_call).await?;
    calls.push(sum_stats);
    if summary.trim().is_empty() {
        bail!("The model gave an empty summary: the session is as it was");
    }
    let new_block = wrap_session_state(&summary);
    match previous_block.filter(|_| compress_merge) {
        Some(block_a) => {
            let merge_role = config.settings.sessions.read().merge_agent.clone();
            let merge_prompt = prompt_of(
                agent_store.as_ref(),
                system_env.as_ref(),
                merge_role.as_deref(),
                MERGE_PROMPT,
            )?;
            let merge_input = alone(&format!(
                "{merge_prompt}\n<block_a>\n{block_a}\n</block_a>\n<block_b>\n{new_block}\n</block_b>"
            ));
            let (merged, merge_stats) =
                call_compress_model(config, &compress_model, &merge_input, "merge", on_call)
                    .await?;
            calls.push(merge_stats);
            if merged.trim().is_empty() {
                bail!("The model gave an empty summary: the session is as it was");
            }
            Ok((wrap_session_state(&merged), calls))
        }
        None => Ok((new_block, calls)),
    }
}

struct CodeCompressPlan {
    cut: crate::domain::session::compress::CompressionCut,
    raw_before: usize,
    masked: Vec<crate::domain::client::Message>,
    before: usize,
    effective_threshold: usize,
    mask_keep: usize,
}

fn plan_code_compress(
    config: &AppContext,
    role: &str,
    session: &Session,
    threshold: usize,
    keep_last: usize,
    in_tool_loop: bool,
) -> Option<CodeCompressPlan> {
    if threshold < 1 {
        return None;
    }
    let cut = session.compression_cut(keep_last, in_tool_loop)?;
    let raw_before = Model::total_tokens(session.messages());
    let mut masked = session.messages().to_vec();
    let mask_keep = config.settings.tools.read().tool_output_mask_keep_last;
    mask_old_tool_outputs(&mut masked, mask_keep);
    let before = Model::total_tokens(&masked);
    let effective_threshold = session.effective_compress_threshold(threshold);
    if before <= effective_threshold {
        if before > threshold {
            log::debug!(
                "skipping _{role}_ compress due to cooldown ({before} <= effective threshold {effective_threshold}, configured {threshold})"
            );
        }
        return None;
    }
    let evictable = Model::total_tokens(&cut.slice_evicted(&masked));
    let min_evictable = min_evictable_tokens(threshold);
    if evictable < min_evictable {
        log::debug!(
            "skipping _{role}_ compress: evictable slice ({evictable} tokens) below minimum ({min_evictable})"
        );
        return None;
    }
    Some(CodeCompressPlan {
        cut,
        raw_before,
        masked,
        before,
        effective_threshold,
        mask_keep,
    })
}

/// Compresses a CODE-mode session (pilot or sub-agent) when it exceeds the role's
/// `compress_threshold` (falling back to `history.compress_threshold`).
/// Calls `on_call` immediately after each completed LLM call so usage is never lost
/// if a subsequent merge call fails.
pub(crate) async fn compress_code_session(
    config: &AppContext,
    role: &str,
    session: &mut Session,
    model: &Model,
    in_tool_loop: bool,
    on_call: Option<&(dyn Fn(&CompressCallStats) + Send + Sync)>,
) -> Result<Option<CompressReport>> {
    let settings = config.settings.compression_for_code_agent(role);
    let Some(plan) = plan_code_compress(
        config,
        role,
        session,
        settings.threshold,
        settings.keep_last,
        in_tool_loop,
    ) else {
        return Ok(None);
    };
    // Summarize the UNMASKED evicted slice so facts inside masked tool outputs are preserved.
    let evicted_raw = plan.cut.slice_evicted(session.messages());
    let retained_user = (plan.cut.mid_end > 0)
        .then(|| session.messages().get(plan.cut.prefix_end))
        .flatten();
    let effective_model = config
        .settings
        .sessions
        .read()
        .compress_model
        .clone()
        .unwrap_or_else(|| model.id());
    let (block, calls) = summarize_for_compression_with_stats(
        config,
        &evicted_raw,
        session.compressed_messages(),
        session.messages(),
        retained_user,
        model,
        settings.merge,
        on_call,
    )
    .await?;
    let merged_system = session.merged_system_prompt(block.clone());
    let preview_after = plan.cut.preview_messages(&plan.masked, merged_system);
    let preview_after_tokens = Model::total_tokens(&preview_after);
    let evicted_count = plan.cut.evicted_count();
    let kept_count = session.messages().len().saturating_sub(evicted_count) + 1;

    let (applied, skip_reason, after) = if preview_after_tokens >= plan.before {
        session.record_compress_outcome(
            settings.threshold,
            plan.before,
            preview_after_tokens,
            false,
        );
        (false, Some("did_not_shrink"), preview_after_tokens)
    } else {
        let compressed = if in_tool_loop {
            session.compress_tool_loop(block, settings.keep_last)
        } else {
            session.compress(block, settings.keep_last);
            true
        };
        if !compressed {
            return Ok(None);
        }
        let tokens_after = masked_tokens(session.messages(), plan.mask_keep);
        session.record_compress_outcome(settings.threshold, plan.before, tokens_after, true);
        (true, None, tokens_after)
    };
    Ok(Some(CompressReport {
        applied,
        skip_reason,
        model: effective_model,
        raw_before: plan.raw_before,
        before: plan.before,
        after,
        evicted_count,
        kept_count,
        threshold: settings.threshold,
        effective_threshold: plan.effective_threshold,
        in_tool_loop,
        merge: settings.merge,
        calls,
    }))
}

#[cfg(test)]
mod tests {
    use super::{CompressingGuard, SessionSnapshot, summarize_for_compression};
    use crate::domain::client::{Message, MessageContent, MessageRole, Model};
    use crate::domain::conversation::agents::AgentStore;
    use crate::infra::chat::{AppContext, Conversation};

    use anyhow::Result;

    use std::path::PathBuf;
    use std::sync::Arc;

    #[derive(Debug)]
    struct ReentrantAgentStore {
        conversation: crate::domain::config::settings::Shared<Conversation>,
    }

    impl AgentStore for ReentrantAgentStore {
        fn list_agents(&self) -> Vec<String> {
            vec!["summarizer".into()]
        }

        fn list_user_agents(&self) -> Vec<String> {
            Vec::new()
        }

        fn agent_text(&self, name: &str) -> Option<String> {
            // Proves no read guard is held on `conversation` during AgentStore I/O.
            let guard = self
                .conversation
                .try_write()
                .expect("conversation lock must not be held during AgentStore call");
            drop(guard);
            (name == "summarizer").then(|| "Summarize briefly.".to_string())
        }

        fn agent_file(&self, name: &str) -> PathBuf {
            PathBuf::from(format!("{name}.md"))
        }

        fn seed_user_agent_if_built_in(&self, name: &str) -> Result<PathBuf> {
            Ok(self.agent_file(name))
        }
    }

    #[tokio::test]
    async fn summarize_calls_agent_store_without_holding_conversation_lock() {
        let context = AppContext::default();
        let store = Arc::new(ReentrantAgentStore {
            conversation: context.conversation.clone(),
        });
        context.conversation.write().agent_store = store;
        context.settings.sessions.write().summarize_agent = Some("summarizer".into());

        let messages = [Message::new(
            MessageRole::User,
            MessageContent::Text("hi".into()),
        )];
        let err = summarize_for_compression(&context, &messages, &[], &Model::default(), false)
            .await
            .unwrap_err();
        // Fails later when trying to call the unconfigured LLM runtime, not on the lock or agent lookup.
        assert!(
            format!("{err:#}").contains("No client runtime configured"),
            "{err:#}"
        );
    }

    #[test]
    fn compressing_guard_clears_after_commit_and_respects_newer_token() {
        let context = AppContext::default();
        let (snapshot, first_id) = {
            let mut conv = context.conversation.write();
            let mut session = conv.new_session(None);
            session.messages_mut().push(Message::new(
                MessageRole::User,
                MessageContent::Text("turn 1 with enough text to shrink after summary".into()),
            ));
            session.messages_mut().push(Message::new(
                MessageRole::Assistant,
                MessageContent::Text("reply 1 with enough text to shrink after summary".into()),
            ));
            session.messages_mut().push(Message::new(
                MessageRole::User,
                MessageContent::Text("turn 2".into()),
            ));
            let id = session.begin_compressing();
            let snap = SessionSnapshot::of(&session);
            conv.session = Some(session);
            (snap, id)
        };

        let first_guard = CompressingGuard {
            config: context.clone(),
            id: first_id,
        };

        // Simulate a successful commit that advances compressed_up_to (making snapshot stale).
        {
            let mut conv = context.conversation.write();
            let session = conv.session.as_mut().unwrap();
            session.compress("<session_state>\n- DONE: t1\n</session_state>".into(), 1);
            assert!(!snapshot.matches(session));
            assert!(session.compressing());
        }

        drop(first_guard);
        assert!(!context.conversation.read().is_compressing_session());

        // Clearing messages keeps compressing active until the in-flight guard drops,
        // and rejects commits via compress_gen. Replacing the session with another one
        // having identical metadata is rejected via compressing_id, and a stale guard
        // never clears the replacement session's compressing flag.
        let (stale_id, replacement_id, replacement_snapshot) = {
            let mut conv = context.conversation.write();
            let session = conv.session.as_mut().unwrap();
            let stale_id = session.begin_compressing();
            let stale_snapshot = SessionSnapshot::of(session);
            session.clear_messages();
            assert!(session.compressing());
            assert!(!stale_snapshot.matches(session));

            let mut replacement = conv.new_session(None);
            replacement.compress_gen = stale_snapshot.compress_gen;
            replacement.compressed_up_to = stale_snapshot.compressed_up_to;
            let replacement_id = replacement.begin_compressing();
            assert_ne!(stale_id, replacement_id);
            assert!(!stale_snapshot.matches(&replacement));
            let replacement_snapshot = SessionSnapshot::of(&replacement);
            conv.session = Some(replacement);
            (stale_id, replacement_id, replacement_snapshot)
        };

        let stale_guard = CompressingGuard {
            config: context.clone(),
            id: stale_id,
        };
        drop(stale_guard);
        assert!(context.conversation.read().is_compressing_session());
        assert!(
            replacement_snapshot.matches(context.conversation.read().session.as_ref().unwrap())
        );

        let replacement_guard = CompressingGuard {
            config: context.clone(),
            id: replacement_id,
        };
        drop(replacement_guard);
        assert!(!context.conversation.read().is_compressing_session());
    }
}
