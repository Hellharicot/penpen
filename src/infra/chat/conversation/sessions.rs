use crate::domain::conversation::usage::TokenUsage;
use crate::domain::session::state::{QuitKind, Session};
use crate::domain::session::store::{QuitAction, SessionQuitPlan, check_session_name};
use crate::domain::session::usage::SOME_WITHOUT_PRICE;
use crate::infra::chat::Conversation;

use anyhow::{Error, Result, bail};

use std::path::PathBuf;

/// The session operation prepared for one conversation during a process quit.
///
/// Keeping the session-level plan here lets the runner finish collecting every
/// tab's answer before any conversation is changed or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConversationQuitPlan {
    pub(crate) session_plan: Option<SessionQuitPlan>,
}

#[cfg(test)]
pub(crate) use crate::infra::storage::session::with_test_sessions_dir;

#[cfg(test)]
pub(crate) fn test_session_store() -> std::sync::Arc<dyn crate::domain::session::store::SessionStore>
{
    std::sync::Arc::new(crate::infra::storage::session::InfraSessionStore)
}

impl ConversationQuitPlan {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.session_plan
            .as_ref()
            .is_some_and(|plan| matches!(plan.action, QuitAction::Cancel(_)))
    }
}

impl Conversation {
    pub fn sessions_dir(&self) -> PathBuf {
        self.session_store.sessions_dir()
    }

    pub fn session_file(&self, name: &str) -> PathBuf {
        match name.split_once("/") {
            Some((dir, name)) => self.sessions_dir().join(dir).join(format!("{name}.yaml")),
            None => self.sessions_dir().join(format!("{name}.yaml")),
        }
    }

    pub(in crate::infra::chat) fn install_session(&mut self, session: Session) {
        self.session = Some(session);
        self.settings.apply_default_auto_mode(self.working_mode);
        self.forget_turn();
    }

    #[cfg(test)]
    pub fn use_session(&mut self, session_name: Option<&str>) -> Result<()> {
        if let Some(name) = session_name {
            // First, or a wrong name would leave the current session.
            check_session_name(name).map_err(Error::msg)?;
        }
        if self.session.is_some() {
            self.exit_session()?;
        }
        let session = match session_name {
            None => self.new_session(None),
            Some(name) => {
                let session_path = self.session_file(name);
                if !session_path.exists() {
                    self.new_session(Some(name))
                } else {
                    self.load_session(name, &session_path)?
                }
            }
        };
        self.install_session(session);
        Ok(())
    }

    /// A session that is never saved, and leaves the saved ones as they are.
    pub fn start_unsaved_session(&mut self) {
        let mut session = self.new_session(None);
        session.set_save_session(Some(false));
        self.session = Some(session);
        self.settings.apply_default_auto_mode(self.working_mode);
        self.forget_turn();
    }

    /// `:stats`: the totals of the session, or of CODE mode, each with what the last turn
    /// added as `(+...)`, then the context.
    pub fn usage_stats(&self) -> Result<String> {
        use crate::domain::conversation::usage::{
            cache_hit_rate, cost_delta, format_cost, token_delta,
        };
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
    pub(crate) fn plan_conversation_quit(&self, kind: QuitKind) -> Result<ConversationQuitPlan> {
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
        let session_plan =
            self.session_store
                .plan_quit(session, self.working_mode.is_repl(), kind)?;
        Ok(ConversationQuitPlan {
            session_plan: Some(session_plan),
        })
    }

    /// Apply a plan only after the runner has collected a complete transaction.
    /// Save errors are returned before the session is taken, so a failed write
    /// never turns into a successful removal.
    pub(crate) fn commit_conversation_quit(&mut self, plan: ConversationQuitPlan) -> Result<()> {
        let Some(session_plan) = plan.session_plan else {
            return Ok(());
        };
        if matches!(session_plan.action, QuitAction::Cancel(_)) {
            return Ok(());
        }
        if let Some(session) = self.session.as_mut() {
            self.session_store.commit_quit(session, session_plan)?;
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
            self.session_store
                .exit_session(&mut session, self.working_mode.is_repl())?;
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
                            crate::domain::ui_port::ask_valid("Session name:", check_session_name)
                        else {
                            bail!("The session was not saved");
                        };
                        chosen
                    }
                    None => self.session_store.new_dated_temp_name()?,
                },
            },
            None => bail!("No session"),
        };
        check_session_name(&session_name).map_err(Error::msg)?;
        let session_path = self.session_file(&session_name);
        if let Some(session) = self.session.as_mut() {
            self.session_store.save_session(
                session,
                &session_name,
                &session_path,
                self.working_mode.is_repl(),
            )?;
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
        self.session_store.list_sessions()
    }

    pub fn list_saved_temp_sessions(&self) -> Vec<String> {
        self.session_store.list_saved_temp_sessions()
    }

    pub fn is_compressing_session(&self) -> bool {
        self.session
            .as_ref()
            .map(|v| v.compressing())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::Conversation;
    use crate::domain::client::{Message, MessageContent, MessageRole, Model};
    use crate::domain::config::WorkingMode;
    use crate::domain::conversation::role::RoleLike;
    use crate::domain::conversation::usage::TokenUsage;
    use crate::domain::session::compress::{
        SESSION_STATE_CLOSE_TAG, SESSION_STATE_OPEN_TAG, extract_session_state_block,
    };
    use crate::domain::session::state::{QuitKind, Session};
    use crate::domain::session::store::QuitAction;
    use crate::domain::ui_port::recorder;
    use crate::infra::chat::compress::{
        MERGE_PROMPT, SUMMARIZE_PROMPT, compress_code_session, compress_session,
        format_compress_transcript, wrap_session_state,
    };
    use crate::infra::storage::session::{InfraSessionStore, list_sessions_in};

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

    fn quit_conversation(
        name: Option<&str>,
        save_session: Option<bool>,
        dirty: bool,
    ) -> Conversation {
        let mut config =
            Conversation::default().with_session_store(std::sync::Arc::new(InfraSessionStore));
        let mut session = config.new_session(name);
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
        config.commit_conversation_quit(plan).unwrap();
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
        let no_session_plan = no_session.plan_conversation_quit(QuitKind::Ask).unwrap();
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
        assert!(
            config
                .session
                .as_ref()
                .is_some_and(|session| session.dirty())
        );
        assert!(!dir.exists(), "planning must not write");

        let mut result = None;
        recorder::record(&[], || {
            result = Some(config.commit_conversation_quit(plan));
        });
        result.unwrap().unwrap();
        assert!(dir.join("alpha.yaml").is_file());
        assert!(config.session.is_none());
        assert!(config.tool_registry.read().active_toolkits.is_empty());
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
        assert!(config.tool_registry.read().active_toolkits.contains("wq"));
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
            use crate::domain::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.input_price = Some(1.25);
            data.output_price = Some(10.0);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        let mut session = config.new_session(None);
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
        use crate::domain::conversation::dev_mode::FakeDevMode;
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
        use crate::domain::client::{MessageContentToolCalls, ToolCall, ToolResult};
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
        use crate::infra::chat::AppContext;
        let mut config = Conversation::default();
        config.settings.run.write().echo = true;
        let mut model = Model::new("openai", "gpt-5");
        {
            use crate::domain::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.max_input_tokens = Some(128_000);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        model.data_mut().max_input_tokens = Some(128_000);
        config.chat_model = model.id();
        config.model = model.clone();
        let mut session = config.new_session(None);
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
        config.client_runtime = std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
        let global = AppContext::new(config);

        compress_session(&global).await.unwrap();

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
    fn config_with_compressed_state_block(block: &str) -> crate::infra::chat::AppContext {
        use crate::infra::chat::AppContext;
        let mut config = Conversation::default();
        config.settings.run.write().echo = true;
        let mut model = Model::new("openai", "gpt-5");
        {
            use crate::domain::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.max_input_tokens = Some(128_000);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        model.data_mut().max_input_tokens = Some(128_000);
        config.chat_model = model.id();
        config.model = model.clone();
        let mut session = config.new_session(None);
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
        config.client_runtime = std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
        AppContext::new(config)
    }

    #[tokio::test]
    async fn compress_session_merges_with_existing_state_block_when_enabled() {
        let old_block =
            wrap_session_state("- INTENT: debug the parser\n- NEXT: fix tokenizer.rs:42");
        let global = config_with_compressed_state_block(&old_block);

        compress_session(&global).await.unwrap();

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

        compress_session(&global).await.unwrap();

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
        use crate::infra::chat::AppContext;
        let mut config = Conversation::default();
        config.settings.run.write().echo = true;
        let mut model = Model::new("openai", "gpt-5");
        {
            use crate::domain::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.max_input_tokens = Some(128_000);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        model.data_mut().max_input_tokens = Some(128_000);
        config.chat_model = model.id();
        config.model = model.clone();
        let mut session = config.new_session(None);
        session.set_model(model);
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text("fix the parser bug".into()),
        ));
        session.update_tokens();
        config.session = Some(session);
        config.client_runtime = std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
        let global = AppContext::new(config);

        compress_session(&global).await.unwrap();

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

    #[derive(Debug)]
    struct CaptureSummaryClient {
        model: Model,
        prompts: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl crate::domain::client::Client for CaptureSummaryClient {
        fn model(&self) -> &Model {
            &self.model
        }
        async fn chat_completions(
            &self,
            data: crate::domain::client::ChatCompletionsData,
        ) -> anyhow::Result<crate::domain::client::ChatCompletionsOutput> {
            let prompt = data
                .messages
                .iter()
                .map(|m| m.content.to_text())
                .collect::<Vec<_>>()
                .join("\n");
            self.prompts.lock().unwrap().push(prompt.clone());
            let reply = if prompt.contains("EARLY_SECRET_CONTEXT") {
                "- FACTS: EARLY_SECRET_CONTEXT"
            } else {
                "- FACTS: condensed"
            };
            Ok(crate::domain::client::ChatCompletionsOutput::new(reply))
        }
        async fn chat_completions_streaming(
            &self,
            _handler: &mut dyn crate::domain::client::StreamSink,
            _data: crate::domain::client::ChatCompletionsData,
        ) -> anyhow::Result<()> {
            anyhow::bail!("streaming unused")
        }
    }

    #[derive(Debug)]
    struct CaptureSummaryRuntime {
        prompts: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl crate::domain::client::ClientRuntime for CaptureSummaryRuntime {
        fn list_models(
            &self,
            _config: &crate::domain::config::settings::ProviderSettings,
        ) -> Vec<Model> {
            vec![]
        }
        fn retrieve_model(
            &self,
            _config: &crate::domain::config::settings::ProviderSettings,
            id: &str,
        ) -> anyhow::Result<Model> {
            let (c, m) = id.split_once(':').unwrap_or(("openai", id));
            Ok(Model::new(c, m))
        }
        fn check_clients(
            &self,
            _config: &crate::domain::config::settings::ProviderSettings,
        ) -> anyhow::Result<()> {
            Ok(())
        }
        fn init_client(
            &self,
            _settings: &crate::domain::config::settings::Shared<
                crate::domain::config::settings::ProviderSettings,
            >,
            model: Model,
        ) -> anyhow::Result<Box<dyn crate::domain::client::Client>> {
            Ok(Box::new(CaptureSummaryClient {
                model,
                prompts: self.prompts.clone(),
            }))
        }
        fn is_debug(&self) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn repeated_tool_loop_compression_without_merge_preserves_prior_context() {
        use crate::domain::client::{
            Message, MessageContent, MessageContentToolCalls, MessageRole, ToolCall, ToolResult,
        };
        use std::sync::{Arc, Mutex};

        let prompts = Arc::new(Mutex::new(Vec::new()));
        let config = Conversation::default().with_client_runtime(Arc::new(CaptureSummaryRuntime {
            prompts: prompts.clone(),
        }));
        config.settings.sessions.write().compress_threshold = 1;
        config.settings.sessions.write().compress_keep_last = 1;
        config.settings.sessions.write().compress_merge = false;

        let mut model = Model::new("openai", "gpt-5");
        model.data_mut().max_input_tokens = Some(128_000);
        {
            use crate::domain::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.max_input_tokens = Some(128_000);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        let ctx = crate::infra::chat::AppContext::new(config);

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
        session.push_message(tool_msg(
            "read_specs",
            &format!("EARLY_SECRET_CONTEXT {}", "x".repeat(400)),
        ));
        session.push_message(tool_msg("read_tasks", &"y".repeat(400)));
        session.push_message(tool_msg("read_audit", "ACTIVE_TAIL_ONE"));

        // First tool-loop compression summarizes only the evicted slice (not ACTIVE_TAIL_ONE),
        // with the retained user request included for context and `turn 1` numbering.
        let report = compress_code_session(&ctx, "lead", &mut session, &model, true, None)
            .await
            .unwrap()
            .expect("expected compression to run");
        assert!(report.applied, "{report:?}");
        assert!(report.before > report.after, "{report:?}");
        assert_eq!(report.calls.len(), 1);
        assert!(report.in_tool_loop);
        let first_prompt = prompts.lock().unwrap()[0].clone();
        assert!(
            first_prompt.contains("EARLY_SECRET_CONTEXT"),
            "{first_prompt}"
        );
        assert!(
            first_prompt.contains("turn 1 USER: audit auth module"),
            "{first_prompt}"
        );
        assert!(first_prompt.contains("turn 1 TOOL:"), "{first_prompt}");
        assert!(!first_prompt.contains("ACTIVE_TAIL_ONE"), "{first_prompt}");
        let first_sys = session.messages()[0].content.to_text();
        assert!(first_sys.contains("EARLY_SECRET_CONTEXT"), "{first_sys}");

        // Continue the tool loop with new tool calls and compress a second time with compress_merge=false.
        session.push_message(tool_msg(
            "run_read",
            &format!("THIRD_ROUND {}", "z".repeat(400)),
        ));
        session.push_message(tool_msg("run_oracle", &"w".repeat(400)));
        session.push_message(tool_msg("find_symbol", "ACTIVE_TAIL_TWO"));
        let report2 = compress_code_session(&ctx, "lead", &mut session, &model, true, None)
            .await
            .unwrap()
            .expect("expected second compression to run");
        assert!(report2.applied, "{report2:?}");
        let second_prompt = prompts.lock().unwrap()[1].clone();
        assert!(
            second_prompt.contains("EARLY_SECRET_CONTEXT"),
            "second compression with compress_merge=false must keep prior compressed state: {second_prompt}"
        );
        assert!(second_prompt.contains("THIRD_ROUND"), "{second_prompt}");
        assert!(
            !second_prompt.contains("ACTIVE_TAIL_TWO"),
            "{second_prompt}"
        );
        assert!(!second_prompt.contains("<block_a>"), "{second_prompt}");
    }
}
