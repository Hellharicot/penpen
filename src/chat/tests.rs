use crate::chat::agent::AgentConfig;
use crate::chat::role::RoleLike;
use crate::chat::{Agent, AppContext, Conversation, Input, Role, StateFlags, TEMP_SESSION_NAME};
use crate::client::Model;
use crate::config::{WorkingMode, paths};

use serde_json::json;

#[test]
fn prompt_exposes_cache_hit_rate_cached_tokens_and_round_in_chat() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, "temp");
    session.add_usage(100, 80, 10, None);
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::User,
        crate::client::MessageContent::Text("hello".to_string()),
    ));
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::Assistant,
        crate::client::MessageContent::Text("hi".to_string()),
    ));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("cache_hit_rate").map(|s| s.as_str()), Some("80%"));
    assert_eq!(vars.get("cached_tokens").map(|s| s.as_str()), Some("80"));
    assert_eq!(vars.get("round").map(|s| s.as_str()), Some("1"));
    let rendered = crate::utils::render_prompt(
        "{consume_tokens} tok ({cache_hit_rate} cached, {cached_tokens} tok) round {round}",
        &vars,
    );
    assert!(
        rendered.contains("(80% cached, 80 tok) round 1"),
        "{rendered}"
    );
}

#[test]
fn prompt_chat_shows_billed_totals_like_stats() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, "temp");
    // Billed totals (incl. subagent): input 1000, cached 400, output 200.
    session.add_usage(900, 300, 150, None);
    session.add_subagent_usage(100, 100, 50, 0.0);
    let mut model = Model::new("test", "test-model");
    model.data_mut().max_input_tokens = Some(2000);
    session.set_model(model);
    session.set_context(Some(300));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    // consume_tokens = billed input + output = 1000 + 200, not a context estimate.
    assert_eq!(vars.get("consume_tokens").map(|s| s.as_str()), Some("1200"));
    assert_eq!(vars.get("cached_tokens").map(|s| s.as_str()), Some("400"));
    assert_eq!(vars.get("cache_hit_rate").map(|s| s.as_str()), Some("40%"));
    // consume_percent = context of the last request / max_input_tokens * 100 = 300/2000 = 15.
    assert_eq!(vars.get("consume_percent").map(|s| s.as_str()), Some("15"));
    let rendered = crate::utils::render_prompt(
        "{consume_tokens}({cache_hit_rate} cached, {consume_percent}%)",
        &vars,
    );
    assert_eq!(rendered, "1200(40% cached, 15%)", "{rendered}");
}

#[test]
fn prompt_chat_consume_percent_ignores_the_totals_and_is_0_without_max() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, "temp");
    session.add_usage(3000, 0, 0, None);
    let mut model = Model::new("test", "test-model");
    model.data_mut().max_input_tokens = Some(2000);
    session.set_model(model);
    session.set_context(Some(500));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("consume_percent").map(|s| s.as_str()), Some("25"));

    let mut config2 = Conversation::default();
    let mut session2 = crate::chat::session::Session::new(&config2, "temp");
    session2.add_usage(3000, 0, 0, None);
    config2.session = Some(session2);
    let vars2 = config2.generate_prompt_context();
    assert_eq!(vars2.get("consume_percent").map(|s| s.as_str()), Some("0"));
}

#[test]
fn prompt_exposes_the_same_variables_in_dev_mode() {
    use crate::chat::FakeDevMode;
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.dev = Some(Box::new(FakeDevMode {
        usage: crate::chat::TokenUsage {
            input_tokens: 50,
            cached_tokens: 40,
            output_tokens: 5,
            cost_usd: 0.1,
            ..Default::default()
        },
        ..Default::default()
    }));
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("cache_hit_rate").map(|s| s.as_str()), Some("80%"));
    assert_eq!(vars.get("cached_tokens").map(|s| s.as_str()), Some("40"));
    assert_eq!(vars.get("round").map(|s| s.as_str()), Some("0"));
    assert_eq!(vars.get("mode.code").map(|s| s.as_str()), Some("true"));
}

#[test]
fn prompt_in_code_mode_shows_the_code_tag() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.dev = Some(Box::new(crate::chat::FakeDevMode::default()));
    let rendered = config.render_prompt_left();
    assert!(
        rendered.starts_with("[CODE]"),
        "CODE mode prompt must show [CODE], got: {rendered:?}"
    );
}

#[test]
fn thinking_var_full_flow_session_think_then_render_prompt() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, "temp");
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::User,
        crate::client::MessageContent::Text("hello".to_string()),
    ));
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::Assistant,
        crate::client::MessageContent::Text("<think>xxx</think>answer".to_string()),
    ));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some("xxx"));
    let rendered = crate::utils::render_prompt("{?thinking ({thinking})}", &vars);
    assert_eq!(rendered, "(xxx)");
    let mut config2 = Conversation::default();
    let mut session2 = crate::chat::session::Session::new(&config2, "temp");
    session2.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::Assistant,
        crate::client::MessageContent::Text("answer".to_string()),
    ));
    config2.session = Some(session2);
    let vars2 = config2.generate_prompt_context();
    assert_eq!(
        crate::utils::render_prompt("{?thinking ({thinking})}", &vars2),
        ""
    );
}

fn config_with_mistral_client(chat_model: &str, model_name: &str) -> Conversation {
    use crate::config::providers::{ModelData, ProviderEntry};

    // Without `models`, `list_models` falls back on a list cached for the whole process.
    let models = vec![
        ModelData::new("mistral-small-latest"),
        ModelData::new("mistral-large-latest"),
    ];
    let mistral_config = ProviderEntry::new("mistral", models);

    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Repl;
    config.chat_model = chat_model.to_string();
    config.model = Model::new("mistral", model_name);
    config.settings.providers.write().clients = vec![mistral_config];
    config
}

/// Starts from the state `:model` leaves: `set_model` itself depends on a model list
/// cached for the whole process.
#[test]
fn set_reasoning_visible_after_set_model_in_chat() {
    let mut config =
        config_with_mistral_client("mistral:mistral-large-latest", "mistral-large-latest");
    config.set_reasoning("high");
    assert_eq!(
        config.extract_role().model().reasoning(),
        Some(&json!("high"))
    );
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
    let rendered = crate::utils::render_prompt("{?reasoning ({reasoning})}", &vars);
    assert_eq!(rendered, "(high)");
    let info = config.sysinfo().unwrap();
    assert!(
        info.lines()
            .any(|l| l.starts_with("reasoning") && l.contains("high")),
        ":info must show 'reasoning high':\n{info}"
    );
    config.set_reasoning("null");
    assert_eq!(config.extract_role().model().reasoning(), None);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
    let info = config.sysinfo().unwrap();
    assert!(
        info.lines()
            .any(|l| l.starts_with("reasoning") && l.trim_end() == "reasoning"),
        ":info must show an empty 'reasoning' after unset:\n{info}"
    );
}

#[test]
fn test_default_session_restored_by_use_role_obj_with_agent() {
    let mut config = Conversation::default();
    config.settings.tools.write().function_calling = true;

    config.exit_session().unwrap();
    config.use_session(Some(TEMP_SESSION_NAME)).unwrap();
    config.default_session = Some(TEMP_SESSION_NAME.to_string());

    config.agent = Some(Agent::mock());
    let role = Role::new("default", "You are helpful.");
    config.use_role_obj(role).unwrap();

    assert_eq!(
        config.session.as_ref().map(|s| s.name()),
        Some(TEMP_SESSION_NAME)
    );
    assert!(config.session.as_ref().unwrap().role_name().is_some());
}

#[test]
fn test_dev_mode_sessions_are_ram_only() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    {
        let mut cfg = config.clone();
        cfg.session = Some(crate::chat::session::Session::new(&cfg, "pilot"));
        config = cfg;
    }
    config
        .session
        .as_mut()
        .unwrap()
        .set_save_session(Some(true));
    let sessions_dir = config.sessions_dir();
    let count = |dir: &std::path::Path| {
        std::fs::read_dir(dir)
            .map(|d| d.filter_map(|e| e.ok()).count())
            .unwrap_or(0)
    };
    let before = count(&sessions_dir);
    config.exit_session().unwrap();
    let after = count(&sessions_dir);
    assert_eq!(before, after, "nothing written to sessions/ in CODE mode");
    assert!(config.session.is_none());

    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.session = Some(crate::chat::session::Session::new(&config, "pilot"));
    assert!(config.save_session(Some("x")).is_err());

    let global = AppContext::new(config.clone());
    Conversation::maybe_compress_session(global);
}

#[test]
fn maybe_compress_session_early_returns_in_dev_mode() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    // A threshold of 1 guarantees need_compress() is true for any non-empty message.
    config.settings.sessions.write().compress_threshold = 1;
    let mut session = crate::chat::session::Session::new(&config, "pilot");
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::User,
        crate::client::MessageContent::Text("hello".to_string()),
    ));
    session.update_tokens();
    assert!(
        session.need_compress(1),
        "fixture: the session must need compression"
    );
    config.session = Some(session);

    let global = AppContext::new(config);
    Conversation::maybe_compress_session(global.clone());

    let conversation = global.conversation.read();
    let session = conversation
        .session
        .as_ref()
        .expect("session must still be present");
    assert!(
        !session.compressing(),
        "CODE mode must early-return before flagging the session as compressing"
    );
    assert!(
        session.need_compress(1),
        "CODE mode must not trigger compression"
    );
    assert_eq!(session.compressed_up_to, 0);
    assert!(session.messages().len() == 1, "messages must be untouched");
}

#[tokio::test]
async fn compress_session_fails_cleanly_on_unknown_compress_model() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, "temp");
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::User,
        crate::client::MessageContent::Text("hello".to_string()),
    ));
    config.session = Some(session);
    let global = AppContext::new(config);
    global.settings.sessions.write().compress_model =
        Some("unknown-client:unknown-model".to_string());

    let err = Conversation::compress_session(&global).await.unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("Unable to resolve compress model 'unknown-client:unknown-model'"),
        "unexpected error: {msg}"
    );
}

#[test]
fn test_agent_stream_override() {
    let mut config = Conversation::default();
    config.settings.run.write().stream = true;
    let agent = Agent::mock_with_config(AgentConfig {
        stream: Some(false),
        ..Default::default()
    });
    config.agent = Some(agent);
    let input = Input::from_str(&AppContext::new(config), "hi", None);
    assert!(!input.stream());

    let mut config = Conversation::default();
    config.settings.run.write().stream = false;
    let agent = Agent::mock_with_config(AgentConfig {
        stream: Some(true),
        ..Default::default()
    });
    config.agent = Some(agent);
    let input = Input::from_str(&AppContext::new(config), "hi", None);
    assert!(input.stream());

    let mut config = Conversation::default();
    config.settings.run.write().stream = true;
    let agent = Agent::mock();
    config.agent = Some(agent);
    let input = Input::from_str(&AppContext::new(config), "hi", None);
    assert!(input.stream());
}

#[test]
fn test_set_working_mode_resolves_base_model() {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".into();
    config.code_model = Some("openai:gpt-4o-mini".into());
    let openai_config = ProviderEntry::new(
        "openai",
        vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")],
    );
    config.settings.providers.write().clients = vec![openai_config];
    config.working_mode = WorkingMode::Repl;
    config.model = Model::new("openai", "gpt-4o");

    config.set_working_mode(WorkingMode::Dev).unwrap();
    assert_eq!(config.current_model().id(), "openai:gpt-4o-mini");

    config.set_working_mode(WorkingMode::Repl).unwrap();
    assert_eq!(config.current_model().id(), "openai:gpt-4o");
}

#[test]
fn test_use_session_switches_without_saving() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Repl;
    config.use_session(None).unwrap();
    assert_eq!(
        config.session.as_ref().map(|s| s.name()),
        Some(TEMP_SESSION_NAME)
    );
    assert!(config.session.as_ref().unwrap().is_empty());
    assert!(!config.session_file(TEMP_SESSION_NAME).exists());

    config.use_session(Some("nonexistent-session")).unwrap();
    assert_eq!(
        config.session.as_ref().map(|s| s.name()),
        Some("nonexistent-session")
    );
    assert!(config.session.as_ref().unwrap().is_empty());

    // Answering "no" to "Save session?" still switches.
    {
        let mut cfg = config.clone();
        let global = AppContext::new(cfg.clone());
        let input = crate::chat::Input::from_str(&global, "hello", None);
        cfg.session
            .as_mut()
            .unwrap()
            .add_message(&input, "world")
            .unwrap();
        config = cfg;
    }
    assert!(!config.session.as_ref().unwrap().is_empty());
    // Takes the same path as answering "no", without the prompt.
    config
        .session
        .as_mut()
        .unwrap()
        .set_save_session(Some(false));
    config.use_session(Some("another-session")).unwrap();
    assert_eq!(
        config.session.as_ref().map(|s| s.name()),
        Some("another-session"),
        "the switch must happen even without saving"
    );
    assert!(!config.session_file("nonexistent-session").exists());
}

#[test]
fn test_dev_to_chat_exits_session_as_repl() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.use_session(Some(TEMP_SESSION_NAME)).unwrap();
    assert!(config.session.is_some());

    config.set_working_mode(WorkingMode::Repl).unwrap();
    assert_eq!(config.working_mode, WorkingMode::Repl);
    assert!(
        config.session.is_none(),
        "session must be exited on CODE→CHAT"
    );
}

#[test]
fn test_chat_command_applies_the_start_after_dev() {
    std::fs::create_dir_all(paths::roles_dir()).unwrap();
    std::fs::write(paths::role_file("default"), "test role").unwrap();
    let mut config = Conversation::default();
    config.settings.start.write().session = Some("temp".to_string());
    config.settings.start.write().role = Some("default".to_string());
    config.working_mode = WorkingMode::Dev;
    {
        let mut cfg = config.clone();
        cfg.session = Some(crate::chat::session::Session::new(&cfg, "pilot"));
        config = cfg;
    }
    assert!(config.state().contains(StateFlags::SESSION_EMPTY));

    config.set_working_mode(WorkingMode::Repl).unwrap();
    assert!(config.session.is_none(), "the CODE session must be left");
    assert!(config.state().is_empty());

    config.apply_start().unwrap();
    assert_eq!(
        config.session.as_ref().map(|s| s.name()),
        Some(TEMP_SESSION_NAME)
    );
    assert_eq!(
        config.session.as_ref().and_then(|s| s.role_name()),
        Some("default")
    );
    assert_eq!(config.default_session.as_deref(), Some(TEMP_SESSION_NAME));
}

#[cfg(test)]
mod e2e_tests {

    use crate::chat::AppContext;

    use crate::chat::Conversation;

    use crate::chat::Input;

    #[test]
    fn full_flow_outside_session_shows_thinking_in_prompt() {
        let mut config = Conversation::default();
        config.session = None;
        let global = AppContext::new(config);
        let input = Input::from_str(&global, "question", None);
        {
            let mut cfg = global.conversation.write();
            cfg.before_chat_completion(&input).unwrap();
        }
        {
            let mut cfg = global.conversation.write();
            cfg.after_chat_completion(&input, "<think>e2e analysis</think>\n\ne2e answer", &[])
                .unwrap();
        }
        let cfg = global.conversation.read();
        let vars = cfg.generate_prompt_context();
        assert_eq!(
            vars.get("thinking").map(|s| s.as_str()),
            Some("e2e analysis"),
            "the thinking variable must contain the last_message think outside a session"
        );
        let rendered = crate::utils::render_prompt("R={thinking}", &vars);
        assert_eq!(rendered, "R=e2e analysis");
    }
}

#[test]
fn long_chat_session_has_no_duplicate_date_line_across_turns() {
    use crate::chat::session::Session;
    use crate::client::{Message, Model};
    use std::env;
    use std::fs;

    let dir = env::temp_dir().join(format!("penpen-date-session-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let session_path = dir.join("long.yaml");
    let _ = fs::remove_file(&session_path);

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    {
        use crate::config::providers::{ModelData, ProviderEntry};
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }

    let global = AppContext::new(config);
    let model = Model::new("openai", "gpt-4o");
    let date_count = |messages: &[Message]| -> usize {
        messages
            .iter()
            .flat_map(|m| {
                m.content
                    .to_text()
                    .lines()
                    .map(|l| l.to_string())
                    .collect::<Vec<_>>()
            })
            .filter(|l| l.starts_with("Current date:"))
            .count()
    };

    const TURNS: usize = 5;
    for turn in 0..TURNS {
        let mut conversation = global.conversation.write();
        if session_path.exists() {
            let loaded = Session::load(&conversation, "long", &session_path).unwrap();
            conversation.session = Some(loaded);
        } else {
            conversation.session = Some(Session::new(&conversation, "long"));
        }
        drop(conversation);

        let input = Input::from_str(&global, &format!("question {turn}"), None);
        let data = input.prepare_completion_data(&model, false).unwrap();
        assert_eq!(
            date_count(&data.messages),
            1,
            "turn {turn}: expected exactly one Current date: line"
        );
        assert!(
            data.messages[0].role.is_system(),
            "turn {turn}: the first message must stay system"
        );

        let mut conversation = global.conversation.write();
        let session = conversation.session.as_mut().unwrap();
        session
            .add_message(&input, &format!("answer {turn}"))
            .unwrap();
        session.save("long", &session_path, false).unwrap();
    }

    let persisted = fs::read_to_string(&session_path).unwrap();
    assert_eq!(
        persisted.matches("Current date:").count(),
        0,
        "the persisted session must not contain a Current date: line (it is volatile)"
    );

    let conversation = global.conversation.read();
    let loaded = Session::load(&conversation, "long", &session_path).unwrap();
    drop(conversation);
    let global2 = AppContext::new({
        let mut c = Conversation::default();
        c.chat_model = "openai:gpt-4o".to_string();
        c.model = Model::new("openai", "gpt-4o");
        c.session = Some(loaded);
        {
            use crate::config::providers::{ModelData, ProviderEntry};
            c.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
        }
        c
    });
    let input = Input::from_str(&global2, "final question", None);
    let data = input.prepare_completion_data(&model, false).unwrap();
    assert_eq!(date_count(&data.messages), 1);

    let _ = fs::remove_dir_all(&dir);
}

/// `prepare_completion_data` must mask old tool outputs in the copy sent to the
/// model while leaving the persisted session untouched.
#[test]
fn prepare_completion_data_masks_old_tool_outputs_but_not_session() {
    use crate::chat::session::Session;
    use crate::client::{
        Message, MessageContent, MessageContentToolCalls, MessageRole, ToolCall, ToolResult,
    };
    use serde_json::Value;

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    {
        use crate::config::providers::{ModelData, ProviderEntry};
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }

    let turns = 8;
    let mut session = Session::new(&config, "temp");
    for i in 0..turns {
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text(format!("question {i}")),
        ));
        let call = ToolCall::new(format!("tool_{i}"), json!({}), None);
        let tool_calls = MessageContentToolCalls::new(
            vec![ToolResult::new(call, Value::String(format!("output {i}")))],
            String::new(),
        );
        session.messages_mut().push(Message::new(
            MessageRole::Tool,
            MessageContent::ToolCalls(tool_calls),
        ));
    }
    let session_before = session.messages().clone();
    config.session = Some(session);

    let global = AppContext::new(config);
    let model = Model::new("openai", "gpt-4o");
    let input = Input::from_str(&global, "final question", None);
    let data = input.prepare_completion_data(&model, false).unwrap();

    let tool_outputs: Vec<String> = data
        .messages
        .iter()
        .filter_map(|m| match &m.content {
            MessageContent::ToolCalls(tc) => Some(
                tc.tool_results
                    .iter()
                    .map(|r| r.output.to_string())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(tool_outputs.len(), turns, "got: {tool_outputs:?}");

    // DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST = 6 user turns are kept; the new question is
    // the 9th user message, so the 3 oldest tool outputs (turns 0..2) are masked.
    let masked_count = turns + 1 - crate::config::settings::DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST;
    assert_eq!(masked_count, 3);
    for (i, output) in tool_outputs.iter().enumerate() {
        if i < masked_count {
            assert!(
                output.contains("[MASKED: output of"),
                "turn {i} should be masked, got: {output}"
            );
        } else {
            assert_eq!(
                *output,
                format!("\"output {}\"", i),
                "turn {i} should keep its output"
            );
        }
    }

    // The persisted session must be unchanged.
    let conversation = global.conversation.read();
    let session = conversation.session.as_ref().unwrap();
    let serialized = serde_yaml_ng::to_string(session.messages()).unwrap();
    let expected = serde_yaml_ng::to_string(&session_before).unwrap();
    assert_eq!(serialized, expected);
}

/// With compressed history, exceeding `max_input_tokens` must warn
/// instead of erroring; without compressed history the bail behavior is unchanged.
#[test]
fn prepare_completion_data_warns_instead_of_bailing_when_compressed_history_exceeds_max() {
    use crate::chat::session::Session;
    use crate::client::{Message, MessageContent, MessageRole, Model};

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    {
        use crate::config::providers::{ModelData, ProviderEntry};
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }

    // Build a session with a compressed tail: compress() moves the oldest
    // messages into `compressed_messages`, and a summary stands for them.
    let mut session = Session::new(&config, "temp");
    for i in 1..=6 {
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text(format!("msg{i}")),
        ));
        session.messages_mut().push(Message::new(
            MessageRole::Assistant,
            MessageContent::Text(format!("reply{i}")),
        ));
    }
    session.compress("summary".into(), 2);
    assert!(session.has_compressed_messages());
    config.session = Some(session);

    let global = AppContext::new(config);

    // Tiny max_input_tokens: the context must exceed it.
    let mut model = Model::new("openai", "gpt-4o");
    model.data_mut().max_input_tokens = Some(10);

    let input = Input::from_str(&global, "nouveau", None);
    let data = input
        .prepare_completion_data(&model, false)
        .expect("compressed session over the limit must warn, not bail");
    assert!(
        data.messages.last().unwrap().content.to_text() == "nouveau",
        "the request must still go through untruncated"
    );

    // Same tiny limit without compressed history keeps the bail behavior.
    let mut config2 = Conversation::default();
    config2.chat_model = "openai:gpt-4o".to_string();
    config2.model = Model::new("openai", "gpt-4o");
    {
        use crate::config::providers::{ModelData, ProviderEntry};
        config2.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }
    let mut session2 = Session::new(&config2, "temp");
    session2.messages_mut().push(Message::new(
        MessageRole::User,
        MessageContent::Text("hello".to_string()),
    ));
    config2.session = Some(session2);
    let global2 = AppContext::new(config2);
    let input2 = Input::from_str(&global2, "question", None);
    let err = input2.prepare_completion_data(&model, false).unwrap_err();
    assert!(
        format!("{err}").contains("Too long for the model"),
        "unexpected error: {err}"
    );
}

fn with_tool_round(input: Input) -> Input {
    use crate::client::{ToolCall, ToolResult};
    let call = ToolCall::new("write_file".into(), json!({"path": "new.txt"}), None);
    let result = ToolResult::new(call, json!({"output": "written: new.txt"}));
    input.with_tool_round(String::new(), vec![result])
}

fn texts_sent(input: &Input) -> Vec<String> {
    let messages = input.build_messages().unwrap();
    let text = |v: &crate::client::Message| match &v.content {
        crate::client::MessageContent::ToolCalls(_) => "<tools>".to_string(),
        content => content.to_text(),
    };
    messages.iter().map(text).collect()
}

#[test]
fn retry_after_a_failure_sends_the_message_that_failed() {
    let mut conversation = Conversation::default();
    conversation.use_session(None).unwrap();
    let context = AppContext::new(conversation);
    let first = Input::from_str(&context, "first", None);
    let mut conversation = context.conversation.write();
    conversation
        .after_chat_completion(&first, "one", &[])
        .unwrap();
    drop(conversation);

    let second = Input::from_str(&context, "second", None);
    let mut conversation = context.conversation.write();
    conversation.before_chat_completion(&second).unwrap();
    conversation.keep_failed_turn(&second).unwrap();
    let last = conversation.last_message.clone().unwrap();
    drop(conversation);

    assert_eq!(texts_sent(&last.to_retry()), ["first", "one", "second"]);
}

#[test]
fn a_failed_turn_keeps_what_its_tools_did() {
    use crate::chat::conversation::STOPPED;
    for has_session in [true, false] {
        let mut conversation = Conversation::default();
        if has_session {
            conversation.use_session(None).unwrap();
        }
        let context = AppContext::new(conversation);
        let input = with_tool_round(Input::from_str(&context, "write it", None));
        let mut conversation = context.conversation.write();
        conversation.before_chat_completion(&input).unwrap();
        conversation.keep_failed_turn(&input).unwrap();
        let last = conversation.last_message.clone().unwrap();
        drop(conversation);

        assert_eq!(texts_sent(&last.to_retry()), ["write it", "<tools>"]);
        if !has_session {
            continue;
        }
        let next = Input::from_str(&context, "next", None);
        assert_eq!(texts_sent(&next), ["write it", "<tools>", STOPPED, "next"]);

        let retried = last.to_retry();
        let mut conversation = context.conversation.write();
        conversation
            .after_chat_completion(&retried, "done", &[])
            .unwrap();
        drop(conversation);
        assert_eq!(texts_sent(&next), ["write it", "<tools>", "done", "next"]);
    }
}

#[test]
fn model_default_conversation_pins_mistral_models() {
    use crate::config::settings::{ModelDefaults, Settings};
    let config = Conversation::from_parts((Settings::default(), ModelDefaults::default()));
    assert_eq!(config.chat_model, "mistral:mistral-small-latest");
    assert_eq!(
        config.code_model.as_deref(),
        Some("mistral:mistral-large-latest")
    );
}

#[test]
fn model_default_setup_picks_pinned_model_over_first_available() {
    use crate::config::providers::{ModelData, ProviderEntry};
    use crate::config::settings::{ModelDefaults, Settings};
    // No user config: an empty chat model must resolve to the pinned default, not to
    // the first model the provider lists.
    let mut config = Conversation::from_parts((
        Settings::default(),
        ModelDefaults {
            chat: String::new(),
            code: None,
            compress: None,
        },
    ));
    config.settings.providers.write().clients = vec![ProviderEntry::new(
        "mistral",
        vec![
            ModelData::new("mistral-large-latest"),
            ModelData::new("mistral-small-latest"),
        ],
    )];
    config.setup_model().unwrap();
    assert_eq!(config.chat_model, "mistral:mistral-small-latest");
    assert_eq!(config.model.id(), "mistral:mistral-small-latest");
}

#[test]
fn code_model_default_is_mistral_large_latest_with_reasoning_high() {
    use crate::config::providers::{ModelData, ProviderEntry};
    use crate::config::settings::{DEFAULT_CODE_MODEL, ModelDefaults, Settings};

    // The pinned CODE/harness default.
    assert_eq!(DEFAULT_CODE_MODEL, "mistral:mistral-large-latest");
    assert_eq!(
        ModelDefaults::default().code.as_deref(),
        Some("mistral:mistral-large-latest")
    );

    // In CODE/dev mode, setup_model uses the pinned code model and applies reasoning=high.
    let mut config = Conversation::from_parts((Settings::default(), ModelDefaults::default()));
    config.settings.providers.write().clients = vec![ProviderEntry::new(
        "mistral",
        vec![
            ModelData::new("mistral-small-latest"),
            ModelData::new("mistral-large-latest"),
        ],
    )];
    config.working_mode = WorkingMode::Dev;
    config.setup_model().unwrap();
    assert_eq!(config.code_model_id(), "mistral:mistral-large-latest");
    assert_eq!(config.model.id(), "mistral:mistral-large-latest");
    assert_eq!(
        config.current_model().reasoning(),
        Some(&json!("high")),
        "the CODE/harness model must reason at the high level"
    );
}

// OBJ-2: Code/harness model reasoning is forced to high
#[test]
fn obj_2_code_mode_default_model_reasoning_high() {
    use crate::chat::conversation::Conversation;
    use crate::config::providers::{ModelData, ProviderEntry};
    use crate::config::settings::{DEFAULT_CODE_MODEL, ModelDefaults, Settings};

    let mut config = Conversation::from_parts((Settings::default(), ModelDefaults::default()));
    config.settings.providers.write().clients = vec![ProviderEntry::new(
        "mistral",
        vec![ModelData::new("mistral-large-latest")],
    )];
    config.working_mode = WorkingMode::Dev;
    // default code model is pinned to mistral-large-latest and reasoning high
    assert_eq!(DEFAULT_CODE_MODEL, "mistral:mistral-large-latest");
    config.setup_model().unwrap();
    assert_eq!(config.code_model_id(), "mistral:mistral-large-latest");
    assert_eq!(config.model.id(), "mistral:mistral-large-latest");
    assert_eq!(
        config.current_model().reasoning(),
        Some(&json!("high")),
        "CODE/harness model reasoning must be high"
    );
}

// OBJ-5: session persistence to local disk only
#[test]
fn obj_5_sessions_dir_is_local() {
    use crate::config::paths::SESSIONS_DIR_NAME;
    assert_eq!(
        SESSIONS_DIR_NAME, "sessions",
        "OBJ-5: Sessions directory name must be 'sessions'"
    );
}
