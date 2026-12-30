use crate::domain::client::Model;
use crate::domain::config::WorkingMode;
use crate::domain::conversation::role::{Role, RoleLike};
use crate::domain::conversation::state_flags::StateFlags;
use crate::infra::chat::{AppContext, Conversation, Input};
use crate::infra::storage::paths;

use serde_json::json;

#[test]
fn prompt_exposes_cache_hit_rate_cached_tokens_and_round_in_chat() {
    let mut config = Conversation::default();
    let mut session = config.new_session(None);
    session.add_usage(100, 80, 10, None);
    session
        .messages_mut()
        .push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::User,
            crate::domain::client::MessageContent::Text("hello".to_string()),
        ));
    session
        .messages_mut()
        .push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::Assistant,
            crate::domain::client::MessageContent::Text("hi".to_string()),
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
    let mut session = config.new_session(None);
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
    let segment: crate::domain::config::settings::StatusSegment =
        serde_json::from_str(r#"{"fields": ["tokens", "cached", "context"]}"#).unwrap();
    config.settings.tui.write().status = vec![segment];
    let status = crate::base::style::strip_ansi(&config.render_status());
    assert_eq!(status, "1.2k tok · 40% cached · 15% context", "{status}");
    config.settings.tui.write().status_separator = "⋅".into();
    let custom = crate::base::style::strip_ansi(&config.render_status());
    assert_eq!(custom, "1.2k tok ⋅ 40% cached ⋅ 15% context", "{custom}");
}

#[test]
fn prompt_chat_consume_percent_ignores_the_totals_and_is_0_without_max() {
    let mut config = Conversation::default();
    let mut session = config.new_session(None);
    session.add_usage(3000, 0, 0, None);
    let mut model = Model::new("test", "test-model");
    model.data_mut().max_input_tokens = Some(2000);
    session.set_model(model);
    session.set_context(Some(500));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("consume_percent").map(|s| s.as_str()), Some("25"));

    let mut config2 = Conversation::default();
    let mut session2 = config2.new_session(None);
    session2.add_usage(3000, 0, 0, None);
    config2.session = Some(session2);
    let vars2 = config2.generate_prompt_context();
    assert_eq!(vars2.get("consume_percent").map(|s| s.as_str()), Some("0"));
}

#[test]
fn prompt_exposes_the_same_variables_in_dev_mode() {
    use crate::domain::conversation::dev_mode::FakeDevMode;
    use crate::domain::conversation::usage::TokenUsage;
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.dev = Some(Box::new(FakeDevMode {
        reasoning: Some(json!("high")),
        usage: TokenUsage {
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
    use crate::domain::config::providers::{ModelData, ProviderEntry};
    use crate::domain::conversation::dev_mode::FakeDevMode;

    let mut config = Conversation::default().with_client_runtime(std::sync::Arc::new(
        crate::infra::client::InfraClientRuntime,
    ));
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
    config.dev = Some(Box::new(
        crate::domain::conversation::dev_mode::FakeDevMode::default(),
    ));
    let rendered = crate::base::style::strip_ansi(&config.render_prompt_left());
    assert!(
        rendered.contains("CODE") && rendered.ends_with("❯ "),
        "the status must show CODE, then the input line: {rendered:?}"
    );
}

#[test]
fn thinking_var_full_flow_session_think_then_render_prompt() {
    let mut config = Conversation::default();
    let mut session = config.new_session(None);
    session
        .messages_mut()
        .push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::User,
            crate::domain::client::MessageContent::Text("hello".to_string()),
        ));
    session
        .messages_mut()
        .push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::Assistant,
            crate::domain::client::MessageContent::Text("<think>xxx</think>answer".to_string()),
        ));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some("xxx"));
    let mut config2 = Conversation::default();
    let mut session2 = config2.new_session(None);
    session2
        .messages_mut()
        .push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::Assistant,
            crate::domain::client::MessageContent::Text("answer".to_string()),
        ));
    config2.session = Some(session2);
    let vars2 = config2.generate_prompt_context();
    assert_eq!(vars2.get("thinking").map(|s| s.as_str()), Some(""));
}

fn config_with_mistral_client(chat_model: &str, model_name: &str) -> Conversation {
    use crate::domain::config::providers::{ModelData, ProviderEntry};

    // Without `models`, `list_models` falls back on a list cached for the whole process.
    let models = vec![
        ModelData::new("mistral-small-latest"),
        ModelData::new("mistral-large-latest"),
    ];
    let mistral_config = ProviderEntry::new("mistral", models);

    let mut config = Conversation::default().with_client_runtime(std::sync::Arc::new(
        crate::infra::client::InfraClientRuntime,
    ));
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
    let agent = Role::parse("default", "You are helpful.");
    config.use_agent_obj(agent).unwrap();
    assert_eq!(config.agent_name(), Some("default"));
    assert!(config.state().contains(StateFlags::AGENT));
    let saved = serde_json::to_string_pretty(config.session.as_ref().unwrap()).unwrap();
    assert!(saved.contains(r#""agent": "default""#), "{saved}");
    config.exit_agent().unwrap();
    assert_eq!(config.agent_name(), None);
}

#[test]
fn test_dev_mode_sessions_are_ram_only() {
    let mut config = Conversation::default().with_session_store(std::sync::Arc::new(
        crate::infra::storage::session::InfraSessionStore,
    ));
    config.working_mode = WorkingMode::Dev;
    {
        let mut cfg = config.clone();
        cfg.session = Some(cfg.new_session(Some("pilot")));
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
    config.session = Some(config.new_session(Some("pilot")));
    assert!(config.save_session(Some("x")).is_err());

    let global = AppContext::new(config.clone());
    crate::infra::chat::maybe_compress_session(global);
}

#[tokio::test]
async fn maybe_compress_session_runs_in_dev_mode_and_respects_agent_threshold() {
    let mut config = Conversation::default().with_session_store(std::sync::Arc::new(
        crate::infra::storage::session::InfraSessionStore,
    ));
    config.working_mode = WorkingMode::Dev;
    // A threshold of 1 guarantees need_compress() is true for any non-empty message,
    // and compress_keep_last = 0 lets automatic compression evict the message.
    config.settings.sessions.write().compress_threshold = 1;
    let mut session = config.new_session(Some("pilot"));
    session
        .messages_mut()
        .push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::User,
            crate::domain::client::MessageContent::Text("hello".to_string()),
        ));
    session.update_tokens();
    assert!(
        session.need_compress(1),
        "fixture: the session must need compression"
    );
    config.session = Some(session);

    // When `compress_keep_last >= messages.len()`, auto-compression must NOT trigger.
    let global = AppContext::new(config);
    crate::infra::chat::maybe_compress_session(global.clone());
    assert!(
        !global
            .conversation
            .read()
            .session
            .as_ref()
            .expect("session must still be present")
            .compressing(),
        "auto-compression must skip when keep_last covers the entire conversation"
    );

    // With `compress_keep_last = 0`, auto-compression triggers in CODE mode too.
    global.settings.sessions.write().compress_keep_last = 0;
    crate::infra::chat::maybe_compress_session(global.clone());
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
    let mut conv = Conversation::default().with_session_store(std::sync::Arc::new(
        crate::infra::storage::session::InfraSessionStore,
    ));
    conv.settings.sessions.write().compress_threshold = 1;
    let role = Role::parse("coder", "+++\ncompress_threshold = 0\n+++\nCode.");
    conv.use_agent_obj(role).unwrap();
    {
        let s = conv.session.as_mut().unwrap();
        s.messages_mut().push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::User,
            crate::domain::client::MessageContent::Text("hello".to_string()),
        ));
        s.update_tokens();
        assert!(
            !s.need_compress(1),
            "agent compress_threshold: 0 must disable compression"
        );
    }
    // Leaving a dirty session asks whether to save it; answer "no" instead of using the terminal.
    crate::domain::ui_port::recorder::record(&["no"], || {
        conv.use_session(None).unwrap();
    });
    {
        let s = conv.session.as_mut().unwrap();
        s.messages_mut().push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::User,
            crate::domain::client::MessageContent::Text("hello".to_string()),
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
    let mut config = Conversation::default().with_client_runtime(std::sync::Arc::new(
        crate::infra::client::InfraClientRuntime,
    ));
    let mut session = config.new_session(None);
    session
        .messages_mut()
        .push(crate::domain::client::Message::new(
            crate::domain::client::MessageRole::User,
            crate::domain::client::MessageContent::Text("hello".to_string()),
        ));
    config.session = Some(session);
    let global = AppContext::new(config);
    global.settings.sessions.write().compress_model =
        Some("unknown-client:unknown-model".to_string());

    let err = crate::infra::chat::compress_session(&global)
        .await
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("Unable to resolve compress model 'unknown-client:unknown-model'"),
        "unexpected error: {msg}"
    );
    assert!(
        !msg.contains("No client runtime configured"),
        "expected model lookup failure, got: {msg}"
    );
}

#[test]
fn test_set_working_mode_resolves_base_model() {
    use crate::domain::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default().with_client_runtime(std::sync::Arc::new(
        crate::infra::client::InfraClientRuntime,
    ));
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
    use crate::domain::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default().with_client_runtime(std::sync::Arc::new(
        crate::infra::client::InfraClientRuntime,
    ));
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
    let mut config = Conversation::default().with_session_store(std::sync::Arc::new(
        crate::infra::storage::session::InfraSessionStore,
    ));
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
        let input = crate::infra::chat::Input::from_str(&global, "hello", None);
        cfg.session
            .as_mut()
            .unwrap()
            .add_message(input.exchange(), "world")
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
#[expect(unsafe_code, reason = "sets test-only PENPEN_SESSIONS_DIR env var")]
fn with_sessions(tag: &str, test: impl FnOnce(&std::path::Path, &mut Conversation)) {
    let base = std::env::temp_dir().join(format!("penpen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let dir = base.join("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: tests run on a single thread.
    unsafe { std::env::set_var("PENPEN_SESSIONS_DIR", &dir) };
    test(
        &dir,
        &mut Conversation::default().with_session_store(std::sync::Arc::new(
            crate::infra::storage::session::InfraSessionStore,
        )),
    );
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
#[expect(unsafe_code, reason = "sets test-only PENPEN_AGENTS_DIR env var")]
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
    let mut config = Conversation::default().with_agent_store(std::sync::Arc::new(
        crate::infra::storage::agents::InfraAgentStore,
    ));
    config
        .use_agent_obj(Role::parse("mine", "Be brief."))
        .unwrap();
    for name in names {
        assert!(config.save_agent(Some(name)).is_err(), "save {name:?}");
        assert!(
            AppContext::new(config.clone()).new_agent(name).is_err(),
            "create {name:?}"
        );
        assert!(config.new_agent_editor(name).is_err(), "edit {name:?}");
    }
    // As given by the file of a session.
    config
        .use_agent_obj(Role::parse("../out", "Be brief."))
        .unwrap();
    assert!(config.save_agent(None).is_err());
    let ctx = AppContext::new(config);
    assert!(ctx.edit_agent().is_err());
    let mut config = ctx.conversation.read().clone();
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
                .add_message(input.exchange(), "world")
                .unwrap();
            config.exit_session().unwrap();
            assert_eq!(config.list_saved_temp_sessions().len(), count);
        }
    });
}

#[test]
fn test_dev_to_chat_exits_session_as_repl() {
    let mut config = Conversation::default().with_session_store(std::sync::Arc::new(
        crate::infra::storage::session::InfraSessionStore,
    ));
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
    let mut config = Conversation::default()
        .with_agent_store(std::sync::Arc::new(
            crate::infra::storage::agents::InfraAgentStore,
        ))
        .with_session_store(std::sync::Arc::new(
            crate::infra::storage::session::InfraSessionStore,
        ));
    config.settings.start.write().session = Some("temp".to_string());
    config.settings.start.write().agent = Some("default".to_string());
    config.working_mode = WorkingMode::Dev;
    {
        let mut cfg = config.clone();
        cfg.session = Some(cfg.new_session(Some("pilot")));
        config = cfg;
    }
    assert!(config.state().contains(StateFlags::SESSION_EMPTY));

    config.set_working_mode(WorkingMode::Repl).unwrap();
    assert!(config.session.is_none(), "the CODE session must be left");
    assert!(config.state().is_empty());

    let ctx = AppContext::new(config);
    ctx.apply_start().unwrap();
    let config = ctx.conversation.read();
    assert!(config.session.is_some());
    assert_eq!(config.session.as_ref().and_then(|s| s.name()), None);
    assert_eq!(
        config.session.as_ref().and_then(|s| s.role_name()),
        Some("default")
    );
}

#[cfg(test)]
mod e2e_tests {

    use crate::infra::chat::AppContext;

    use crate::infra::chat::Conversation;

    use crate::infra::chat::Input;

    #[test]
    fn full_flow_outside_session_shows_thinking_in_prompt() {
        let mut config = Conversation::default();
        config.session = None;
        let global = AppContext::new(config);
        let input = Input::from_str(&global, "question", None);
        {
            let mut cfg = global.conversation.write();
            cfg.before_chat_completion(input.data()).unwrap();
        }
        {
            let mut cfg = global.conversation.write();
            cfg.after_chat_completion(
                input.data(),
                "<think>e2e analysis</think>\n\ne2e answer",
                &[],
            )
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
    use crate::domain::client::{Message, Model};
    use std::env;
    use std::fs;

    let dir = env::temp_dir().join(format!("penpen-date-session-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let session_path = dir.join("long.json");
    let _ = fs::remove_file(&session_path);

    let mut config = Conversation::default()
        .with_client_runtime(std::sync::Arc::new(
            crate::infra::client::InfraClientRuntime,
        ))
        .with_session_store(std::sync::Arc::new(
            crate::infra::storage::session::InfraSessionStore,
        ));
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    {
        use crate::domain::config::providers::{ModelData, ProviderEntry};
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
            let loaded = conversation.load_session("long", &session_path).unwrap();
            conversation.session = Some(loaded);
        } else {
            conversation.session = Some(conversation.new_session(Some("long")));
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
            .add_message(input.exchange(), &format!("answer {turn}"))
            .unwrap();
        crate::infra::storage::session::save_session(session, "long", &session_path, false)
            .unwrap();
    }

    let persisted = fs::read_to_string(&session_path).unwrap();
    assert_eq!(
        persisted.matches("Current date:").count(),
        0,
        "the persisted session must not contain a Current date: line (it is volatile)"
    );

    let conversation = global.conversation.read();
    let loaded = conversation.load_session("long", &session_path).unwrap();
    drop(conversation);
    let global2 = AppContext::new({
        let mut c = Conversation::default();
        c.chat_model = "openai:gpt-4o".to_string();
        c.model = Model::new("openai", "gpt-4o");
        c.session = Some(loaded);
        {
            use crate::domain::config::providers::{ModelData, ProviderEntry};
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
    use crate::domain::client::Message;

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    {
        use crate::domain::config::providers::{ModelData, ProviderEntry};
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }
    let global = AppContext::new(config);
    global.settings.run.write().system_prompt_date = true;
    {
        let mut conversation = global.conversation.write();
        conversation.session = Some(conversation.new_session(Some("midnight")));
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
        serde_json::to_string_pretty(&raw_messages()).unwrap(),
        serde_json::to_string_pretty(&raw_before_first).unwrap()
    );
    assert!(date_lines(&raw_messages()).is_empty());

    {
        let mut conversation = global.conversation.write();
        conversation.before_chat_completion(first.data()).unwrap();
        conversation
            .after_chat_completion(first.data(), "first answer", &[])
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
        serde_json::to_string_pretty(&raw_messages()).unwrap(),
        serde_json::to_string_pretty(&raw_before_second).unwrap()
    );
    assert!(date_lines(&raw_messages()).is_empty());
}

/// `prepare_completion_data` must mask old tool outputs in the copy sent to the
/// model while leaving the persisted session untouched.
#[test]
fn prepare_completion_data_masks_old_tool_outputs_but_not_session() {
    use crate::domain::client::{
        Message, MessageContent, MessageContentToolCalls, MessageRole, ToolCall, ToolResult,
    };
    use serde_json::Value;

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    {
        use crate::domain::config::providers::{ModelData, ProviderEntry};
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }

    let turns = 8;
    let mut session = config.new_session(None);
    for i in 0..turns {
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text(format!("question {i}")),
        ));
        let call = ToolCall::new(format!("tool_{i}"), json!({}), None);
        let tool_calls = MessageContentToolCalls::new(
            vec![ToolResult::new(
                call,
                Value::String(format!("output {i} {}", "x".repeat(120))),
            )],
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
    global.settings.tools.write().tool_output_mask_keep_last = 6;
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

    // Explicitly set keep_last_turns = 6 user turns; the new question is
    // the 9th user message, so the 3 oldest tool outputs (turns 0..2) are masked.
    let masked_count = turns + 1 - 6;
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
                format!("\"output {} {}\"", i, "x".repeat(120)),
                "turn {i} should keep its output"
            );
        }
    }

    // The persisted session must be unchanged.
    let conversation = global.conversation.read();
    let session = conversation.session.as_ref().unwrap();
    let serialized = serde_json::to_string_pretty(session.messages()).unwrap();
    let expected = serde_json::to_string_pretty(&session_before).unwrap();
    assert_eq!(serialized, expected);
}

/// With compressed history, exceeding `max_input_tokens` must warn
/// instead of erroring; without compressed history the bail behavior is unchanged.
#[test]
fn prepare_completion_data_warns_instead_of_bailing_when_compressed_history_exceeds_max() {
    use crate::domain::client::{Message, MessageContent, MessageRole, Model};

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    {
        use crate::domain::config::providers::{ModelData, ProviderEntry};
        config.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }

    // Build a session with a compressed tail: compress() moves the oldest
    // messages into `compressed_messages`, and a summary stands for them.
    let mut session = config.new_session(None);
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
        use crate::domain::config::providers::{ModelData, ProviderEntry};
        config2.settings.providers.write().clients =
            vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    }
    let mut session2 = config2.new_session(None);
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
    use crate::domain::client::{ToolCall, ToolResult};
    let call = ToolCall::new("write_file".into(), json!({"path": "new.txt"}), None);
    let result = ToolResult::new(call, json!({"output": "written: new.txt"}));
    input.with_tool_round(String::new(), vec![result])
}

fn texts_sent(input: &Input) -> Vec<String> {
    let messages = input.build_messages().unwrap();
    let text = |v: &crate::domain::client::Message| match &v.content {
        crate::domain::client::MessageContent::ToolCalls(_) => "<tools>".to_string(),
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
        .after_chat_completion(first.data(), "one", &[])
        .unwrap();
    drop(conversation);

    let second = Input::from_str(&context, "second", None);
    let mut conversation = context.conversation.write();
    conversation.before_chat_completion(second.data()).unwrap();
    conversation.keep_failed_turn(second.data()).unwrap();
    let last = conversation.last_message.clone().unwrap();
    drop(conversation);

    assert_eq!(
        texts_sent(&Input::from_data(&context, last.to_retry_data(), true)),
        ["first", "one", "second"]
    );
}

#[test]
fn a_failed_turn_keeps_what_its_tools_did() {
    use crate::infra::chat::conversation::STOPPED;
    for has_session in [true, false] {
        let mut conversation = Conversation::default();
        if has_session {
            conversation.use_session(None).unwrap();
        }
        let context = AppContext::new(conversation);
        let input = with_tool_round(Input::from_str(&context, "write it", None));
        let mut conversation = context.conversation.write();
        conversation.before_chat_completion(input.data()).unwrap();
        conversation.keep_failed_turn(input.data()).unwrap();
        let last = conversation.last_message.clone().unwrap();
        drop(conversation);

        assert_eq!(
            texts_sent(&Input::from_data(&context, last.to_retry_data(), true)),
            ["write it", "<tools>"]
        );
        if !has_session {
            continue;
        }
        let next = Input::from_str(&context, "next", None);
        assert_eq!(texts_sent(&next), ["write it", "<tools>", STOPPED, "next"]);

        let retried = Input::from_data(&context, last.to_retry_data(), true);
        let mut conversation = context.conversation.write();
        conversation
            .after_chat_completion(retried.data(), "done", &[])
            .unwrap();
        drop(conversation);
        assert_eq!(texts_sent(&next), ["write it", "<tools>", "done", "next"]);
    }
}

fn test_ports() -> crate::infra::chat::ConversationPorts {
    crate::infra::chat::ConversationPorts {
        client_runtime: std::sync::Arc::new(crate::infra::client::InfraClientRuntime),
        agent_store: std::sync::Arc::new(crate::infra::storage::agents::InfraAgentStore),
        session_store: std::sync::Arc::new(crate::infra::storage::session::InfraSessionStore),
        config_store: std::sync::Arc::new(crate::infra::storage::InfraConfigStore),
        tool_store: std::sync::Arc::new(crate::infra::storage::tools::InfraToolStore),
        tool_runtime: std::sync::Arc::new(crate::infra::tools::InfraToolRuntime),
        system_env: std::sync::Arc::new(crate::infra::sys::InfraSystemEnv),
    }
}

#[test]
fn model_default_conversation_pins_mistral_models() {
    use crate::domain::config::settings::{ModelDefaults, Settings};
    let config = Conversation::from_parts(
        (Settings::default(), ModelDefaults::default()),
        test_ports(),
    );
    assert_eq!(config.chat_model, "mistral:mistral-small-latest");
    assert_eq!(
        config.code_model.as_deref(),
        Some("mistral:mistral-large-latest")
    );
}

#[test]
fn model_default_setup_picks_pinned_model_over_first_available() {
    use crate::domain::config::providers::{ModelData, ProviderEntry};
    use crate::domain::config::settings::{ModelDefaults, Settings};
    // No user config: an empty chat model must resolve to the pinned default, not to
    // the first model the provider lists.
    let mut config = Conversation::from_parts(
        (
            Settings::default(),
            ModelDefaults {
                chat: String::new(),
                code: None,
                compress: None,
                sync_on_startup: false,
            },
        ),
        test_ports(),
    );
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
    use crate::domain::config::providers::{ModelData, ProviderEntry};
    use crate::domain::config::settings::{DEFAULT_CODE_MODEL, ModelDefaults, Settings};

    // The pinned CODE/harness default.
    assert_eq!(DEFAULT_CODE_MODEL, "mistral:mistral-large-latest");
    assert_eq!(
        ModelDefaults::default().code.as_deref(),
        Some("mistral:mistral-large-latest")
    );

    // In CODE/dev mode, setup_model keeps the reasoning configured for the selected model.
    let mut large = ModelData::new("mistral-large-latest");
    large.reasoning = Some(json!("low"));
    let mut config = Conversation::from_parts(
        (Settings::default(), ModelDefaults::default()),
        test_ports(),
    );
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
        "the CODE/harness model must use its clients.toml reasoning"
    );
}

// OBJ-2: CODE does not invent a reasoning level absent from clients.toml
#[test]
fn obj_2_code_mode_default_model_reasoning() {
    use crate::domain::config::providers::{ModelData, ProviderEntry};
    use crate::domain::config::settings::{DEFAULT_CODE_MODEL, ModelDefaults, Settings};
    use crate::infra::chat::conversation::Conversation;

    let mut config = Conversation::from_parts(
        (Settings::default(), ModelDefaults::default()),
        test_ports(),
    );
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
        "CODE must not force a reasoning level absent from clients.toml"
    );
}

// OBJ-5: session persistence to local disk only
#[test]
fn obj_5_sessions_dir_is_local() {
    use crate::infra::storage::paths::SESSIONS_DIR_NAME;
    assert_eq!(
        SESSIONS_DIR_NAME, "sessions",
        "OBJ-5: Sessions directory name must be 'sessions'"
    );
}

#[test]
fn new_sessions_and_mode_switches_apply_per_mode_default_auto_mode() {
    use crate::domain::config::settings::{AutoMode, DefaultAutoMode};

    let mut conv = Conversation::default().with_session_store(std::sync::Arc::new(
        crate::infra::storage::session::InfraSessionStore,
    ));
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

#[test]
fn load_session_resolves_model_through_client_runtime() {
    use crate::domain::client::{Client, ClientRuntime};
    use crate::domain::config::settings::{ProviderSettings, Shared};
    use anyhow::Result;
    use std::sync::Arc;

    #[derive(Debug)]
    struct StubRuntime;

    impl ClientRuntime for StubRuntime {
        fn list_models(&self, _config: &ProviderSettings) -> Vec<Model> {
            vec![]
        }

        fn retrieve_model(&self, _config: &ProviderSettings, id: &str) -> Result<Model> {
            assert_eq!(id, "custom:virtual");
            Ok(Model::new("custom", "virtual"))
        }

        fn check_clients(&self, _config: &ProviderSettings) -> Result<()> {
            Ok(())
        }

        fn init_client(
            &self,
            _settings: &Shared<ProviderSettings>,
            _model: Model,
        ) -> Result<Box<dyn Client>> {
            anyhow::bail!("unused in test")
        }

        fn is_debug(&self) -> bool {
            false
        }
    }

    let dir = std::env::temp_dir().join(format!("penpen-load-runtime-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("saved.json");
    std::fs::write(&path, r#"{"model": "custom:virtual", "messages": []}"#).unwrap();

    let conv = Conversation::default()
        .with_client_runtime(Arc::new(StubRuntime))
        .with_session_store(Arc::new(crate::infra::storage::session::InfraSessionStore));
    let session = conv.load_session("saved", &path).unwrap();
    assert_eq!(session.model().id(), "custom:virtual");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn app_context_dispatches_and_forks_with_client_runtime() {
    use crate::domain::client::{Client, ClientRuntime};
    use crate::domain::config::settings::{ProviderSettings, Shared};
    use anyhow::Result;
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct RecordingRuntime {
        retrieved: Mutex<Vec<String>>,
        initialized: Mutex<Vec<String>>,
    }

    impl ClientRuntime for RecordingRuntime {
        fn list_models(&self, _config: &ProviderSettings) -> Vec<Model> {
            vec![]
        }

        fn retrieve_model(&self, _config: &ProviderSettings, id: &str) -> Result<Model> {
            self.retrieved.lock().unwrap().push(id.to_string());
            let (client, name) = id.split_once(':').unwrap_or(("custom", id));
            Ok(Model::new(client, name))
        }

        fn check_clients(&self, _config: &ProviderSettings) -> Result<()> {
            Ok(())
        }

        fn init_client(
            &self,
            _settings: &Shared<ProviderSettings>,
            model: Model,
        ) -> Result<Box<dyn Client>> {
            self.initialized.lock().unwrap().push(model.id());
            anyhow::bail!("stub init_client")
        }

        fn is_debug(&self) -> bool {
            true
        }
    }

    let runtime = Arc::new(RecordingRuntime::default());
    let mut conv = Conversation::default().with_client_runtime(runtime.clone());
    conv.chat_model = "custom:forked".to_string();
    let ctx = AppContext::new(conv);

    let model = ctx.retrieve_model("custom:direct").unwrap();
    assert_eq!(model.id(), "custom:direct");

    let Err(err) = ctx.init_client(model) else {
        panic!("expected error from stub init_client");
    };
    assert_eq!(err.to_string(), "stub init_client");

    let forked = ctx.fork_chat_tab();
    assert!(Arc::ptr_eq(
        &ctx.conversation.read().client_runtime,
        &forked.conversation.read().client_runtime,
    ));
    assert_eq!(forked.conversation.read().model.id(), "custom:forked");
    assert_eq!(
        forked.retrieve_model("custom:from-fork").unwrap().id(),
        "custom:from-fork"
    );

    assert_eq!(
        *runtime.retrieved.lock().unwrap(),
        vec!["custom:direct", "custom:forked", "custom:from-fork"]
    );
    assert_eq!(*runtime.initialized.lock().unwrap(), vec!["custom:direct"]);
    assert!(forked.conversation.read().is_debug());
}

#[test]
fn config_store_paths_and_tool_store_reload_are_used() {
    use crate::domain::client::FunctionDeclaration;
    use crate::domain::config::settings::{ModelDefaults, Settings};
    use crate::domain::config::store::{ConfigStore, StoragePaths};
    use crate::domain::tools::registry::{Functions, Toolkit, Toolkits};
    use crate::domain::tools::store::ToolStore;
    use indexmap::IndexMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    #[derive(Debug)]
    struct StubConfigStore;

    impl ConfigStore for StubConfigStore {
        fn load_settings(&self) -> anyhow::Result<(Settings, ModelDefaults)> {
            Ok((Settings::default(), ModelDefaults::default()))
        }

        fn apply_ui_state(&self, _settings: &Settings) {}

        fn set_default_auto_mode(
            &self,
            _scope: crate::domain::config::store::AutoDefaultScope,
            _mode: Option<crate::domain::config::settings::AutoMode>,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        fn paths(&self) -> StoragePaths {
            StoragePaths {
                config_file: PathBuf::from("/stub/config.toml"),
                clients_file: PathBuf::from("/stub/clients.toml"),
                tools_file: PathBuf::from("/stub/tools.toml"),
                tui_file: PathBuf::from("/stub/tui.toml"),
                code_file: PathBuf::from("/stub/code.toml"),
                available_models_file: PathBuf::from("/stub/available_models.json"),
                env_file: PathBuf::from("/stub/.env"),
                tools_dir: PathBuf::from("/stub/tools"),
                agents_dir: PathBuf::from("/stub/agents"),
                log_path: Some(PathBuf::from("/stub/penpen.log")),
            }
        }
    }

    #[derive(Debug)]
    struct StubToolStore {
        tool_name: Mutex<String>,
    }

    impl ToolStore for StubToolStore {
        fn load_functions(&self) -> anyhow::Result<Functions> {
            let name = self.tool_name.lock().unwrap().clone();
            Ok(Functions::from_declarations(vec![FunctionDeclaration {
                name,
                description: "stub tool".into(),
                parameters: Default::default(),
            }]))
        }

        fn load_toolkits(&self) -> anyhow::Result<Toolkits> {
            let name = self.tool_name.lock().unwrap().clone();
            let mut map = IndexMap::new();
            map.insert(
                "custom".into(),
                Toolkit {
                    description: "custom tools".into(),
                    tools: vec![name],
                },
            );
            Ok(Toolkits::from_map(map))
        }
    }

    let tool_store = Arc::new(StubToolStore {
        tool_name: Mutex::new("alpha".into()),
    });
    let mut conv = Conversation::default()
        .with_config_store(Arc::new(StubConfigStore))
        .with_tool_store(tool_store.clone());
    conv.tool_runtime = Arc::new(crate::infra::tools::InfraToolRuntime);

    let info = conv.sysinfo().unwrap();
    for expected in [
        "/stub/config.toml",
        "/stub/clients.toml",
        "/stub/available_models.json",
        "/stub/.env",
        "/stub/tools",
        "/stub/agents",
        "/stub/penpen.log",
    ] {
        assert!(info.contains(expected), "missing {expected} in:\n{info}");
    }

    conv.load_functions().unwrap();
    {
        let registry = conv.tool_registry.read();
        assert!(registry.functions.contains("alpha"));
        assert!(registry.toolkits.contains_user("custom"));
        assert!(registry.toolkits.get("web").is_some());
    }

    *tool_store.tool_name.lock().unwrap() = "beta".into();
    conv.load_functions().unwrap();
    let registry = conv.tool_registry.read();
    assert!(!registry.functions.contains("alpha"));
    assert!(registry.functions.contains("beta"));
    assert!(registry.toolkits.contains_tool("beta"));
}

#[test]
fn app_context_set_model_releases_conversation_lock() {
    use crate::domain::client::{Client, ClientRuntime};
    use crate::domain::config::settings::{ProviderSettings, Shared};
    use anyhow::Result;
    use std::sync::Arc;

    #[derive(Debug)]
    struct LockCheckingRuntime {
        conversation: Shared<Conversation>,
    }

    impl ClientRuntime for LockCheckingRuntime {
        fn list_models(&self, _config: &ProviderSettings) -> Vec<Model> {
            vec![]
        }

        fn retrieve_model(&self, _config: &ProviderSettings, id: &str) -> Result<Model> {
            let _guard = self
                .conversation
                .try_write()
                .expect("conversation lock must not be held during retrieve_model");
            let (client, name) = id.split_once(':').unwrap_or(("custom", id));
            Ok(Model::new(client, name))
        }

        fn check_clients(&self, _config: &ProviderSettings) -> Result<()> {
            Ok(())
        }

        fn init_client(
            &self,
            _settings: &Shared<ProviderSettings>,
            _model: Model,
        ) -> Result<Box<dyn Client>> {
            anyhow::bail!("unused")
        }

        fn is_debug(&self) -> bool {
            false
        }
    }

    let ctx = AppContext::default();
    let runtime = Arc::new(LockCheckingRuntime {
        conversation: ctx.conversation.clone(),
    });
    ctx.conversation.write().client_runtime = runtime;

    ctx.set_model("custom:next").unwrap();
    assert_eq!(ctx.conversation.read().current_model().id(), "custom:next");
}

#[test]
fn app_context_apply_start_agent_releases_lock_and_retries() {
    use crate::domain::config::settings::Shared;
    use crate::domain::conversation::agents::AgentStore;
    use anyhow::Result;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct MutatingAgentStore {
        conversation: Shared<Conversation>,
        calls: AtomicUsize,
    }

    impl AgentStore for MutatingAgentStore {
        fn list_agents(&self) -> Vec<String> {
            vec!["starter".into()]
        }

        fn list_user_agents(&self) -> Vec<String> {
            Vec::new()
        }

        fn agent_text(&self, name: &str) -> Option<String> {
            if name != "starter" {
                return None;
            }
            let call = self.calls.fetch_add(1, Ordering::Relaxed);
            let mut conv = self
                .conversation
                .try_write()
                .expect("conversation lock must not be held during AgentStore::agent_text");
            if call == 0 {
                let mut updated = conv.current_model();
                updated.data_mut().reasoning = Some(serde_json::json!("high"));
                match conv.session.as_mut() {
                    Some(session) => session.set_model(updated),
                    None => conv.model = updated,
                }
            }
            Some("Start prompt.".into())
        }

        fn agent_file(&self, name: &str) -> PathBuf {
            PathBuf::from(format!("{name}.md"))
        }

        fn seed_user_agent_if_built_in(&self, name: &str) -> Result<PathBuf> {
            Ok(self.agent_file(name))
        }
    }

    let ctx = AppContext::default();
    let store = Arc::new(MutatingAgentStore {
        conversation: ctx.conversation.clone(),
        calls: AtomicUsize::new(0),
    });
    ctx.conversation.write().agent_store = store.clone();
    ctx.settings.start.write().agent = Some("starter".into());

    ctx.apply_start_agent().unwrap();
    assert_eq!(store.calls.load(Ordering::Relaxed), 2);
    let conv = ctx.conversation.read();
    assert_eq!(conv.agent_name(), Some("starter"));
    assert_eq!(
        conv.current_model().reasoning(),
        Some(&serde_json::json!("high"))
    );
}

#[test]
fn app_context_set_model_rejects_stale_mode_change() {
    use crate::domain::client::{Client, ClientRuntime};
    use crate::domain::config::settings::{ProviderSettings, Shared};
    use anyhow::Result;
    use std::sync::Arc;

    #[derive(Debug)]
    struct ModeFlippingRuntime {
        conversation: Shared<Conversation>,
    }

    impl ClientRuntime for ModeFlippingRuntime {
        fn list_models(&self, _config: &ProviderSettings) -> Vec<Model> {
            vec![]
        }

        fn retrieve_model(&self, _config: &ProviderSettings, id: &str) -> Result<Model> {
            let mut conv = self
                .conversation
                .try_write()
                .expect("conversation lock must not be held during retrieve_model");
            conv.working_mode = WorkingMode::Dev;
            conv.code_model = Some("custom:code".into());
            let (client, name) = id.split_once(':').unwrap_or(("custom", id));
            Ok(Model::new(client, name))
        }

        fn check_clients(&self, _config: &ProviderSettings) -> Result<()> {
            Ok(())
        }

        fn init_client(
            &self,
            _settings: &Shared<ProviderSettings>,
            _model: Model,
        ) -> Result<Box<dyn Client>> {
            anyhow::bail!("unused")
        }

        fn is_debug(&self) -> bool {
            false
        }
    }

    let ctx = AppContext::default();
    let runtime = Arc::new(ModeFlippingRuntime {
        conversation: ctx.conversation.clone(),
    });
    ctx.conversation.write().client_runtime = runtime;

    let err = ctx.set_model("custom:chat").unwrap_err();
    assert!(err.to_string().contains("Conversation changed"));
    assert_eq!(
        ctx.conversation.read().code_model.as_deref(),
        Some("custom:code")
    );
}

#[test]
fn app_context_apply_start_agent_ignores_load_error_if_ineligible() {
    use crate::domain::config::settings::Shared;
    use crate::domain::conversation::agents::AgentStore;
    use anyhow::Result;
    use std::path::PathBuf;
    use std::sync::Arc;

    #[derive(Debug)]
    struct ClaimingMissingAgentStore {
        conversation: Shared<Conversation>,
    }

    impl AgentStore for ClaimingMissingAgentStore {
        fn list_agents(&self) -> Vec<String> {
            Vec::new()
        }

        fn list_user_agents(&self) -> Vec<String> {
            Vec::new()
        }

        fn agent_text(&self, _name: &str) -> Option<String> {
            let mut conv = self
                .conversation
                .try_write()
                .expect("conversation lock must not be held during AgentStore::agent_text");
            conv.use_agent_obj(Role::parse("chosen", "Chosen prompt."))
                .unwrap();
            None
        }

        fn agent_file(&self, name: &str) -> PathBuf {
            PathBuf::from(format!("{name}.md"))
        }

        fn seed_user_agent_if_built_in(&self, name: &str) -> Result<PathBuf> {
            Ok(self.agent_file(name))
        }
    }

    let ctx = AppContext::default();
    let store = Arc::new(ClaimingMissingAgentStore {
        conversation: ctx.conversation.clone(),
    });
    ctx.conversation.write().agent_store = store;
    ctx.settings.start.write().agent = Some("missing".into());

    ctx.apply_start_agent().unwrap();
    assert_eq!(ctx.conversation.read().agent_name(), Some("chosen"));
}

#[test]
fn app_context_set_working_mode_releases_conversation_lock() {
    use crate::domain::client::{Client, ClientRuntime};
    use crate::domain::config::settings::{ProviderSettings, Shared};
    use anyhow::Result;
    use std::sync::Arc;

    #[derive(Debug)]
    struct LockCheckingRuntime {
        conversation: Shared<Conversation>,
    }

    impl ClientRuntime for LockCheckingRuntime {
        fn list_models(&self, _config: &ProviderSettings) -> Vec<Model> {
            vec![]
        }

        fn retrieve_model(&self, _config: &ProviderSettings, id: &str) -> Result<Model> {
            let _guard = self
                .conversation
                .try_write()
                .expect("conversation lock must not be held during retrieve_model");
            let (client, name) = id.split_once(':').unwrap_or(("custom", id));
            Ok(Model::new(client, name))
        }

        fn check_clients(&self, _config: &ProviderSettings) -> Result<()> {
            Ok(())
        }

        fn init_client(
            &self,
            _settings: &Shared<ProviderSettings>,
            _model: Model,
        ) -> Result<Box<dyn Client>> {
            anyhow::bail!("unused")
        }

        fn is_debug(&self) -> bool {
            false
        }
    }

    let ctx = AppContext::default();
    let runtime = Arc::new(LockCheckingRuntime {
        conversation: ctx.conversation.clone(),
    });
    {
        let mut conv = ctx.conversation.write();
        conv.client_runtime = runtime;
        conv.chat_model = "custom:chat".into();
        conv.code_model = Some("custom:code".into());
        conv.model = Model::new("custom", "chat");
    }

    ctx.set_working_mode(WorkingMode::Dev).unwrap();
    assert_eq!(ctx.conversation.read().current_model().id(), "custom:code");
    ctx.set_working_mode(WorkingMode::Repl).unwrap();
    assert_eq!(ctx.conversation.read().current_model().id(), "custom:chat");
}

#[test]
fn app_context_use_session_and_apply_start_release_lock_for_existing_session() {
    use crate::domain::client::{Client, ClientRuntime};
    use crate::domain::config::settings::{ProviderSettings, Shared};
    use crate::domain::conversation::agents::AgentStore;
    use anyhow::Result;
    use std::path::PathBuf;
    use std::sync::Arc;

    #[derive(Debug)]
    struct LockCheckingRuntime {
        conversation: Shared<Conversation>,
    }

    impl ClientRuntime for LockCheckingRuntime {
        fn list_models(&self, _config: &ProviderSettings) -> Vec<Model> {
            vec![]
        }

        fn retrieve_model(&self, _config: &ProviderSettings, id: &str) -> Result<Model> {
            let _guard = self
                .conversation
                .try_write()
                .expect("conversation lock must not be held during retrieve_model");
            let (client, name) = id.split_once(':').unwrap_or(("custom", id));
            Ok(Model::new(client, name))
        }

        fn check_clients(&self, _config: &ProviderSettings) -> Result<()> {
            Ok(())
        }

        fn init_client(
            &self,
            _settings: &Shared<ProviderSettings>,
            _model: Model,
        ) -> Result<Box<dyn Client>> {
            anyhow::bail!("unused")
        }

        fn is_debug(&self) -> bool {
            false
        }
    }

    #[derive(Debug)]
    struct LockCheckingAgentStore {
        conversation: Shared<Conversation>,
    }

    impl AgentStore for LockCheckingAgentStore {
        fn list_agents(&self) -> Vec<String> {
            vec!["saved-agent".into()]
        }

        fn list_user_agents(&self) -> Vec<String> {
            Vec::new()
        }

        fn agent_text(&self, name: &str) -> Option<String> {
            let _guard = self
                .conversation
                .try_write()
                .expect("conversation lock must not be held during AgentStore::agent_text");
            (name == "saved-agent").then(|| "Saved prompt.".into())
        }

        fn agent_file(&self, name: &str) -> PathBuf {
            PathBuf::from(format!("{name}.md"))
        }

        fn seed_user_agent_if_built_in(&self, name: &str) -> Result<PathBuf> {
            Ok(self.agent_file(name))
        }
    }

    with_sessions("apply-start-unlocked", |dir, conv| {
        let path = dir.join("saved.json");
        std::fs::write(
            &path,
            r#"{"model": "custom:saved", "role_name": "saved-agent", "messages": []}"#,
        )
        .unwrap();
        conv.working_mode = WorkingMode::Repl;
        let ctx = AppContext::new(conv.clone());
        let runtime = Arc::new(LockCheckingRuntime {
            conversation: ctx.conversation.clone(),
        });
        let agent_store = Arc::new(LockCheckingAgentStore {
            conversation: ctx.conversation.clone(),
        });
        {
            let mut conv = ctx.conversation.write();
            conv.client_runtime = runtime;
            conv.agent_store = agent_store;
        }
        ctx.settings.start.write().session = Some("saved".into());

        ctx.apply_start().unwrap();
        let conv = ctx.conversation.read();
        assert_eq!(conv.session.as_ref().and_then(|s| s.name()), Some("saved"));
        assert_eq!(conv.current_model().id(), "custom:saved");
    });
}

#[test]
fn config_store_omits_log_path_when_none() {
    use crate::domain::config::settings::{ModelDefaults, Settings};
    use crate::domain::config::store::{AutoDefaultScope, ConfigStore, StoragePaths};
    use std::path::PathBuf;
    use std::sync::Arc;

    #[derive(Debug)]
    struct NoLogConfigStore;

    impl ConfigStore for NoLogConfigStore {
        fn load_settings(&self) -> anyhow::Result<(Settings, ModelDefaults)> {
            Ok((Settings::default(), ModelDefaults::default()))
        }

        fn apply_ui_state(&self, _settings: &Settings) {}

        fn set_default_auto_mode(
            &self,
            _scope: AutoDefaultScope,
            _mode: Option<crate::domain::config::settings::AutoMode>,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        fn paths(&self) -> StoragePaths {
            StoragePaths {
                config_file: PathBuf::from("/stub/config.toml"),
                clients_file: PathBuf::from("/stub/clients.toml"),
                tools_file: PathBuf::from("/stub/tools.toml"),
                tui_file: PathBuf::from("/stub/tui.toml"),
                code_file: PathBuf::from("/stub/code.toml"),
                available_models_file: PathBuf::from("/stub/available_models.json"),
                env_file: PathBuf::from("/stub/.env"),
                tools_dir: PathBuf::from("/stub/tools"),
                agents_dir: PathBuf::from("/stub/agents"),
                log_path: None,
            }
        }
    }

    let conv = Conversation::default().with_config_store(Arc::new(NoLogConfigStore));
    let info = conv.sysinfo().unwrap();
    assert!(
        info.contains("/stub/config.toml"),
        "missing config_file:\n{info}"
    );
    assert!(
        !info.contains("log_path"),
        "unexpected log_path in:\n{info}"
    );
}

#[test]
fn conversation_init_calls_apply_ui_state_and_honors_info_flag() {
    use crate::domain::client::{Client, ClientRuntime};
    use crate::domain::config::WorkingMode;
    use crate::domain::config::settings::{ModelDefaults, ProviderSettings, Settings, Shared};
    use crate::domain::config::store::{AutoDefaultScope, ConfigStore, StoragePaths};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct OrderLog {
        events: Mutex<Vec<&'static str>>,
    }

    #[derive(Debug)]
    struct RecordingConfigStore {
        log: Arc<OrderLog>,
    }

    impl ConfigStore for RecordingConfigStore {
        fn load_settings(&self) -> anyhow::Result<(Settings, ModelDefaults)> {
            Ok((Settings::default(), ModelDefaults::default()))
        }

        fn apply_ui_state(&self, _settings: &Settings) {
            self.log.events.lock().unwrap().push("apply_ui_state");
        }

        fn set_default_auto_mode(
            &self,
            _scope: AutoDefaultScope,
            _mode: Option<crate::domain::config::settings::AutoMode>,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        fn paths(&self) -> StoragePaths {
            StoragePaths {
                config_file: PathBuf::from("/stub/config.toml"),
                clients_file: PathBuf::from("/stub/clients.toml"),
                tools_file: PathBuf::from("/stub/tools.toml"),
                tui_file: PathBuf::from("/stub/tui.toml"),
                code_file: PathBuf::from("/stub/code.toml"),
                available_models_file: PathBuf::from("/stub/available_models.json"),
                env_file: PathBuf::from("/stub/.env"),
                tools_dir: PathBuf::from("/stub/tools"),
                agents_dir: PathBuf::from("/stub/agents"),
                log_path: None,
            }
        }
    }

    #[derive(Debug)]
    struct FailingModelRuntime {
        log: Arc<OrderLog>,
    }

    impl ClientRuntime for FailingModelRuntime {
        fn list_models(&self, _config: &ProviderSettings) -> Vec<Model> {
            vec![]
        }

        fn retrieve_model(&self, _config: &ProviderSettings, _id: &str) -> anyhow::Result<Model> {
            anyhow::bail!("model unavailable")
        }

        fn check_clients(&self, _config: &ProviderSettings) -> anyhow::Result<()> {
            self.log.events.lock().unwrap().push("check_clients");
            Ok(())
        }

        fn init_client(
            &self,
            _settings: &Shared<ProviderSettings>,
            _model: Model,
        ) -> anyhow::Result<Box<dyn Client>> {
            anyhow::bail!("stub init_client")
        }

        fn is_debug(&self) -> bool {
            false
        }
    }

    let make_ports = |log: Arc<OrderLog>| {
        let base = Conversation::default();
        super::ConversationPorts {
            client_runtime: Arc::new(FailingModelRuntime { log: log.clone() }),
            agent_store: base.agent_store,
            session_store: base.session_store,
            config_store: Arc::new(RecordingConfigStore { log }),
            tool_store: base.tool_store,
            tool_runtime: base.tool_runtime,
            system_env: base.system_env,
        }
    };

    let info_log = Arc::new(OrderLog::default());
    let init_info = Conversation::init(WorkingMode::Repl, true, make_ports(info_log.clone()))
        .expect("info_flag should tolerate setup_model failure");
    assert!(init_info.info_flag);
    assert!(init_info.session.is_some());
    assert_eq!(
        *info_log.events.lock().unwrap(),
        vec!["apply_ui_state", "check_clients"]
    );

    let normal_log = Arc::new(OrderLog::default());
    let err = Conversation::init(WorkingMode::Repl, false, make_ports(normal_log.clone()))
        .expect_err("non-info init should fail when setup_model fails");
    assert!(err.to_string().contains("model unavailable"), "{err}");
    assert_eq!(
        *normal_log.events.lock().unwrap(),
        vec!["apply_ui_state", "check_clients"]
    );
}

#[test]
fn conversation_clone_and_fork_propagate_all_ports() {
    use crate::domain::conversation::activity::{ActivityEvent, ActivityLog};
    use crate::domain::conversation::attachments::AttachmentLoader;
    use std::sync::Arc;

    #[derive(Debug)]
    struct StubActivityLog;

    impl ActivityLog for StubActivityLog {
        fn record(&self, _event: ActivityEvent<'_>) {}
    }

    #[derive(Debug)]
    struct StubAttachmentLoader;

    #[async_trait::async_trait]
    impl AttachmentLoader for StubAttachmentLoader {
        async fn load(
            &self,
            _loaders: &std::collections::HashMap<String, String>,
            _last_reply: Option<String>,
            _sources: Vec<String>,
        ) -> anyhow::Result<crate::domain::conversation::attachments::Attachments> {
            anyhow::bail!("stub loader")
        }
    }

    let base = Conversation::default();
    let cloned = base.clone();
    assert!(Arc::ptr_eq(&base.client_runtime, &cloned.client_runtime));
    assert!(Arc::ptr_eq(&base.agent_store, &cloned.agent_store));
    assert!(Arc::ptr_eq(&base.session_store, &cloned.session_store));
    assert!(Arc::ptr_eq(&base.config_store, &cloned.config_store));
    assert!(Arc::ptr_eq(&base.tool_store, &cloned.tool_store));
    assert!(Arc::ptr_eq(&base.tool_runtime, &cloned.tool_runtime));
    assert!(Arc::ptr_eq(&base.system_env, &cloned.system_env));

    let activity_log: Arc<dyn ActivityLog> = Arc::new(StubActivityLog);
    let attachment_loader: Arc<dyn AttachmentLoader> = Arc::new(StubAttachmentLoader);
    let ctx = AppContext::new(base)
        .with_activity_log(activity_log.clone())
        .with_attachment_loader(attachment_loader.clone());
    let forked = ctx.fork_chat_tab();
    let src = ctx.conversation.read();
    let dst = forked.conversation.read();
    assert!(Arc::ptr_eq(&src.client_runtime, &dst.client_runtime));
    assert!(Arc::ptr_eq(&src.agent_store, &dst.agent_store));
    assert!(Arc::ptr_eq(&src.session_store, &dst.session_store));
    assert!(Arc::ptr_eq(&src.config_store, &dst.config_store));
    assert!(Arc::ptr_eq(&src.tool_store, &dst.tool_store));
    assert!(Arc::ptr_eq(&src.tool_runtime, &dst.tool_runtime));
    assert!(Arc::ptr_eq(&src.system_env, &dst.system_env));
    assert!(Arc::ptr_eq(
        forked.activity_log.as_ref().unwrap(),
        &activity_log
    ));
    assert!(Arc::ptr_eq(
        forked.attachment_loader.as_ref().unwrap(),
        &attachment_loader
    ));
}
