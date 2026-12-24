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

/// Calls the compression model on `input`: with the dedicated `compress_model`
/// when set, otherwise the default chat model.
async fn call_compress_model(
    config: &AppContext,
    compress_model: &Option<String>,
    input: &Input,
) -> Result<String> {
    let client = match compress_model.as_deref() {
        Some(model_id) => {
            let model = config
                .retrieve_model(model_id)
                .with_context(|| format!("Unable to resolve compress model '{model_id}'"))?;
            config.init_client(model)?
        }
        None => input.create_client()?,
    };
    let output = chat_completions(&*client, input).await?;
    let spent =
        config
            .conversation
            .write()
            .record_request(Request::Compression, client.model(), &output);
    if let Some(spent) = spent {
        let cache_pct = if spent.input_tokens == 0 {
            0.0
        } else {
            spent.cached_tokens as f64 / spent.input_tokens as f64 * 100.0
        };
        let mut detail = format!("compress, cache {cache_pct:.0}%");
        if spent.has_unknown_cost {
            detail.push_str(crate::base::activity::WITHOUT_PRICE);
        }
        crate::infra::chat::activity_log::log_event(
            config,
            crate::infra::chat::activity_log::ChatEvent {
                event: "llm_round",
                detail: &detail,
                model: &client.model().id(),
                input_tokens: spent.input_tokens,
                cached_tokens: spent.cached_tokens,
                output_tokens: spent.output_tokens,
                cost_usd: spent.cost_usd,
                ..Default::default()
            },
        );
    }
    Ok(strip_think_tag(&output.text).to_string())
}

pub fn maybe_compress_session(config: AppContext) {
    let mut need_compress = false;
    {
        let mut config = config.conversation.write();
        let compress_threshold = config.settings.sessions.read().compress_threshold;
        if let Some(session) = config.session.as_mut()
            && session.need_compress(compress_threshold)
        {
            session.set_compressing(true);
            need_compress = true;
        }
    };
    if !need_compress {
        return;
    }
    let text = format!("{WORKING} Compressing the session.");
    crate::domain::ui_port::show!();
    crate::domain::ui_port::note(crate::domain::ui_port::Kind::Dim, &text);
    tokio::spawn(async move {
        if let Err(err) = compress_session(&config).await {
            warn!("Failed to compress the session: {err}");
        }
        if let Some(session) = config.conversation.write().session.as_mut() {
            session.set_compressing(false);
        }
    });
}

pub async fn compress_session(config: &AppContext) -> Result<()> {
    let (messages, compressed_messages, session_keep_last, session_merge) = {
        let conversation = config.conversation.read();
        let session = match conversation.session.as_ref() {
            Some(session) => {
                if !session.has_user_messages() {
                    bail!("No need to compress since there are no messages in the session")
                }
                session
            }
            None => bail!("No session"),
        };
        (
            session.messages().to_vec(),
            session.compressed_messages().to_vec(),
            session.compress_keep_last(),
            session.compress_merge(),
        )
    };

    let (default_keep_last, default_merge, threshold) = {
        let sessions = config.settings.sessions.read();
        (
            sessions.compress_keep_last,
            sessions.compress_merge,
            sessions.compress_threshold,
        )
    };
    let keep_last = session_keep_last.unwrap_or(default_keep_last);
    let compress_merge = session_merge.unwrap_or(default_merge);
    let fallback_model = config.conversation.read().extract_role().model().clone();
    let before = Model::total_tokens(&messages);

    let merged_block = summarize_for_compression(
        config,
        &messages,
        &compressed_messages,
        &fallback_model,
        compress_merge,
    )
    .await?;

    let after = if let Some(session) = config.conversation.write().session.as_mut() {
        session.compress(merged_block, keep_last);
        Some(Model::total_tokens(session.messages()))
    } else {
        None
    };
    if let Some(after) = after {
        let delta = after as isize - before as isize;
        crate::infra::chat::activity_log::log_event(
            config,
            crate::infra::chat::activity_log::ChatEvent {
                event: "compress",
                detail: &format!(
                    "compressed session from {before} to {after} tokens ({delta:+} tokens, threshold {threshold})"
                ),
                model: &fallback_model.id(),
                ..Default::default()
            },
        );
    }
    config.conversation.write().discontinuous_last_message();
    Ok(())
}

pub(crate) async fn summarize_for_compression(
    config: &AppContext,
    messages: &[crate::domain::client::Message],
    compressed_messages: &[crate::domain::client::Message],
    fallback_model: &Model,
    compress_merge: bool,
) -> Result<String> {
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
    let transcript = format_compress_transcript(messages);
    let previous_block = compressed_messages
        .iter()
        .chain(messages)
        .rev()
        .find_map(|m| {
            if m.role == MessageRole::System {
                let text = m.content.to_text();
                extract_session_state_block(&text).map(|block| block.to_string())
            } else {
                None
            }
        });
    // When `compress_merge` is disabled, still carry prior state (or compressed turns) into
    // the single summarization prompt so repeated compressions do not drop earlier context.
    let transcript = if !compress_merge {
        if let Some(ref block) = previous_block {
            format!("Prior state:\n{block}\n\n{transcript}")
        } else if !compressed_messages.is_empty() {
            let older = format_compress_transcript(compressed_messages);
            if older.is_empty() {
                transcript
            } else {
                format!("{older}\n{transcript}")
            }
        } else {
            transcript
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
    let summary = call_compress_model(config, &compress_model, &input).await?;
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
            let merged = call_compress_model(config, &compress_model, &merge_input).await?;
            if merged.trim().is_empty() {
                bail!("The model gave an empty summary: the session is as it was");
            }
            Ok(wrap_session_state(&merged))
        }
        None => Ok(new_block),
    }
}

/// Compresses a CODE-mode session (pilot or sub-agent) when it exceeds the role's
/// `compress_threshold` (falling back to `history.compress_threshold`).
/// Returns `Some((tokens_before, tokens_after))` when compression ran.
pub(crate) async fn compress_code_session(
    config: &AppContext,
    role: &str,
    session: &mut Session,
    model: &Model,
    in_tool_loop: bool,
) -> Result<Option<(usize, usize)>> {
    let settings = config.settings.compression_for_code_agent(role);
    if settings.threshold < 1 {
        return Ok(None);
    }
    if in_tool_loop {
        if !session.can_compress_tool_loop(settings.keep_last) {
            return Ok(None);
        }
    } else if !session.has_user_messages() {
        return Ok(None);
    }
    let mut masked = session.messages().to_vec();
    let mask_keep = config.settings.tools.read().tool_output_mask_keep_last;
    mask_old_tool_outputs(&mut masked, mask_keep);
    let tokens = Model::total_tokens(&masked);
    if tokens <= settings.threshold {
        return Ok(None);
    }
    let block = summarize_for_compression(
        config,
        session.messages(),
        session.compressed_messages(),
        model,
        settings.merge,
    )
    .await?;
    let compressed = if in_tool_loop {
        session.compress_tool_loop(block, settings.keep_last)
    } else {
        session.compress(block, settings.keep_last);
        true
    };
    if !compressed {
        return Ok(None);
    }
    let mut masked_after = session.messages().to_vec();
    mask_old_tool_outputs(&mut masked_after, mask_keep);
    let tokens_after = Model::total_tokens(&masked_after);
    Ok(Some((tokens, tokens_after)))
}

#[cfg(test)]
mod tests {
    use super::summarize_for_compression;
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
}
