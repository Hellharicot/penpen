use crate::chat::session::{
    SOME_WITHOUT_PRICE, QuitAction, QuitKind, Session, SessionQuitPlan, check_session_name,
    dated_name,
};
use crate::chat::{
    AppContext, Conversation, Input, Request, Role, RoleLike, TokenUsage, chat_completions,
};
use crate::client::{MessageContent, MessageRole, Model, init_client};
use crate::config::paths;

use crate::utils::icons::WORKING;
use crate::utils::{get_env_name, list_file_names, strip_think_tag};

use anyhow::{Context, Error, Result, bail};
use log::warn;

use std::env;
use std::path::{Path, PathBuf};
const MAX_TRANSCRIPT_TOOL_CHARS: usize = 600;

/// The session operation prepared for one conversation during a process quit.
///
/// Keeping the session-level plan here lets the runner finish collecting every
/// tab's answer before any conversation is changed or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConversationQuitPlan {
    pub(crate) session_plan: Option<SessionQuitPlan>,
}

#[cfg(test)]
thread_local! {
    static TEST_SESSIONS_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only, thread-local session directory override.  Unlike changing the
/// process environment, this cannot leak a temporary directory into another
/// parallel test.
#[cfg(test)]
pub(crate) fn with_test_sessions_dir<T>(dir: PathBuf, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<PathBuf>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_SESSIONS_DIR.with(|slot| slot.replace(self.0.take()));
        }
    }
    let previous = TEST_SESSIONS_DIR.with(|slot| slot.replace(Some(dir)));
    let _reset = Reset(previous);
    f()
}

impl ConversationQuitPlan {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.session_plan.as_ref().is_some_and(|plan| {
            matches!(plan.action, QuitAction::Cancel(_))
        })
    }
}

pub(in crate::chat) const SUMMARIZE_PROMPT: &str = r#"You compress a chat transcript into a resumable state block. The transcript follows, one turn per line, prefixed "turn N USER:" / "turn N ASSISTANT:".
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

pub(in crate::chat) const MERGE_PROMPT: &str = r#"You merge two state blocks into one. Block A (older) and block B (newer) follow inside <block_a>…</block_a> and <block_b>…</block_b>.
Rules per tag: INTENT keep A unless B explicitly shifts it; GOAL keep only B's; FACTS dedupe, on conflict for the same symbol/file/value keep B; CONSTRAINTS keep both unless B revokes one; DONE keep A+B unless B reverted an item; NEXT drop A items present in B's DONE or dropped by B, keep the rest, add B's.
Output ONLY bullet lines with the same tags and order as the compression format (- INTENT:, - GOAL:, - FACTS:, - CONSTRAINTS:, - DONE:, - NEXT:), omit empty tags. No prose.
"#;

pub(in crate::chat) const SESSION_STATE_OPEN_TAG: &str = "<session_state>";
pub(in crate::chat) const SESSION_STATE_CLOSE_TAG: &str = "</session_state>";

/// Extracts the first `<session_state>…</session_state>` block of a text
/// (tags included), or `None` when the text holds no complete block.
pub(in crate::chat) fn extract_session_state_block(text: &str) -> Option<&str> {
    let open = text.find(SESSION_STATE_OPEN_TAG)?;
    let rest = &text[open + SESSION_STATE_OPEN_TAG.len()..];
    let end = rest.find(SESSION_STATE_CLOSE_TAG)?;
    Some(&text[open..open + SESSION_STATE_OPEN_TAG.len() + end + SESSION_STATE_CLOSE_TAG.len()])
}

/// Formats session messages as a transcript for the compression prompt:
/// one line per message, `turn N USER:` / `turn N ASSISTANT:` (turns share N), and
/// `turn N TOOL:` for each call, shortened. System messages are skipped.
pub(in crate::chat) fn format_compress_transcript(messages: &[crate::client::Message]) -> String {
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
pub(in crate::chat) fn wrap_session_state(summary: &str) -> String {
    let trimmed = summary.trim();
    if trimmed.starts_with(SESSION_STATE_OPEN_TAG) && trimmed.ends_with(SESSION_STATE_CLOSE_TAG) {
        return trimmed.to_string();
    }
    format!("{SESSION_STATE_OPEN_TAG}\n{trimmed}\n{SESSION_STATE_CLOSE_TAG}")
}

fn prompt_of(role: Option<&str>, default: &str) -> Result<String> {
    match role {
        Some(agent) => Conversation::agent_prompt(agent),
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
            let model = Model::retrieve_model(&config.settings.providers.read(), model_id)
                .with_context(|| format!("Unable to resolve compress model '{model_id}'"))?;
            init_client(&config.settings.providers, model)?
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
            detail.push_str(crate::utils::activity::WITHOUT_PRICE);
        }
        crate::chat::activity::log_event(
            config,
            "llm_round",
            "",
            &detail,
            &client.model().id(),
            spent.input_tokens,
            spent.cached_tokens,
            spent.output_tokens,
            spent.cost_usd,
        );
    }
    Ok(strip_think_tag(&output.text).to_string())
}

fn list_sessions_in(dir: &Path) -> Vec<String> {
    let mut names = list_file_names(dir, ".yaml");
    for folder in list_file_names(dir, "") {
        // Unnamed sessions are only completed after `_/`.
        if folder != "_" && dir.join(&folder).is_dir() {
            let sessions = list_file_names(dir.join(&folder), ".yaml");
            names.extend(sessions.iter().map(|v| format!("{folder}/{v}")));
        }
    }
    names
}

impl Conversation {
    pub fn sessions_dir(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(dir) = TEST_SESSIONS_DIR.with(|slot| slot.borrow().clone()) {
            return dir;
        }
        match env::var(get_env_name("sessions_dir")) {
            Ok(value) => PathBuf::from(value),
            Err(_) => paths::local_path(paths::SESSIONS_DIR_NAME),
        }
    }

    pub fn session_file(&self, name: &str) -> PathBuf {
        match name.split_once("/") {
            Some((dir, name)) => self.sessions_dir().join(dir).join(format!("{name}.yaml")),
            None => self.sessions_dir().join(format!("{name}.yaml")),
        }
    }

    pub fn use_session(&mut self, session_name: Option<&str>) -> Result<()> {
        if let Some(name) = session_name {
            // First, or a wrong name would leave the current session.
            check_session_name(name).map_err(Error::msg)?;
        }
        if self.session.is_some() {
            self.exit_session()?;
        }
        let session = match session_name {
            None => Session::new(self, None),
            Some(name) => {
                let session_path = self.session_file(name);
                if !session_path.exists() {
                    Session::new(self, Some(name))
                } else {
                    Session::load(self, name, &session_path)?
                }
            }
        };
        self.session = Some(session);
        self.settings.apply_default_auto_mode(self.working_mode);
        self.forget_turn();
        Ok(())
    }

    /// A session that is never saved, and leaves the saved ones as they are.
    pub fn start_unsaved_session(&mut self) {
        let mut session = Session::new(self, None);
        session.set_save_session(Some(false));
        self.session = Some(session);
        self.settings.apply_default_auto_mode(self.working_mode);
        self.forget_turn();
    }

    /// `:stats`: the totals of the session, or of CODE mode, each with what the last turn
    /// added as `(+...)`, then the context.
    pub fn usage_stats(&self) -> Result<String> {
        use super::usage::{cache_hit_rate, cost_delta, format_cost, token_delta};
        let delta = self.last_turn_usage.as_ref();
        let with_delta = |value: u64, field: fn(&TokenUsage) -> u64| match delta {
            Some(turn) => format!("{value} ({})", token_delta(field(turn))),
            None => value.to_string(),
        };
        let (totals, cost, notes, context, count) = if let Some(session) = &self.session {
            let messages = session.session_rounds();
            let uncompressed = session.uncompressed_rounds();
            (
                session.usage_tokens(),
                session.total_cost(),
                session.cost_notes(),
                Some(session.context_size()),
                (
                    "messages",
                    format!("{messages} ({uncompressed} uncompressed)"),
                ),
            )
        } else if self.working_mode.is_dev() {
            let usage = self.dev.as_ref().map(|v| v.usage()).unwrap_or_default();
            let requests = self.dev.as_ref().map(|v| v.rounds()).unwrap_or(0);
            let mut notes = vec![];
            if usage.has_unknown_cost {
                notes.push(SOME_WITHOUT_PRICE);
            }
            (
                (usage.input_tokens, usage.cached_tokens, usage.output_tokens),
                Some(usage.cost_usd),
                notes,
                self.last_context,
                ("requests", requests.to_string()),
            )
        } else {
            bail!("No session: start one with `:session`, or switch to CODE mode with `:code`")
        };
        let (input, cached, output) = totals;
        let mut items = vec![
            ("input_tokens", with_delta(input, |v| v.input_tokens)),
            ("cached_tokens", with_delta(cached, |v| v.cached_tokens)),
            (
                "cache_hit_rate",
                format!("{:.0}%", cache_hit_rate(input, cached) * 100.0),
            ),
            ("output_tokens", with_delta(output, |v| v.output_tokens)),
        ];
        if cost.is_some() || input > 0 {
            let mut value = cost.map_or("unknown".to_string(), |v| format!("${}", format_cost(v)));
            if let Some(turn) = delta
                && cost.is_some()
                && (turn.cost_usd > 0.0 || !turn.has_unknown_cost)
            {
                value.push_str(&format!(" ({})", cost_delta(turn.cost_usd)));
            }
            if !notes.is_empty() {
                value.push_str(&format!(", {}", notes.join(", ")));
            }
            items.push(("cost_usd", value));
        }
        if let Some(context) = context {
            items.push(("context", context.to_string()));
        }
        items.push(count);
        let output = items
            .iter()
            .map(|(name, value)| format!("{name:<18}{value}\n"))
            .collect::<Vec<String>>()
            .join("");
        Ok(output)
    }

    /// Prepare this conversation's part of a process quit without changing it.
    ///
    /// CODE/DEV conversations are RAM-only and therefore produce a Keep plan.
    /// A missing session is also a no-op; in particular, it must not cause a
    /// prompt or an error while other tabs are being planned.
    pub(crate) fn plan_conversation_quit(
        &self,
        kind: QuitKind,
    ) -> Result<ConversationQuitPlan> {
        let Some(session) = self.session.as_ref() else {
            return Ok(ConversationQuitPlan { session_plan: None });
        };
        if self.working_mode.is_dev() {
            return Ok(ConversationQuitPlan {
                session_plan: Some(SessionQuitPlan {
                    action: QuitAction::Keep,
                    session_name: None,
                    session_path: None,
                    is_repl: false,
                }),
            });
        }
        let session_plan = session.plan_quit(
            &self.sessions_dir(),
            self.working_mode.is_repl(),
            kind,
        )?;
        Ok(ConversationQuitPlan {
            session_plan: Some(session_plan),
        })
    }

    /// Apply a plan only after the runner has collected a complete transaction.
    /// Save errors are returned before the session is taken, so a failed write
    /// never turns into a successful removal.
    pub(crate) fn commit_conversation_quit(
        &mut self,
        plan: ConversationQuitPlan,
    ) -> Result<()> {
        let Some(session_plan) = plan.session_plan else {
            return Ok(());
        };
        if matches!(session_plan.action, QuitAction::Cancel(_)) {
            return Ok(());
        }
        if let Some(session) = self.session.as_mut() {
            session.commit_quit(session_plan)?;
        }
        if self.session.take().is_some() {
            self.discontinuous_last_message();
            self.tool_registry.write().active_toolkits.clear();
            self.forget_turn();
        }
        Ok(())
    }

    pub fn exit_session(&mut self) -> Result<()> {
        if let Some(mut session) = self.session.take() {
            // DEV sessions are never written to `sessions/`.
            if self.working_mode.is_dev() {
                session.set_save_session(Some(false));
            }
            let sessions_dir = self.sessions_dir();
            session.exit(&sessions_dir, self.working_mode.is_repl())?;
            self.discontinuous_last_message();
            self.tool_registry.write().active_toolkits.clear();
            self.forget_turn();
        }
        Ok(())
    }

    pub fn save_session(&mut self, name: Option<&str>) -> Result<()> {
        if self.working_mode.is_dev() {
            bail!(
                "`:save` is forbidden in CODE mode (pilot sessions live only in RAM, nothing is written to `sessions/`)."
            );
        }
        let session_name = match &self.session {
            Some(session) => match name {
                Some(v) => v.to_string(),
                None => match session.name() {
                    Some(existing) => existing.to_string(),
                    None if self.working_mode.is_repl() => {
                        let Some(chosen) =
                            crate::utils::ui::ask_valid("Session name:", check_session_name)
                        else {
                            bail!("The session was not saved");
                        };
                        chosen
                    }
                    None => {
                        let dir = self.sessions_dir().join("_");
                        paths::ensure_parent_exists(&dir)?;
                        format!("_/{}", dated_name(&dir))
                    }
                },
            },
            None => bail!("No session"),
        };
        check_session_name(&session_name).map_err(Error::msg)?;
        let session_path = self.session_file(&session_name);
        if let Some(session) = self.session.as_mut() {
            session.save(&session_name, &session_path, self.working_mode.is_repl())?;
        }
        Ok(())
    }

    pub fn empty_session(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            session.clear_messages();
        } else {
            bail!("No session")
        }
        self.forget_turn();
        self.discontinuous_last_message();
        self.tool_registry.write().active_toolkits.clear();
        Ok(())
    }

    /// Those in folders are named `folder/session`.
    pub fn list_sessions(&self) -> Vec<String> {
        list_sessions_in(&self.sessions_dir())
    }

    pub fn list_saved_temp_sessions(&self) -> Vec<String> {
        list_file_names(self.sessions_dir().join("_"), ".yaml")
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
        crate::utils::ui::show!();
        crate::utils::ui::note(crate::utils::ui::Kind::Dim, &text);
        tokio::spawn(async move {
            if let Err(err) = Conversation::compress_session(&config).await {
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
        let before = fallback_model.total_tokens(&messages);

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
            Some(fallback_model.total_tokens(session.messages()))
        } else {
            None
        };
        if let Some(after) = after {
            let delta = after as isize - before as isize;
            crate::chat::activity::log_event(
                config,
                "compress",
                "",
                &format!(
                    "compressed session from {before} to {after} tokens ({delta:+} tokens, threshold {threshold})"
                ),
                &fallback_model.id(),
                0,
                0,
                0,
                0.0,
            );
        }
        config.conversation.write().discontinuous_last_message();
        Ok(())
    }

    pub fn is_compressing_session(&self) -> bool {
        self.session
            .as_ref()
            .map(|v| v.compressing())
            .unwrap_or_default()
    }
}

pub(crate) async fn summarize_for_compression(
    config: &AppContext,
    messages: &[crate::client::Message],
    compressed_messages: &[crate::client::Message],
    fallback_model: &Model,
    compress_merge: bool,
) -> Result<String> {
    let summarize_role = config.settings.sessions.read().summarize_agent.clone();
    let prompt = prompt_of(summarize_role.as_deref(), SUMMARIZE_PROMPT)?;
    let transcript = format_compress_transcript(messages);
    let previous_block = compressed_messages
        .iter()
        .chain(messages)
        .rev()
        .find_map(|m| {
            if m.role == crate::client::MessageRole::System {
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
        let mut role = Role::new("compress", "");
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
            let merge_prompt = prompt_of(merge_role.as_deref(), MERGE_PROMPT)?;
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
    crate::chat::session::mask_old_tool_outputs(&mut masked, mask_keep);
    let tokens = model.total_tokens(&masked);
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
    crate::chat::session::mask_old_tool_outputs(&mut masked_after, mask_keep);
    let tokens_after = model.total_tokens(&masked_after);
    Ok(Some((tokens, tokens_after)))
}

#[cfg(test)]
mod tests {
    use super::{
        Conversation, MERGE_PROMPT, SESSION_STATE_CLOSE_TAG, SESSION_STATE_OPEN_TAG,
        SUMMARIZE_PROMPT, extract_session_state_block, format_compress_transcript,
        list_sessions_in, wrap_session_state,
    };
    use crate::chat::TokenUsage;
    use crate::chat::role::RoleLike;
    use crate::chat::session::{QuitAction, QuitKind, Session};
    use crate::client::{Message, MessageContent, MessageRole, Model};
    use crate::config::WorkingMode;
    use crate::utils::ui::recorder;

    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_QUIT_DIR: AtomicU64 = AtomicU64::new(0);

    fn quit_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-conversation-quit-{label}-{}-{}",
            std::process::id(),
            NEXT_QUIT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn quit_conversation(name: Option<&str>, save_session: Option<bool>, dirty: bool) -> Conversation {
        let mut config = Conversation::default();
        let mut session = Session::new(&config, name);
        if dirty {
            // Change the policy once to mark a newly created session dirty,
            // then restore the policy under test.
            let current = session.save_session();
            session.set_save_session(Some(!current.unwrap_or(false)));
            session.set_save_session(save_session);
        }
        config.session = Some(session);
        config
    }

    fn add_quit_message(config: &mut Conversation, text: &str) {
        if let Some(session) = config.session.as_mut() {
            session.messages_mut().push(Message::new(
                MessageRole::User,
                MessageContent::Text(text.into()),
            ));
        }
    }

    #[test]
    fn quit_conversation_adapter_saves_then_removes_a_planned_session() {
        let dir = quit_test_dir("save");
        let mut config = quit_conversation(Some("alpha"), Some(false), true);
        add_quit_message(&mut config, "save me");
        let plan = super::with_test_sessions_dir(dir.clone(), || {
            let mut plan = None;
            recorder::record(&["yes"], || {
                plan = Some(config.plan_conversation_quit(QuitKind::Ask).unwrap());
            });
            plan.unwrap()
        });
        assert!(matches!(
            plan.session_plan.as_ref().map(|p| p.action),
            Some(QuitAction::Save(_))
        ));
        assert!(!dir.join("alpha.yaml").exists());
        config
            .commit_conversation_quit(plan)
            .unwrap();
        assert!(dir.join("alpha.yaml").exists());
        assert!(config.session.is_none());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn quit_conversation_adapter_cancel_preserves_session_and_code_gates_writes() {
        let dir = quit_test_dir("cancel-code");
        let mut config = quit_conversation(Some("alpha"), None, true);
        add_quit_message(&mut config, "do not lose this");
        let plan = super::with_test_sessions_dir(dir.clone(), || {
            let mut plan = None;
            recorder::record(&[], || {
                plan = Some(config.plan_conversation_quit(QuitKind::Ask).unwrap());
            });
            plan.unwrap()
        });
        assert!(plan.is_cancelled());
        config.commit_conversation_quit(plan).unwrap();
        assert!(config.session.is_some());
        assert!(!dir.exists());

        config.working_mode = WorkingMode::Dev;
        let code_plan = super::with_test_sessions_dir(dir.clone(), || {
            let mut plan = None;
            recorder::record(&[], || {
                plan = Some(config.plan_conversation_quit(QuitKind::Ask).unwrap());
            });
            plan.unwrap()
        });
        assert!(matches!(
            code_plan.session_plan.as_ref().map(|p| p.action),
            Some(QuitAction::Keep)
        ));
        config.commit_conversation_quit(code_plan).unwrap();
        assert!(config.session.is_none());
        assert!(!dir.exists());

        let no_session = Conversation::default();
        let no_session_plan = no_session
            .plan_conversation_quit(QuitKind::Ask)
            .unwrap();
        assert!(no_session_plan.session_plan.is_none());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn wq_conversation_adapter_saves_then_removes_and_cleans_up() {
        let dir = quit_test_dir("wq-save");
        let mut config = quit_conversation(Some("alpha"), Some(false), true);
        add_quit_message(&mut config, "save me without prompting");
        config
            .tool_registry
            .write()
            .active_toolkits
            .insert("wq".into());
        let plan = super::with_test_sessions_dir(dir.clone(), || {
            let mut plan = None;
            recorder::record(&[], || {
                plan = Some(
                    config
                        .plan_conversation_quit(QuitKind::SaveAndQuit)
                        .unwrap(),
                );
            });
            plan.unwrap()
        });
        assert!(matches!(
            plan.session_plan.as_ref().map(|p| p.action),
            Some(QuitAction::Save(_))
        ));
        assert!(config.session.as_ref().is_some_and(|session| session.dirty()));
        assert!(!dir.exists(), "planning must not write");

        let mut result = None;
        recorder::record(&[], || {
            result = Some(config.commit_conversation_quit(plan));
        });
        result.unwrap().unwrap();
        assert!(dir.join("alpha.yaml").is_file());
        assert!(config.session.is_none());
        assert!(
            config
                .tool_registry
                .read()
                .active_toolkits
                .is_empty()
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn wq_conversation_adapter_keeps_dev_sessions_unwritten() {
        let dir = quit_test_dir("wq-dev");
        let mut config = quit_conversation(Some("alpha"), None, true);
        add_quit_message(&mut config, "RAM only");
        config.working_mode = WorkingMode::Dev;
        let plan = super::with_test_sessions_dir(dir.clone(), || {
            let mut plan = None;
            recorder::record(&[], || {
                plan = Some(
                    config
                        .plan_conversation_quit(QuitKind::SaveAndQuit)
                        .unwrap(),
                );
            });
            plan.unwrap()
        });
        assert!(matches!(
            plan.session_plan.as_ref().map(|p| p.action),
            Some(QuitAction::Keep)
        ));

        recorder::record(&[], || {
            config.commit_conversation_quit(plan).unwrap();
        });
        assert!(config.session.is_none());
        assert!(!dir.exists());
    }

    #[test]
    fn wq_conversation_adapter_preserves_session_when_save_fails() {
        let dir = quit_test_dir("wq-write-failure");
        let mut config = quit_conversation(Some("alpha"), None, true);
        add_quit_message(&mut config, "do not discard this");
        config
            .tool_registry
            .write()
            .active_toolkits
            .insert("wq".into());
        let plan = super::with_test_sessions_dir(dir.clone(), || {
            let mut plan = None;
            recorder::record(&[], || {
                plan = Some(
                    config
                        .plan_conversation_quit(QuitKind::SaveAndQuit)
                        .unwrap(),
                );
            });
            plan.unwrap()
        });
        let path = plan
            .session_plan
            .as_ref()
            .and_then(|plan| plan.session_path.clone())
            .unwrap();
        fs::create_dir_all(&path).unwrap();

        let mut result = None;
        recorder::record(&[], || {
            result = Some(config.commit_conversation_quit(plan));
        });
        assert!(result.unwrap().is_err());
        let session = config.session.as_ref().unwrap();
        assert!(session.dirty());
        assert_eq!(session.messages().len(), 1);
        assert!(
            config
                .tool_registry
                .read()
                .active_toolkits
                .contains("wq")
        );
        fs::remove_dir_all(dir).ok();
    }

    fn session_with_usage() -> Conversation {
        let mut config = Conversation::default();
        let mut model = Model::new("openai", "gpt-5");
        model.data_mut().input_price = Some(1.25);
        model.data_mut().output_price = Some(10.0);
        config.chat_model = model.id();
        config.model = model.clone();
        {
            use crate::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.input_price = Some(1.25);
            data.output_price = Some(10.0);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        let mut session = Session::new(&config, None);
        session.set_model(model);
        session.add_usage(14_714_332, 80_408, 92_106, Some(19.0));
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text("hello".to_string()),
        ));
        config.session = Some(session);
        config
    }

    #[test]
    fn stats_show_the_last_turn_delta_next_to_each_value() {
        let mut config = session_with_usage();
        config.last_turn_usage = Some(TokenUsage {
            input_tokens: 12_000,
            cached_tokens: 8_000,
            output_tokens: 400,
            cost_usd: 0.048,
            ..Default::default()
        });
        let stats = config.usage_stats().unwrap();
        assert!(
            stats.contains("input_tokens      14714332 (+12000)"),
            "{stats}"
        );
        assert!(stats.contains("cached_tokens     80408 (+8000)"), "{stats}");
        assert!(stats.contains("output_tokens     92106 (+400)"), "{stats}");
        assert!(stats.contains("cache_hit_rate    1%"), "{stats}");
        assert!(
            stats.contains("messages          1 (1 uncompressed)"),
            "{stats}"
        );
        // The cost line ends with the delta; its exact total depends on the model price.
        let cost_line = stats.lines().find(|l| l.starts_with("cost_usd")).unwrap();
        assert!(cost_line.ends_with("(+0.048)"), "{cost_line}");
    }

    #[test]
    fn stats_omit_the_delta_before_the_first_turn() {
        let config = session_with_usage();
        let stats = config.usage_stats().unwrap();
        assert!(stats.contains("input_tokens      14714332\n"), "{stats}");
        assert!(!stats.contains("(+"), "{stats}");
    }

    #[test]
    fn stats_in_dev_mode_show_the_last_turn_delta() {
        use crate::chat::FakeDevMode;
        let mut config = Conversation::default();
        config.working_mode = WorkingMode::Dev;
        config.dev = Some(Box::new(FakeDevMode {
            usage: TokenUsage {
                input_tokens: 1_000,
                cached_tokens: 500,
                output_tokens: 100,
                cost_usd: 0.5,
                ..Default::default()
            },
            ..Default::default()
        }));
        config.last_turn_usage = Some(TokenUsage {
            input_tokens: 200,
            cached_tokens: 100,
            output_tokens: 20,
            cost_usd: 0.05,
            ..Default::default()
        });
        let stats = config.usage_stats().unwrap();
        assert!(stats.contains("input_tokens      1000 (+200)"), "{stats}");
        assert!(stats.contains("cached_tokens     500 (+100)"), "{stats}");
        assert!(stats.contains("output_tokens     100 (+20)"), "{stats}");
        assert!(
            stats.contains("cost_usd          $0.5000 (+0.05)"),
            "{stats}"
        );
        assert!(stats.contains("cache_hit_rate    50%"), "{stats}");
        assert!(stats.contains("requests          0"), "{stats}");
    }

    #[test]
    fn sessions_in_folders_are_listed() {
        let dir = std::env::temp_dir().join(format!("penpen-sessions-{}", std::process::id()));
        for file in [
            "b.yaml",
            "a.yaml",
            "lead/plan.yaml",
            "_/20260101.yaml",
            "lead/notes.md",
        ] {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        assert_eq!(list_sessions_in(&dir), ["a", "b", "lead/plan"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compress_transcript_prefixes_each_turn_with_turn_n_user_assistant() {
        let messages = vec![
            Message::new(MessageRole::System, MessageContent::Text("sys".into())),
            Message::new(
                MessageRole::User,
                MessageContent::Text("first question".into()),
            ),
            Message::new(
                MessageRole::Assistant,
                MessageContent::Text("first answer".into()),
            ),
            Message::new(
                MessageRole::User,
                MessageContent::Text("second question".into()),
            ),
            Message::new(
                MessageRole::Assistant,
                MessageContent::Text("second answer".into()),
            ),
        ];
        let transcript = format_compress_transcript(&messages);
        assert_eq!(
            transcript,
            "turn 1 USER: first question\n\
             turn 1 ASSISTANT: first answer\n\
             turn 2 USER: second question\n\
             turn 2 ASSISTANT: second answer"
        );
    }

    #[test]
    fn compress_transcript_says_what_the_tools_did() {
        use crate::client::{MessageContentToolCalls, ToolCall, ToolResult};
        let call = ToolCall::new("write_file".into(), serde_json::json!({"path": "a"}), None);
        let result = ToolResult::new(call, serde_json::json!("x".repeat(5000)));
        let round = MessageContentToolCalls::new(vec![result], String::new());
        let messages = [Message::new(
            MessageRole::Tool,
            MessageContent::ToolCalls(round),
        )];
        let transcript = format_compress_transcript(&messages);
        assert!(transcript.starts_with(r#"turn 0 TOOL: write_file {"path":"a"} -> "xxx"#));
        assert!(transcript.len() < 700, "{transcript}");
    }

    #[test]
    fn compress_transcript_keeps_assistant_before_first_user_on_turn_zero() {
        let messages = vec![
            Message::new(MessageRole::System, MessageContent::Text("sys".into())),
            Message::new(
                MessageRole::Assistant,
                MessageContent::Text("orphan".into()),
            ),
            Message::new(MessageRole::User, MessageContent::Text("hi".into())),
        ];
        let transcript = format_compress_transcript(&messages);
        assert_eq!(transcript, "turn 0 ASSISTANT: orphan\nturn 1 USER: hi");
    }

    #[test]
    fn wrap_session_state_wraps_the_summary_in_session_state_tags() {
        let wrapped = wrap_session_state("- INTENT: fix the bug\n- NEXT: run tests");
        assert_eq!(
            wrapped,
            format!(
                "{SESSION_STATE_OPEN_TAG}\n- INTENT: fix the bug\n- NEXT: run tests\n{SESSION_STATE_CLOSE_TAG}"
            )
        );
    }

    #[test]
    fn wrap_session_state_is_idempotent_and_trims_surrounding_whitespace() {
        let once = wrap_session_state("- GOAL: ship it");
        assert_eq!(wrap_session_state(&once), once);
        assert_eq!(wrap_session_state("  \n- DONE: built\n  "), once_ddone());
    }

    fn once_ddone() -> String {
        format!("{SESSION_STATE_OPEN_TAG}\n- DONE: built\n{SESSION_STATE_CLOSE_TAG}")
    }

    #[test]
    fn default_summarize_prompt_is_the_tagged_english_prompt() {
        assert!(SUMMARIZE_PROMPT.contains("- INTENT:"));
        assert!(SUMMARIZE_PROMPT.contains("- GOAL:"));
        assert!(SUMMARIZE_PROMPT.contains("- FACTS:"));
        assert!(SUMMARIZE_PROMPT.contains("- CONSTRAINTS:"));
        assert!(SUMMARIZE_PROMPT.contains("- DONE:"));
        assert!(SUMMARIZE_PROMPT.contains("- NEXT:"));
        assert!(SUMMARIZE_PROMPT.contains("<session_state>"));
        assert!(SUMMARIZE_PROMPT.contains("turn N USER:"));
    }

    #[test]
    fn extract_session_state_block_returns_the_first_complete_block() {
        let text = format!(
            "prefix text\n{SESSION_STATE_OPEN_TAG}\n- INTENT: debug\n- NEXT: fix it\n{SESSION_STATE_CLOSE_TAG}\nsuffix"
        );
        let block = extract_session_state_block(&text).expect("a block must be found");
        assert!(block.starts_with(SESSION_STATE_OPEN_TAG));
        assert!(block.ends_with(SESSION_STATE_CLOSE_TAG));
        assert!(block.contains("- INTENT: debug"));
        assert!(!block.contains("prefix text"));
        assert!(!block.contains("suffix"));
    }

    #[test]
    fn extract_session_state_block_returns_none_without_a_complete_block() {
        assert_eq!(extract_session_state_block("no tags here"), None);
        assert_eq!(
            extract_session_state_block(&format!("{SESSION_STATE_OPEN_TAG} never closed")),
            None
        );
        assert_eq!(
            extract_session_state_block(&format!("orphan {SESSION_STATE_CLOSE_TAG}")),
            None
        );
    }

    #[test]
    fn default_merge_prompt_mentions_both_blocks_and_the_canonical_tags() {
        assert!(MERGE_PROMPT.contains("<block_a>"));
        assert!(MERGE_PROMPT.contains("<block_b>"));
        for tag in ["INTENT", "GOAL", "FACTS", "CONSTRAINTS", "DONE", "NEXT"] {
            assert!(
                MERGE_PROMPT.contains(&format!("- {tag}:")),
                "merge prompt must mention tag {tag}"
            );
        }
    }

    #[test]
    fn merged_block_lines_parse_as_canonical_tagged_bullets() {
        use fancy_regex::Regex;
        use std::sync::LazyLock;
        static RE_TAG: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^- (INTENT|GOAL|FACTS|CONSTRAINTS|DONE|NEXT): ").unwrap()
        });
        let merged = wrap_session_state(
            "- INTENT: debug the failing parser\n\
             - GOAL: fix the off-by-one\n\
             - FACTS: src/tokenizer.rs:42 uses `len - 1`\n\
             - DONE: reproduced with `cargo test`\n\
             - NEXT: patch src/tokenizer.rs:42",
        );
        let inner = merged
            .strip_prefix(SESSION_STATE_OPEN_TAG)
            .and_then(|v| v.strip_suffix(SESSION_STATE_CLOSE_TAG))
            .expect("wrapped block");
        let tags: Vec<&str> = inner
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                RE_TAG
                    .captures(l)
                    .unwrap()
                    .unwrap()
                    .get(1)
                    .unwrap()
                    .as_str()
            })
            .collect();
        assert_eq!(tags, ["INTENT", "GOAL", "FACTS", "DONE", "NEXT"]);
    }

    #[tokio::test]
    async fn compress_session_wraps_summary_and_prefixes_transcript() {
        use crate::chat::AppContext;
        let mut config = Conversation::default();
        config.settings.run.write().echo = true;
        let mut model = Model::new("openai", "gpt-5");
        {
            use crate::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.max_input_tokens = Some(128_000);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        model.data_mut().max_input_tokens = Some(128_000);
        config.chat_model = model.id();
        config.model = model.clone();
        let mut session = Session::new(&config, None);
        session.set_model(model);
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text("fix the parser bug".into()),
        ));
        session.messages_mut().push(Message::new(
            MessageRole::Assistant,
            MessageContent::Text("will look at tokenizer.rs".into()),
        ));
        session.update_tokens();
        config.session = Some(session);
        let global = AppContext::new(config);

        Conversation::compress_session(&global).await.unwrap();

        let conversation = global.conversation.read();
        let session = conversation.session.as_ref().unwrap();
        let system = session
            .messages()
            .iter()
            .find(|m| m.role == MessageRole::System)
            .expect("a system message must hold the summary");
        let text = system.content.to_text();
        assert!(text.contains(SESSION_STATE_OPEN_TAG), "{text}");
        assert!(text.contains(SESSION_STATE_CLOSE_TAG), "{text}");
    }

    /// Builds an AppContext whose session already holds `block` as the last
    /// System message of its compressed history (a prior compression).
    fn config_with_compressed_state_block(block: &str) -> crate::chat::AppContext {
        use crate::chat::AppContext;
        let mut config = Conversation::default();
        config.settings.run.write().echo = true;
        let mut model = Model::new("openai", "gpt-5");
        {
            use crate::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.max_input_tokens = Some(128_000);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        model.data_mut().max_input_tokens = Some(128_000);
        config.chat_model = model.id();
        config.model = model.clone();
        let mut session = Session::new(&config, None);
        session.set_model(model);
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text("fix the parser bug".into()),
        ));
        session.messages_mut().push(Message::new(
            MessageRole::Assistant,
            MessageContent::Text("will look at tokenizer.rs".into()),
        ));
        // Simulate a previous compression: the old state block lives in the
        // compressed history as its last System message.
        let mut compressed = Session::default();
        compressed.messages_mut().push(Message::new(
            MessageRole::System,
            MessageContent::Text("system prompt".into()),
        ));
        compressed.compress(block.to_string(), 0);
        let old_block = compressed
            .messages()
            .last()
            .expect("compressed block")
            .content
            .to_text();
        session
            .compressed_messages_mut_for_test()
            .push(Message::new(
                MessageRole::System,
                MessageContent::Text(old_block),
            ));
        session.update_tokens();
        config.session = Some(session);
        AppContext::new(config)
    }

    #[tokio::test]
    async fn compress_session_merges_with_existing_state_block_when_enabled() {
        let old_block =
            wrap_session_state("- INTENT: debug the parser\n- NEXT: fix tokenizer.rs:42");
        let global = config_with_compressed_state_block(&old_block);

        Conversation::compress_session(&global).await.unwrap();

        let conversation = global.conversation.read();
        let session = conversation.session.as_ref().unwrap();
        let system = session
            .messages()
            .iter()
            .find(|m| m.role == MessageRole::System)
            .expect("a system message must hold the merged summary");
        let text = system.content.to_text();
        // The dry-run echoes the merge input, so the merged block contains the
        // merge prompt markers around both blocks, wrapped as a state block.
        assert!(text.contains(SESSION_STATE_OPEN_TAG), "{text}");
        assert!(text.contains(SESSION_STATE_CLOSE_TAG), "{text}");
        assert!(
            text.contains("<block_a>"),
            "merge must have been called: {text}"
        );
        assert!(
            text.contains("<block_b>"),
            "merge must have been called: {text}"
        );
    }

    #[tokio::test]
    async fn compress_session_skips_merge_when_compress_merge_is_false() {
        let old_block =
            wrap_session_state("- INTENT: debug the parser\n- NEXT: fix tokenizer.rs:42");
        let global = config_with_compressed_state_block(&old_block);
        global.settings.sessions.write().compress_merge = false;

        Conversation::compress_session(&global).await.unwrap();

        let conversation = global.conversation.read();
        let session = conversation.session.as_ref().unwrap();
        let system = session
            .messages()
            .iter()
            .find(|m| m.role == MessageRole::System)
            .expect("a system message must hold the summary");
        let text = system.content.to_text();
        assert!(text.contains(SESSION_STATE_OPEN_TAG), "{text}");
        assert!(
            !text.contains("<block_a>"),
            "no merge call expected when compress_merge=false: {text}"
        );
    }

    #[tokio::test]
    async fn compress_session_without_prior_block_does_not_merge() {
        use crate::chat::AppContext;
        let mut config = Conversation::default();
        config.settings.run.write().echo = true;
        let mut model = Model::new("openai", "gpt-5");
        {
            use crate::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.max_input_tokens = Some(128_000);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        model.data_mut().max_input_tokens = Some(128_000);
        config.chat_model = model.id();
        config.model = model.clone();
        let mut session = Session::new(&config, None);
        session.set_model(model);
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text("fix the parser bug".into()),
        ));
        session.update_tokens();
        config.session = Some(session);
        let global = AppContext::new(config);

        Conversation::compress_session(&global).await.unwrap();

        let conversation = global.conversation.read();
        let session = conversation.session.as_ref().unwrap();
        let system = session
            .messages()
            .iter()
            .find(|m| m.role == MessageRole::System)
            .expect("a system message must hold the summary");
        let text = system.content.to_text();
        assert!(text.contains(SESSION_STATE_OPEN_TAG), "{text}");
        assert!(
            !text.contains("<block_a>"),
            "no prior block means no merge call: {text}"
        );
    }

    #[test]
    fn session_state_parser_accepts_canonical_tagged_bullets_in_order() {
        use fancy_regex::Regex;
        use std::sync::LazyLock;
        static RE_TAG: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^- (INTENT|GOAL|FACTS|CONSTRAINTS|DONE|NEXT): ").unwrap()
        });
        static ORDER: [&str; 6] = ["INTENT", "GOAL", "FACTS", "CONSTRAINTS", "DONE", "NEXT"];
        let example = wrap_session_state(
            "- INTENT: debug the failing parser\n\
            - GOAL: fix the off-by-one in token counting\n\
            - FACTS: src/chat/tokenizer.rs:42 uses `len - 1`\n\
            - CONSTRAINTS: do not change the public API\n\
            - DONE: reproduced with `cargo test tokenizer`\n\
            - NEXT: patch src/chat/tokenizer.rs:42, rerun tests",
        );
        let inner = example
            .strip_prefix(SESSION_STATE_OPEN_TAG)
            .and_then(|v| v.strip_suffix(SESSION_STATE_CLOSE_TAG))
            .expect("wrapped block");
        let mut seen: Vec<&str> = Vec::new();
        for line in inner.lines().filter(|l| !l.trim().is_empty()) {
            let caps = RE_TAG.captures(line).unwrap().unwrap();
            let tag = caps.get(1).unwrap().as_str();
            let rank = ORDER.iter().position(|t| *t == tag).unwrap();
            if let Some(last) = seen.last() {
                assert!(
                    ORDER.iter().position(|t| *t == *last).unwrap() < rank,
                    "tag {tag} out of canonical order in line: {line}"
                );
            }
            seen.push(tag);
        }
        assert_eq!(seen, ORDER);
    }

    #[tokio::test]
    async fn repeated_tool_loop_compression_without_merge_preserves_prior_context() {
        use crate::client::{
            Message, MessageContent, MessageContentToolCalls, MessageRole, ToolCall, ToolResult,
        };

        let config = Conversation::default();
        config.settings.run.write().echo = true;
        config.settings.sessions.write().compress_threshold = 1;
        config.settings.sessions.write().compress_keep_last = 1;
        config.settings.sessions.write().compress_merge = false;

        let mut model = Model::new("openai", "gpt-5");
        model.data_mut().max_input_tokens = Some(128_000);
        {
            use crate::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.max_input_tokens = Some(128_000);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        let ctx = crate::chat::AppContext::new(config);

        let tool_msg = |name: &str, out: &str| {
            let call = ToolCall::new(name.into(), serde_json::json!({}), None);
            let res = ToolResult::new(call, serde_json::json!(out));
            Message::new(
                MessageRole::Assistant,
                MessageContent::ToolCalls(MessageContentToolCalls::new(vec![res], String::new())),
            )
        };

        let mut session = Session::default();
        session.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text("system prompt".into()),
        ));
        session.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("audit auth module".into()),
        ));
        session.push_message(tool_msg("read_specs", "EARLY_SECRET_CONTEXT"));
        session.push_message(tool_msg("read_tasks", "SECOND_ROUND"));
        session.push_message(tool_msg("read_audit", "ACTIVE_TAIL_ONE"));

        // First tool-loop compression summarizes EARLY_SECRET_CONTEXT and moves it out of `messages`.
        let (before, after) =
            super::compress_code_session(&ctx, "lead", &mut session, &model, true)
                .await
                .unwrap()
                .expect("expected compression to run");
        assert!(before > 0);
        assert!(after > 0);
        let first_sys = session.messages()[0].content.to_text();
        assert!(first_sys.contains("EARLY_SECRET_CONTEXT"), "{first_sys}");
        // In echo mode the echoed SUMMARIZE_PROMPT itself contains `<session_state>…</session_state>`,
        // so simulate the clean non-nested block a real model emits before the second compression.
        session.messages_mut()[0] = Message::new(
            MessageRole::System,
            MessageContent::Text(format!(
                "system prompt\n\n{}",
                wrap_session_state("- FACTS: EARLY_SECRET_CONTEXT")
            )),
        );

        // Continue the tool loop with new tool calls and compress a second time with compress_merge=false.
        session.push_message(tool_msg("run_read", "THIRD_ROUND"));
        session.push_message(tool_msg("run_oracle", "FOURTH_ROUND"));
        session.push_message(tool_msg("find_symbol", "ACTIVE_TAIL_TWO"));
        assert!(
            super::compress_code_session(&ctx, "lead", &mut session, &model, true)
                .await
                .unwrap()
                .is_some()
        );
        let second_sys = session.messages()[0].content.to_text();
        assert!(
            second_sys.contains("EARLY_SECRET_CONTEXT"),
            "second compression with compress_merge=false must keep prior compressed state: {second_sys}"
        );
        assert!(second_sys.contains("THIRD_ROUND"), "{second_sys}");
        assert!(!second_sys.contains("<block_a>"), "{second_sys}");
    }
}
