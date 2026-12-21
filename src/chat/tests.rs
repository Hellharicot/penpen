use crate::chat::role::RoleLike;
use crate::chat::{AppContext, Conversation, Input, Role, StateFlags};
use crate::client::Model;
use crate::config::{WorkingMode, paths};

use serde_json::json;

#[test]
fn prompt_exposes_cache_hit_rate_cached_tokens_and_round_in_chat() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, None);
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
}

#[test]
fn prompt_chat_shows_billed_totals_like_stats() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, None);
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
    let segment: crate::config::settings::StatusSegment =
        serde_yaml_ng::from_str("fields: [tokens, cached, context]").unwrap();
    config.settings.tui.write().status = vec![segment];
    let status = crate::utils::style::strip_ansi(&config.render_status());
    assert_eq!(status, "1.2k tok · 40% cached · 15% context", "{status}");
    config.settings.tui.write().status_separator = "⋅".into();
    let custom = crate::utils::style::strip_ansi(&config.render_status());
    assert_eq!(custom, "1.2k tok ⋅ 40% cached ⋅ 15% context", "{custom}");
}

#[test]
fn prompt_chat_consume_percent_ignores_the_totals_and_is_0_without_max() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, None);
    session.add_usage(3000, 0, 0, None);
    let mut model = Model::new("test", "test-model");
    model.data_mut().max_input_tokens = Some(2000);
    session.set_model(model);
    session.set_context(Some(500));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("consume_percent").map(|s| s.as_str()), Some("25"));

    let mut config2 = Conversation::default();
    let mut session2 = crate::chat::session::Session::new(&config2, None);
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
        reasoning: Some(json!("high")),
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
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
    assert_eq!(vars.get("mode.code").map(|s| s.as_str()), Some("true"));
}

#[test]
fn prompt_dev_model_uses_client_reasoning_without_an_agent_override() {
    use crate::chat::FakeDevMode;
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    let mut listed = ModelData::new("base");
    listed.reasoning = Some(json!("low"));
    config.settings.providers.write().clients = vec![ProviderEntry::new("mock", vec![listed])];
    config.working_mode = WorkingMode::Dev;
    config.code_model = Some("mock:base".to_string());
    config.model = Model::new("mock", "base");
    config.model.data_mut().reasoning = Some(json!("high"));
    config.dev = Some(Box::new(FakeDevMode {
        model: Some("mock:base".to_string()),
        ..Default::default()
    }));

    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("low"));
}

#[test]
fn prompt_in_code_mode_shows_the_code_tag() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.dev = Some(Box::new(crate::chat::FakeDevMode::default()));
    let rendered = crate::utils::style::strip_ansi(&config.render_prompt_left());
    assert!(
        rendered.contains("CODE") && rendered.ends_with("❯ "),
        "the status must show CODE, then the input line: {rendered:?}"
    );
}

#[test]
fn thinking_var_full_flow_session_think_then_render_prompt() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, None);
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
    let mut config2 = Conversation::default();
    let mut session2 = crate::chat::session::Session::new(&config2, None);
    session2.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::Assistant,
        crate::client::MessageContent::Text("answer".to_string()),
    ));
    config2.session = Some(session2);
    let vars2 = config2.generate_prompt_context();
    assert_eq!(vars2.get("thinking").map(|s| s.as_str()), Some(""));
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
fn an_agent_goes_into_the_session_which_remembers_it() {
    let mut config = Conversation::default();
    config.use_session(None).unwrap();
    let agent = Role::new("default", "You are helpful.");
    config.use_agent_obj(agent).unwrap();
    assert_eq!(config.agent_name(), Some("default"));
    assert!(config.state().contains(StateFlags::AGENT));
    let saved = serde_yaml_ng::to_string(config.session.as_ref().unwrap()).unwrap();
    assert!(saved.contains("agent: default"), "{saved}");
    config.exit_agent().unwrap();
    assert_eq!(config.agent_name(), None);
}

#[test]
fn test_dev_mode_sessions_are_ram_only() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    {
        let mut cfg = config.clone();
        cfg.session = Some(crate::chat::session::Session::new(&cfg, Some("pilot")));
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
    config.session = Some(crate::chat::session::Session::new(&config, Some("pilot")));
    assert!(config.save_session(Some("x")).is_err());

    let global = AppContext::new(config.clone());
    Conversation::maybe_compress_session(global);
}

#[tokio::test]
async fn maybe_compress_session_runs_in_dev_mode_and_respects_agent_threshold() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    // A threshold of 1 guarantees need_compress() is true for any non-empty message.
    config.settings.sessions.write().compress_threshold = 1;
    let mut session = crate::chat::session::Session::new(&config, Some("pilot"));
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

    assert!(
        global
            .conversation
            .read()
            .session
            .as_ref()
            .expect("session must still be present")
            .compressing(),
        "CODE mode must trigger compression just like CHAT mode"
    );

    // An agent with `compress_threshold: 0` disables compression even when global is non-zero.
    let mut conv = Conversation::default();
    conv.settings.sessions.write().compress_threshold = 1;
    let role = crate::chat::Role::new("coder", "---\ncompress_threshold: 0\n---\nCode.");
    conv.use_agent_obj(role).unwrap();
    {
        let s = conv.session.as_mut().unwrap();
        s.messages_mut().push(crate::client::Message::new(
            crate::client::MessageRole::User,
            crate::client::MessageContent::Text("hello".to_string()),
        ));
        s.update_tokens();
        assert!(
            !s.need_compress(1),
            "agent compress_threshold: 0 must disable compression"
        );
    }
    // Leaving a dirty session asks whether to save it; answer "no" instead of using the terminal.
    crate::utils::ui::recorder::record(&["no"], || {
        conv.use_session(None).unwrap();
    });
    {
        let s = conv.session.as_mut().unwrap();
        s.messages_mut().push(crate::client::Message::new(
            crate::client::MessageRole::User,
            crate::client::MessageContent::Text("hello".to_string()),
        ));
        s.update_tokens();
        assert!(
            s.need_compress(1),
            "default session without agent must inherit global threshold"
        );
    }
}

#[tokio::test]
async fn compress_session_fails_cleanly_on_unknown_compress_model() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, None);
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
fn entering_code_with_the_same_model_restores_client_reasoning() {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    let mut listed = ModelData::new("base");
    listed.reasoning = Some(json!("low"));
    config.settings.providers.write().clients = vec![ProviderEntry::new("mock", vec![listed])];
    config.chat_model = "mock:base".to_string();
    config.code_model = Some("mock:base".to_string());
    config.model = Model::new("mock", "base");
    config.model.data_mut().reasoning = Some(json!("high"));

    config.set_working_mode(WorkingMode::Dev).unwrap();
    assert_eq!(config.current_model().reasoning(), Some(&json!("low")));

    // Returning to CHAT keeps the existing same-id behavior.
    config.set_working_mode(WorkingMode::Repl).unwrap();
    config.set_reasoning("high");
    assert_eq!(config.current_model().reasoning(), Some(&json!("high")));
}

#[test]
fn test_use_session_switches_without_saving() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Repl;
    config.use_session(None).unwrap();
    assert_eq!(config.session.as_ref().and_then(|s| s.name()), None);
    assert!(config.session.as_ref().unwrap().is_empty());

    config.use_session(Some("nonexistent-session")).unwrap();
    assert_eq!(
        config.session.as_ref().and_then(|s| s.name()),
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
        config.session.as_ref().and_then(|s| s.name()),
        Some("another-session"),
        "the switch must happen even without saving"
    );
    assert!(!config.session_file("nonexistent-session").exists());
}

/// Runs with a folder of sessions of its own.
fn with_sessions(tag: &str, test: impl FnOnce(&std::path::Path, &mut Conversation)) {
    let base = std::env::temp_dir().join(format!("penpen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: tests run on a single thread.
    unsafe { std::env::set_var("PENPEN_SESSIONS_DIR", &dir) };
    test(&dir, &mut Conversation::default());
    // SAFETY: as above.
    unsafe { std::env::remove_var("PENPEN_SESSIONS_DIR") };
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_session_stays_in_the_folder_of_sessions() {
    with_sessions("session-names", |dir, config| {
        config.use_session(Some("work")).unwrap();
        for name in [
            "../out",
            "/tmp/out",
            "a//tmp/out",
            "a/../../out",
            "a/b/c",
            "..",
            "a/..",
            "a\\b",
            "a/",
            "",
        ] {
            assert!(config.use_session(Some(name)).is_err(), "{name:?}");
            assert!(config.save_session(Some(name)).is_err(), "{name:?}");
            let current = config.session.as_ref().and_then(|v| v.name());
            assert_eq!(current, Some("work"), "{name:?} left the session");
        }
        for name in ["plan", "lead/plan", "_/20261215T120000", "v1.2", "été 2026"] {
            config.save_session(Some(name)).unwrap();
            assert!(config.session_file(name).starts_with(dir));
            assert!(config.session_file(name).exists(), "{name}");
        }
    });
}

#[test]
fn an_agent_stays_in_the_folder_of_agents() {
    let base = std::env::temp_dir().join(format!("penpen-agent-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("agents");
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: tests run on a single thread.
    unsafe { std::env::set_var("PENPEN_AGENTS_DIR", &dir) };
    let mut names = vec!["../out", "/tmp/out", "a/b", "a\\b", "..\\out", ""];
    if cfg!(windows) {
        names.extend(["C:out", "C:\\out"]);
    }
    let mut config = Conversation::default();
    config
        .use_agent_obj(Role::new("mine", "Be brief."))
        .unwrap();
    for name in names {
        assert!(config.save_agent(Some(name)).is_err(), "save {name:?}");
        assert!(config.new_agent(name).is_err(), "create {name:?}");
        assert!(config.upsert_agent(name).is_err(), "edit {name:?}");
    }
    // As given by the file of a session.
    config
        .use_agent_obj(Role::new("../out", "Be brief."))
        .unwrap();
    assert!(config.save_agent(None).is_err());
    assert!(config.edit_agent().is_err());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1);

    for name in ["terse", "v1.2", "été 2026"] {
        config.save_agent(Some(name)).unwrap();
        assert!(dir.join(format!("{name}.md")).exists(), "{name}");
    }
    // SAFETY: as above.
    unsafe { std::env::remove_var("PENPEN_AGENTS_DIR") };
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn unnamed_sessions_auto_archive_when_save_session_is_true() {
    with_sessions("session-archive", |_dir, config| {
        config.settings.sessions.write().save_session = Some(true);
        // Twice in the same second, too.
        for count in 1..=3 {
            config.use_session(None).unwrap();
            let global = AppContext::new(config.clone());
            let input = Input::from_str(&global, "hello", None);
            config
                .session
                .as_mut()
                .unwrap()
                .add_message(&input, "world")
                .unwrap();
            config.exit_session().unwrap();
            assert_eq!(config.list_saved_temp_sessions().len(), count);
        }
    });
}

#[test]
fn test_dev_to_chat_exits_session_as_repl() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.use_session(None).unwrap();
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
    std::fs::create_dir_all(paths::agents_dir()).unwrap();
    std::fs::write(paths::agent_file("default"), "test agent").unwrap();
    let mut config = Conversation::default();
    config.settings.start.write().session = Some("temp".to_string());
    config.settings.start.write().agent = Some("default".to_string());
    config.working_mode = WorkingMode::Dev;
    {
        let mut cfg = config.clone();
        cfg.session = Some(crate::chat::session::Session::new(&cfg, Some("pilot")));
        config = cfg;
    }
    assert!(config.state().contains(StateFlags::SESSION_EMPTY));

    config.set_working_mode(WorkingMode::Repl).unwrap();
    assert!(config.session.is_none(), "the CODE session must be left");
    assert!(config.state().is_empty());

    config.apply_start().unwrap();
    assert!(config.session.is_some());
    assert_eq!(config.session.as_ref().and_then(|s| s.name()), None);
    assert_eq!(
        config.session.as_ref().and_then(|s| s.role_name()),
        Some("default")
    );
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
            conversation.session = Some(Session::new(&conversation, Some("long")));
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

#[test]
fn chat_session_date_midnight() {
    use crate::chat::session::Session;
    use crate::client::Message;

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    {
        use crate::config::providers::{ModelData, ProviderEntry};
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }
    let global = AppContext::new(config);
    global.settings.run.write().system_prompt_date = true;
    {
        let mut conversation = global.conversation.write();
        conversation.session = Some(Session::new(&conversation, Some("midnight")));
    }

    let model = Model::new("openai", "gpt-4o");
    let date_lines = |messages: &[Message]| {
        messages
            .iter()
            .flat_map(|message| {
                message
                    .content
                    .to_text()
                    .lines()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|line| line.starts_with("Current date:"))
            .collect::<Vec<_>>()
    };
    let raw_messages = || {
        global
            .conversation
            .read()
            .session
            .as_ref()
            .unwrap()
            .messages()
            .clone()
    };

    let first = Input::from_str(&global, "first question", None);
    let raw_before_first = raw_messages();
    let first_data = first
        .prepare_completion_data_with_date(&model, false, "2026-12-21")
        .unwrap();
    assert_eq!(
        date_lines(&first_data.messages),
        vec!["Current date: 2026-12-21"]
    );
    assert_eq!(
        serde_yaml_ng::to_string(&raw_messages()).unwrap(),
        serde_yaml_ng::to_string(&raw_before_first).unwrap()
    );
    assert!(date_lines(&raw_messages()).is_empty());

    {
        let mut conversation = global.conversation.write();
        conversation.before_chat_completion(&first).unwrap();
        conversation
            .after_chat_completion(&first, "first answer", &[])
            .unwrap();
    }
    let raw_before_second = raw_messages();
    assert!(date_lines(&raw_before_second).is_empty());

    let second = Input::from_str(&global, "second question", None);
    let second_data = second
        .prepare_completion_data_with_date(&model, false, "2026-12-22")
        .unwrap();
    assert_eq!(
        date_lines(&second_data.messages),
        vec!["Current date: 2026-12-21"]
    );
    assert_eq!(
        serde_yaml_ng::to_string(&raw_messages()).unwrap(),
        serde_yaml_ng::to_string(&raw_before_second).unwrap()
    );
    assert!(date_lines(&raw_messages()).is_empty());
}

#[test]
fn chat_session_date_edges() {
    use crate::chat::session::Session;
    use crate::client::{Message, MessageContent, MessageRole};
    use std::fs;

    let make_context = || {
        let mut config = Conversation::default();
        config.chat_model = "openai:gpt-4o".to_string();
        config.model = Model::new("openai", "gpt-4o");
        {
            use crate::config::providers::{ModelData, ProviderEntry};
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
        }
        let global = AppContext::new(config);
        global.settings.run.write().system_prompt_date = true;
        global
    };
    let set_session = |global: &AppContext, session: Session| {
        global.conversation.write().session = Some(session);
    };
    let raw_messages = |global: &AppContext| {
        global
            .conversation
            .read()
            .session
            .as_ref()
            .unwrap()
            .messages()
            .clone()
    };
    let date_lines = |messages: &[Message]| {
        messages
            .iter()
            .flat_map(|message| {
                message
                    .content
                    .to_text()
                    .lines()
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|line| line.starts_with("Current date:"))
            .collect::<Vec<_>>()
    };
    let frozen_date = vec!["Current date: 2026-12-21".to_string()];

    let dir = std::env::temp_dir().join(format!(
        "penpen-chat-session-date-edges-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let model = Model::new("openai", "gpt-4o");

    // Two turns through the explicit-date request seam, with a real save/load
    // between them. Rebuilding requests must not duplicate or move the date.
    let session_path = dir.join("two-turns.yaml");
    let global = make_context();
    let session = {
        let conversation = global.conversation.read();
        Session::new(&conversation, Some("edges"))
    };
    set_session(&global, session);

    let first = Input::from_str(&global, "first question", None);
    let raw_before_first = serde_yaml_ng::to_string(&raw_messages(&global)).unwrap();
    let first_data = first
        .prepare_completion_data_with_date(&model, false, "2026-12-21")
        .unwrap();
    assert_eq!(date_lines(&first_data.messages), frozen_date);
    assert!(!first_data.messages.iter().any(|message| {
        message
            .content
            .to_text()
            .contains("Current date: 2026-12-22")
    }));
    assert_eq!(
        serde_yaml_ng::to_string(&raw_messages(&global)).unwrap(),
        raw_before_first
    );
    assert!(date_lines(&raw_messages(&global)).is_empty());

    let repeated_first = first
        .prepare_completion_data_with_date(&model, false, "2026-12-21")
        .unwrap();
    assert_eq!(date_lines(&repeated_first.messages), frozen_date);
    assert_eq!(
        serde_yaml_ng::to_string(&repeated_first.messages).unwrap(),
        serde_yaml_ng::to_string(&first_data.messages).unwrap()
    );

    {
        let mut conversation = global.conversation.write();
        let session = conversation.session.as_mut().unwrap();
        session.add_message(&first, "first answer").unwrap();
        session.save("edges", &session_path, false).unwrap();
    }

    let persisted = fs::read_to_string(&session_path).unwrap();
    let persisted_yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&persisted).unwrap();
    assert_eq!(
        persisted_yaml
            .get("prompt_date")
            .and_then(serde_yaml_ng::Value::as_str),
        Some("2026-12-21")
    );
    assert!(!persisted.contains("Current date:"));

    let loaded = {
        let conversation = global.conversation.read();
        Session::load(&conversation, "edges", &session_path).unwrap()
    };
    assert_eq!(loaded.prompt_date().as_deref(), Some("2026-12-21"));
    set_session(&global, loaded);

    let second = Input::from_str(&global, "second question", None);
    let raw_before_second = serde_yaml_ng::to_string(&raw_messages(&global)).unwrap();
    let second_data = second
        .prepare_completion_data_with_date(&model, false, "2026-12-22")
        .unwrap();
    assert_eq!(date_lines(&second_data.messages), frozen_date);
    assert!(!second_data.messages.iter().any(|message| {
        message
            .content
            .to_text()
            .contains("Current date: 2026-12-22")
    }));
    assert_eq!(
        serde_yaml_ng::to_string(&raw_messages(&global)).unwrap(),
        raw_before_second
    );

    let repeated_second = second
        .prepare_completion_data_with_date(&model, false, "2026-12-22")
        .unwrap();
    assert_eq!(date_lines(&repeated_second.messages), frozen_date);
    assert_eq!(
        serde_yaml_ng::to_string(&repeated_second.messages).unwrap(),
        serde_yaml_ng::to_string(&second_data.messages).unwrap()
    );

    {
        let mut conversation = global.conversation.write();
        let session = conversation.session.as_mut().unwrap();
        session.add_message(&second, "second answer").unwrap();
        session.save("edges", &session_path, false).unwrap();
    }
    let persisted_after_second = fs::read_to_string(&session_path).unwrap();
    let persisted_after_second: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&persisted_after_second).unwrap();
    assert_eq!(
        persisted_after_second
            .get("prompt_date")
            .and_then(serde_yaml_ng::Value::as_str),
        Some("2026-12-21")
    );
    assert!(!serde_yaml_ng::to_string(&persisted_after_second)
        .unwrap()
        .contains("Current date:"));

    // A legacy YAML file without metadata initializes on the first explicit
    // request date and never accepts a later replacement.
    let legacy_path = dir.join("legacy-without-metadata.yaml");
    let legacy_global = make_context();
    let mut legacy_session = {
        let conversation = legacy_global.conversation.read();
        Session::new(&conversation, Some("legacy"))
    };
    legacy_session.messages_mut().push(Message::new(
        MessageRole::User,
        MessageContent::Text("legacy question".to_string()),
    ));
    legacy_session.initialize_prompt_date("2026-12-21");
    legacy_session
        .save("legacy", &legacy_path, false)
        .unwrap();
    let legacy_yaml = fs::read_to_string(&legacy_path).unwrap();
    assert!(legacy_yaml.contains("prompt_date: 2026-12-21"));
    let legacy_without_metadata = legacy_yaml
        .lines()
        .filter(|line| !line.starts_with("prompt_date:"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&legacy_path, legacy_without_metadata).unwrap();

    let loaded = {
        let conversation = legacy_global.conversation.read();
        Session::load(&conversation, "legacy", &legacy_path).unwrap()
    };
    assert_eq!(loaded.prompt_date(), None);
    set_session(&legacy_global, loaded);

    let legacy_first = Input::from_str(&legacy_global, "new first question", None);
    let legacy_first_data = legacy_first
        .prepare_completion_data_with_date(&model, false, "2026-12-21")
        .unwrap();
    assert_eq!(date_lines(&legacy_first_data.messages), frozen_date);
    let legacy_second = Input::from_str(&legacy_global, "new second question", None);
    let legacy_second_data = legacy_second
        .prepare_completion_data_with_date(&model, false, "2026-12-22")
        .unwrap();
    assert_eq!(date_lines(&legacy_second_data.messages), frozen_date);
    assert!(!legacy_second_data.messages.iter().any(|message| {
        message
            .content
            .to_text()
            .contains("Current date: 2026-12-22")
    }));
    assert!(date_lines(&raw_messages(&legacy_global)).is_empty());
    assert_eq!(
        legacy_global
            .conversation
            .read()
            .session
            .as_ref()
            .unwrap()
            .prompt_date()
            .as_deref(),
        Some("2026-12-21")
    );

    // An old first-system date is adopted instead of being replaced by the
    // request date. Request construction must leave that raw legacy message as-is.
    let adopted_path = dir.join("legacy-first-system-date.yaml");
    let adopted_global = make_context();
    let mut adopted_session = {
        let conversation = adopted_global.conversation.read();
        Session::new(&conversation, Some("adopted"))
    };
    adopted_session.messages_mut().push(Message::new(
        MessageRole::System,
        MessageContent::Text(
            "legacy system\n\nCurrent date: 2026-12-21".to_string(),
        ),
    ));
    adopted_session.messages_mut().push(Message::new(
        MessageRole::User,
        MessageContent::Text("old question".to_string()),
    ));
    adopted_session.messages_mut().push(Message::new(
        MessageRole::Assistant,
        MessageContent::Text("old answer".to_string()),
    ));
    adopted_session
        .save("adopted", &adopted_path, false)
        .unwrap();
    assert!(!fs::read_to_string(&adopted_path)
        .unwrap()
        .contains("prompt_date:"));

    let loaded = {
        let conversation = adopted_global.conversation.read();
        Session::load(&conversation, "adopted", &adopted_path).unwrap()
    };
    assert_eq!(loaded.prompt_date(), None);
    set_session(&adopted_global, loaded);
    let raw_before_adoption = serde_yaml_ng::to_string(&raw_messages(&adopted_global)).unwrap();
    let adopted_input = Input::from_str(&adopted_global, "new question", None);
    let adopted_data = adopted_input
        .prepare_completion_data_with_date(&model, false, "2026-12-22")
        .unwrap();
    assert_eq!(date_lines(&adopted_data.messages), frozen_date);
    assert!(!adopted_data.messages.iter().any(|message| {
        message
            .content
            .to_text()
            .contains("Current date: 2026-12-22")
    }));
    assert_eq!(
        serde_yaml_ng::to_string(&raw_messages(&adopted_global)).unwrap(),
        raw_before_adoption
    );
    assert_eq!(
        raw_messages(&adopted_global)[0].content.to_text(),
        "legacy system\n\nCurrent date: 2026-12-21"
    );

    // A provider without system messages receives the prefix, system content,
    // and one frozen date merged into user content. A tool round uses the same
    // frozen date, while raw history and newly saved YAML stay untransformed.
    let merged_path = dir.join("no-system-tool-round.yaml");
    let merged_global = make_context();
    let mut merged_session = {
        let conversation = merged_global.conversation.read();
        Session::new(&conversation, Some("merged"))
    };
    merged_session.messages_mut().push(Message::new(
        MessageRole::System,
        MessageContent::Text("raw system".to_string()),
    ));
    merged_session.messages_mut().push(Message::new(
        MessageRole::User,
        MessageContent::Text("earlier question".to_string()),
    ));
    merged_session.messages_mut().push(Message::new(
        MessageRole::Assistant,
        MessageContent::Text("earlier answer".to_string()),
    ));
    set_session(&merged_global, merged_session);
    let raw_before_merged = serde_yaml_ng::to_string(&raw_messages(&merged_global)).unwrap();

    let mut merged_model = Model::new("openai", "gpt-4o");
    merged_model.data_mut().no_system_message = true;
    merged_model.data_mut().system_prompt_prefix = Some("PROVIDER_PREFIX".to_string());

    let initial_merged_input = Input::from_str(&merged_global, "initial question", None);
    let initial_merged_data = initial_merged_input
        .prepare_completion_data_with_date(&merged_model, false, "2026-12-21")
        .unwrap();
    assert_eq!(date_lines(&initial_merged_data.messages), frozen_date);

    let tool_input = with_tool_round(Input::from_str(&merged_global, "tool question", None));
    let tool_data = tool_input
        .prepare_completion_data_with_date(&merged_model, false, "2026-12-22")
        .unwrap();
    assert_eq!(date_lines(&tool_data.messages), frozen_date);
    assert!(tool_data.messages.iter().all(|message| !message.role.is_system()));
    assert!(tool_data.messages.iter().any(|message| {
        matches!(&message.content, MessageContent::ToolCalls(_))
    }));
    let merged_first_text = tool_data.messages[0].content.to_text();
    assert!(tool_data.messages[0].role.is_user());
    assert!(merged_first_text.contains("raw system"));
    assert!(merged_first_text.contains("earlier question"));
    assert!(merged_first_text.contains("PROVIDER_PREFIX"));
    assert!(!merged_first_text.contains("Current date: 2026-12-22"));

    let raw_after_merged = raw_messages(&merged_global);
    assert_eq!(
        serde_yaml_ng::to_string(&raw_after_merged).unwrap(),
        raw_before_merged
    );
    assert!(date_lines(&raw_after_merged).is_empty());
    assert!(!serde_yaml_ng::to_string(&raw_after_merged)
        .unwrap()
        .contains("PROVIDER_PREFIX"));
    assert_eq!(raw_after_merged[0].content.to_text(), "raw system");
    assert_eq!(raw_after_merged[1].content.to_text(), "earlier question");

    {
        let mut conversation = merged_global.conversation.write();
        conversation
            .session
            .as_mut()
            .unwrap()
            .save("merged", &merged_path, false)
            .unwrap();
    }
    let merged_persisted = fs::read_to_string(&merged_path).unwrap();
    assert!(!merged_persisted.contains("Current date:"));
    assert!(!merged_persisted.contains("PROVIDER_PREFIX"));
    assert_eq!(
        serde_yaml_ng::to_string(&raw_messages(&merged_global)).unwrap(),
        raw_before_merged
    );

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
    let mut session = Session::new(&config, None);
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
    let mut session = Session::new(&config, None);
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
    let mut session2 = Session::new(&config2, None);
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
            sync_on_startup: false,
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
fn code_model_default_uses_the_client_model_reasoning() {
    use crate::config::providers::{ModelData, ProviderEntry};
    use crate::config::settings::{DEFAULT_CODE_MODEL, ModelDefaults, Settings};

    // The pinned CODE/harness default.
    assert_eq!(DEFAULT_CODE_MODEL, "mistral:mistral-large-latest");
    assert_eq!(
        ModelDefaults::default().code.as_deref(),
        Some("mistral:mistral-large-latest")
    );

    // In CODE/dev mode, setup_model keeps the reasoning configured for the selected model.
    let mut large = ModelData::new("mistral-large-latest");
    large.reasoning = Some(json!("low"));
    let mut config = Conversation::from_parts((Settings::default(), ModelDefaults::default()));
    config.settings.providers.write().clients = vec![ProviderEntry::new(
        "mistral",
        vec![ModelData::new("mistral-small-latest"), large],
    )];
    config.working_mode = WorkingMode::Dev;
    config.setup_model().unwrap();
    assert_eq!(config.code_model_id(), "mistral:mistral-large-latest");
    assert_eq!(config.model.id(), "mistral:mistral-large-latest");
    assert_eq!(
        config.current_model().reasoning(),
        Some(&json!("low")),
        "the CODE/harness model must use its clients.yaml reasoning"
    );
}

// OBJ-2: CODE does not invent a reasoning level absent from clients.yaml
#[test]
fn obj_2_code_mode_default_model_reasoning() {
    use crate::chat::conversation::Conversation;
    use crate::config::providers::{ModelData, ProviderEntry};
    use crate::config::settings::{DEFAULT_CODE_MODEL, ModelDefaults, Settings};

    let mut config = Conversation::from_parts((Settings::default(), ModelDefaults::default()));
    config.settings.providers.write().clients = vec![ProviderEntry::new(
        "mistral",
        vec![ModelData::new("mistral-large-latest")],
    )];
    config.working_mode = WorkingMode::Dev;
    // The default code model is pinned, but its reasoning is not.
    assert_eq!(DEFAULT_CODE_MODEL, "mistral:mistral-large-latest");
    config.setup_model().unwrap();
    assert_eq!(config.code_model_id(), "mistral:mistral-large-latest");
    assert_eq!(config.model.id(), "mistral:mistral-large-latest");
    assert_eq!(
        config.current_model().reasoning(),
        None,
        "CODE must not force a reasoning level absent from clients.yaml"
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

#[test]
fn new_sessions_and_mode_switches_apply_per_mode_default_auto_mode() {
    use crate::config::settings::{AutoMode, DefaultAutoMode};

    let mut conv = Conversation::default();
    conv.settings.tui.write().default_auto_mode = DefaultAutoMode {
        chat: AutoMode::Normal,
        code: AutoMode::Test,
    };

    // Temporarily escalate CHAT auto-mode to YesMan; starting a new session resets to CHAT default (Normal).
    conv.settings.set_auto_mode(AutoMode::YesMan);
    conv.use_session(None).unwrap();
    assert_eq!(conv.settings.auto_mode(), AutoMode::Normal);

    // Switching to CODE mode starts with CODE default (Yes Test).
    conv.set_working_mode(WorkingMode::Dev).unwrap();
    assert_eq!(conv.settings.auto_mode(), AutoMode::Test);

    // Escalating inside CODE mode, then returning to CHAT mode applies CHAT default (Normal).
    conv.settings.set_auto_mode(AutoMode::Yolo);
    conv.set_working_mode(WorkingMode::Repl).unwrap();
    assert_eq!(conv.settings.auto_mode(), AutoMode::Normal);

    // Opening a named session also starts with CHAT default.
    conv.settings.set_auto_mode(AutoMode::Test);
    conv.use_session(Some("fresh-session")).unwrap();
    assert_eq!(conv.settings.auto_mode(), AutoMode::Normal);
}
