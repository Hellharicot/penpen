use super::clients::{ClientsFile, provider_setting};
use super::file::ConfigFile;
use crate::domain::config::providers::ProviderEntry;
use crate::domain::config::settings::{
    DEFAULT_CHAT_MODEL, DEFAULT_CODE_MODEL, ModelDefaults, SearchProvider, Settings,
};

const EXAMPLE: &str = include_str!("../../../config.example.yaml");
const CLIENTS_EXAMPLE: &str = include_str!("../../../clients.example.yaml");

fn load(config: &str) -> (Settings, ModelDefaults) {
    let file = ConfigFile::parse(config).unwrap();
    file.into_parts(ClientsFile::default())
}

/// Every setting must reach its part.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn groups_are_distributed_to_their_parts() {
    let (settings, models) = load(
        r#"
models: { chat: a:chat, code: a:code, compress: a:mini }
start: { session: temp, agent: short }
tui:
  keybindings: vi
  editor: vim
  status:
    - { fields: [penpen, mode], background: '#b4befe', text: black }
    - fields: [model, cost]
  status_separator: '⋅'
  highlight: false
  show_thinking: false
  show_tools: false
  default_auto_mode: { chat: normal, code: test }
  wrap: "80"
  wrap_code: true
colors: { reply: { list_marker: '#7aa2f7' } }
tools: { enabled: false, use: fs, max_output_chars: 8, keep_last_turns: 3 }
history:
  save_session: true
  compress_threshold: 123
  compress_keep_last: 3
  compress_merge: false
  summarize_agent: sum
  merge_agent: merge
files:
  loaders: { pdf: mine $1 }
chat:
  activity_log: false
code:
  read_commands: [jq]
  test_commands: [cargo test]
  oracle_timeout_secs: 7
  language_servers:
    - command: rust-analyzer
      languages: { rs: rust }
  language_server_timeout_secs: 5
  max_rounds_before_nudge: 3
  activity_log: false
  activity_log_max_lines: 11
requests: { stream: false, date: false, user_agent: agent/1 }
"#,
    );
    assert_eq!(models.chat, "a:chat");
    assert_eq!(models.code.as_deref(), Some("a:code"));

    let start = settings.start.read();
    assert_eq!(start.session.as_deref(), Some("temp"));
    assert_eq!(start.agent.as_deref(), Some("short"));

    let tui = settings.tui.read();
    assert_eq!(tui.keybindings, "vi");
    assert_eq!(tui.editor.as_deref(), Some("vim"));
    assert_eq!(tui.status.len(), 2);
    assert_eq!(tui.status_separator, "⋅");
    assert_eq!(tui.status[0].fields, ["penpen", "mode"]);
    assert_eq!(
        tui.status[0].background(),
        Some(crate::base::style::Color::Rgb(0xb4, 0xbe, 0xfe))
    );
    assert_eq!(tui.status[1].background(), None);

    assert_eq!(
        tui.default_auto_mode,
        crate::domain::config::settings::DefaultAutoMode {
            chat: crate::domain::config::settings::AutoMode::Normal,
            code: crate::domain::config::settings::AutoMode::Test,
        }
    );

    let display = settings.display.read();
    assert!(
        !display.highlight && !display.show_thinking && !display.show_tools && display.wrap_code
    );
    let accent = display.palette.color(crate::base::style::Role::ListMarker);
    assert_eq!(accent, crate::base::style::Color::Rgb(0x7a, 0xa2, 0xf7));
    assert_eq!(display.wrap.as_deref(), Some("80"));

    let tools = settings.tools.read();
    assert!(!tools.function_calling);
    assert_eq!(tools.use_tools.as_deref(), Some("fs"));
    assert_eq!(tools.max_tool_output_chars, 8);
    assert_eq!(tools.tool_output_mask_keep_last, 3);

    let sessions = settings.sessions.read();
    assert!(!sessions.compress_merge);
    assert_eq!(sessions.save_session, Some(true));
    assert_eq!(sessions.compress_threshold, 123);
    assert_eq!(sessions.compress_keep_last, 3);
    assert_eq!(sessions.compress_model.as_deref(), Some("a:mini"));
    assert_eq!(sessions.summarize_agent.as_deref(), Some("sum"));
    assert_eq!(sessions.merge_agent.as_deref(), Some("merge"));

    let files = settings.files.read();
    assert_eq!(files.loaders["pdf"], "mine $1");
    assert!(files.loaders.contains_key("docx"), "built in");

    assert!(!settings.chat.read().activity_log);

    let code = settings.harness.read();
    assert_eq!(code.read_commands, ["jq"]);
    assert_eq!(code.test_commands, ["cargo test"]);
    assert_eq!(code.oracle_timeout_secs, 7);
    assert_eq!(code.language_servers[0].command, "rust-analyzer");
    assert_eq!(code.language_server_timeout_secs, 5);
    assert_eq!(
        (code.max_rounds_before_nudge, code.activity_log),
        (3, false)
    );
    assert_eq!(code.activity_log_max_lines, 11);

    let run = settings.run.read();
    assert!(!run.stream && !run.system_prompt_date);
    let providers = settings.providers.read();
    assert_eq!(providers.user_agent.as_deref(), Some("agent/1"));
}

#[test]
fn unknown_settings_are_errors_that_say_where() {
    for (config, name) in [
        ("chat_model: a:b\n", "chat_model"),
        ("models: { chat: a:b }\nclients: []\n", "clients"),
        ("tui:\n  light_theme: false\n", "light_theme"),
        ("repl:\n  keybindings: vi\n", "repl"),
        ("tools:\n  keep: 3\n", "keep"),
    ] {
        let error = format!("{:#}", ConfigFile::parse(config).unwrap_err());
        assert!(error.contains(name) && error.contains("line"), "{error}");
    }
    for config in [
        "",
        "# nothing\n",
        "tools:\n",
        "tools:\n  # use: fs\nhistory:\n",
    ] {
        ConfigFile::parse(config).unwrap();
    }
}

#[test]
fn code_agent_settings_are_strict_and_nullable_fields_inherit() {
    use crate::domain::config::settings::AgentSettings;

    let (settings, _) = load(
        r#"
history:
  compress_threshold: 32000
  compress_keep_last: 6
  compress_merge: true
code:
  max_rounds_before_nudge: 12
  agents:
    PenCare:
      model: a:review
      reasoning: { effort: high }
      temperature: 0.25
      top_p: 0.75
      compress_threshold: 0
      compress_keep_last: 2
      compress_merge: false
      max_rounds_before_nudge: 5
    PenSpecs:
      model: null
      reasoning: null
      temperature: null
      top_p: null
      compress_threshold: null
      compress_keep_last: null
      compress_merge: null
      max_rounds_before_nudge: null
"#,
    );
    let code = settings.harness.read();
    let reviewer = &code.agents["PenCare"];
    assert_eq!(reviewer.model.as_deref(), Some("a:review"));
    assert_eq!(
        reviewer.reasoning,
        Some(serde_json::json!({ "effort": "high" }))
    );
    assert_eq!(reviewer.temperature, Some(0.25));
    assert_eq!(reviewer.top_p, Some(0.75));
    assert_eq!(reviewer.compress_threshold, Some(0));
    assert_eq!(reviewer.compress_keep_last, Some(2));
    assert_eq!(reviewer.compress_merge, Some(false));
    assert_eq!(reviewer.max_rounds_before_nudge, Some(5));
    assert_eq!(code.max_rounds_before_nudge_for("PenCare"), 5);
    assert_eq!(code.max_rounds_before_nudge_for("PenSpecs"), 12);
    assert_eq!(code.max_rounds_before_nudge_for("PenDev"), 12);
    assert_eq!(code.agents["PenSpecs"], AgentSettings::default());
    drop(code);

    let rev_comp = settings.compression_for_code_agent("PenCare");
    assert_eq!(
        (rev_comp.threshold, rev_comp.keep_last, rev_comp.merge),
        (0, 2, false)
    );
    let spec_comp = settings.compression_for_code_agent("PenSpecs");
    assert_eq!(
        (spec_comp.threshold, spec_comp.keep_last, spec_comp.merge),
        (32000, 6, true)
    );
    let dev_comp = settings.compression_for_code_agent("PenDev");
    assert_eq!(
        (dev_comp.threshold, dev_comp.keep_last, dev_comp.merge),
        (32000, 6, true)
    );

    for (config, expected) in [
        ("code:\n  agents:\n    unknown: {}\n", "unknown"),
        ("code:\n  agents:\n    _reviewer: {}\n", "_reviewer"),
        (
            "code:\n  agents:\n    PenCare:\n      prompt: nope\n",
            "prompt",
        ),
        (
            "code:\n  agents:\n    PenCare:\n      temperature: hot\n",
            "temperature",
        ),
    ] {
        let error = format!("{:#}", ConfigFile::parse(config).unwrap_err());
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
#[expect(
    unsafe_code,
    reason = "sets test-only env var for config precedence check"
)]
fn environment_variables_win_over_the_file() {
    let with = |name: &str, value: &str, config: &str| {
        unsafe { std::env::set_var(name, value) };
        let result = ConfigFile::parse(config);
        unsafe { std::env::remove_var(name) };
        result.map(|v| v.into_parts(ClientsFile::default()))
    };
    let (settings, models) = with("PENPEN_MODELS_CHAT", "b:c", "models: { code: a:b }").unwrap();
    assert_eq!(models.chat, "b:c");
    assert_eq!(models.code.as_deref(), Some("a:b"), "the rest stays");
    assert_eq!(settings.sessions.read().compress_keep_last, 6);
    let (settings, _) = with("PENPEN_HISTORY_COMPRESS_KEEP_LAST", "8", "history:\n").unwrap();
    assert_eq!(settings.sessions.read().compress_keep_last, 8);
    assert!(with("PENPEN_HISTORY_NOPE", "8", "").is_err());
    with("PENPEN_TOOLS_DIR", "/tmp", "").unwrap();
    let (settings, models) = with("PENPEN_MODELS_SYNC_ON_STARTUP", "true", "").unwrap();
    assert!(models.sync_on_startup && settings.run.read().sync_on_startup);
    assert!(!load("").1.sync_on_startup, "off by default");
    let (_, models) = load("models: { sync_on_startup: true }\n");
    assert!(models.sync_on_startup);
}

#[test]
fn activity_logs_are_opt_in() {
    for (config, chat_expected, code_expected) in [
        ("", false, false),
        ("chat:\n  activity_log: true\n", true, false),
        ("code:\n  activity_log: true\n", false, true),
        (
            "chat:\n  activity_log: true\ncode:\n  activity_log: true\n",
            true,
            true,
        ),
    ] {
        let (settings, _) = load(config);
        assert_eq!(settings.chat.read().activity_log, chat_expected, "{config}");
        assert_eq!(
            settings.harness.read().activity_log,
            code_expected,
            "{config}"
        );
    }
}

/// The examples show the default of each setting: they must stay valid and match the defaults.
#[test]
fn examples_are_valid() {
    let example = load(EXAMPLE);
    let default = load("");
    let text = |settings: &Settings| {
        let settings = settings.clone();
        // In no given order.
        let loaders = std::mem::take(&mut settings.files.write().loaders);
        assert_eq!(loaders.len(), 2);
        format!("{settings:?}")
    };
    assert_eq!(text(&example.0), text(&default.0));
    let (entries, _) = ClientsFile::parse(CLIENTS_EXAMPLE).unwrap().entries();
    assert!(entries.len() > 3);
}

fn provider_entry(yaml: &str) -> ProviderEntry {
    serde_yaml_ng::from_str(yaml).unwrap()
}

#[test]
fn provider_entry_separates_shared_fields_from_settings() {
    let entry = provider_entry(
        "type: mistral\nname: mine\napi_key: 123\nregion: null\nextra:\n  connect_timeout: 3\nextensions:\n  safe_prompt: true\n",
    );
    assert_eq!((entry.kind.as_str(), entry.name()), ("mistral", "mine"));
    assert_eq!(provider_setting(&entry, "api_key").as_deref(), Some("123"));
    assert_eq!(provider_setting(&entry, "region"), None);
    assert_eq!(entry.extra.connect_timeout, Some(3));
    assert_eq!(entry.extensions["safe_prompt"], true);
}

#[test]
#[expect(
    unsafe_code,
    reason = "sets test-only env var for provider precedence check"
)]
fn environment_wins_over_the_provider_entry() {
    let entry = provider_entry("type: openai\nname: env-test\napi_key: file\n");
    unsafe { std::env::set_var("ENV_TEST_API_KEY", "env") };
    let value = provider_setting(&entry, "api_key");
    unsafe { std::env::remove_var("ENV_TEST_API_KEY") };
    assert_eq!(value.as_deref(), Some("env"));
}

#[test]
fn model_default_resolves_to_mistral_models_without_user_config() {
    let defaults = ModelDefaults::default();
    assert_eq!(defaults.chat, "mistral:mistral-small-latest");
    assert_eq!(
        defaults.code.as_deref(),
        Some("mistral:mistral-large-latest")
    );

    // Loading an empty config (first run, no `models:` key) yields the same pinned defaults.
    let (_, models) = load("");
    assert_eq!(models.chat, "mistral:mistral-small-latest");
    assert_eq!(models.code.as_deref(), Some("mistral:mistral-large-latest"));
}

// Test that DEFAULT_CHAT_MODEL and DEFAULT_CODE_MODEL constants are set correctly
#[test]
fn default_chat_and_code_models_constants() {
    assert_eq!(
        DEFAULT_CHAT_MODEL, "mistral:mistral-small-latest",
        "FAIL: Default chat model should be mistral:mistral-small-latest"
    );
    assert_eq!(
        DEFAULT_CODE_MODEL, "mistral:mistral-large-latest",
        "FAIL: Default code model should be mistral:mistral-large-latest"
    );
}

// Test that ModelDefaults uses the correct defaults
#[test]
fn model_defaults_uses_correct_values() {
    let defaults = ModelDefaults::default();
    assert_eq!(
        defaults.chat, "mistral:mistral-small-latest",
        "FAIL: ModelDefaults.chat should default to mistral:mistral-small-latest"
    );
    assert_eq!(
        defaults.code,
        Some("mistral:mistral-large-latest".to_string()),
        "FAIL: ModelDefaults.code should default to Some(mistral:mistral-large-latest)"
    );
}

// Test that ModelDefaults has code model set
#[test]
fn model_defaults_has_code_model() {
    let defaults = ModelDefaults::default();
    assert_eq!(
        defaults.code,
        Some("mistral:mistral-large-latest".to_string()),
        "FAIL: ModelDefaults.code should be Some(mistral:mistral-large-latest) for CODE mode"
    );
}

// Test that ProviderEntry can be created
#[test]
fn provider_entry_creation() {
    let entry = ProviderEntry::new("test", vec![]);
    assert_eq!(entry.name(), "test");
}

/// Without a choice, the first one that has a key: the most European first.
#[test]
fn search_providers_are_tried_from_the_most_european() {
    use SearchProvider::{Linkup, Staan, Tavily};
    assert_eq!(SearchProvider::ALL, [Staan, Linkup, Tavily]);
}

// Test that sessions directory name is 'sessions'
#[test]
fn sessions_dir_name_is_sessions() {
    use super::paths::SESSIONS_DIR_NAME;

    assert_eq!(
        SESSIONS_DIR_NAME, "sessions",
        "FAIL: Sessions directory name should be 'sessions'"
    );
}

/// The European defaults are stated as facts among the others, not as a banner: the README
/// names them, and links the page that explains them.
#[test]
fn the_readme_states_the_european_defaults_and_links_why() {
    let content = std::fs::read_to_string("README.md").expect("README.md");
    for fact in [
        "European by default",
        "Mistral",
        "Staan",
        "docs/why-european.md",
    ] {
        assert!(content.contains(fact), "README.md should mention `{fact}`");
    }
    assert!(std::path::Path::new("docs/why-european.md").exists());
}

// empty chat model in config is parsed as empty; application applies pinned default later
#[test]
fn empty_chat_model_config_parsed_as_empty() {
    use super::file::ConfigFile;
    let config_str = r#"
models:
  chat: ""
  code: null
start: {}
tui: {}
tools: { enabled: false, use: none }
history: { compress_merge: false }
files: {}
code: {}
requests: {}
"#;
    let file = ConfigFile::parse(config_str).unwrap();
    let (_settings, models) = file.into_parts(super::clients::ClientsFile::default());
    // The user explicitly set chat to empty string; the application applies pinned default later (e.g., ModelDefaults::default())
    assert_eq!(
        models.chat, "",
        "Empty chat model in config is parsed as empty; application applies pinned default later"
    );
}

#[cfg(unix)]
#[test]
fn what_penpen_keeps_is_for_its_owner_only() {
    use super::paths::make_private;
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("penpen-private-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mode = |dir: &std::path::Path| std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
    make_private(&dir.join("new")).unwrap();
    assert_eq!(mode(&dir.join("new")), 0o700);
    // One made before, open to all.
    let old = dir.join("old");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
    make_private(&old).unwrap();
    assert_eq!(mode(&old), 0o700);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn audit_and_review_settings_parse_and_warn_on_merge_conflict() {
    use crate::domain::config::settings::{AuditMode, MergeAfter};

    let (defaults, _) = load("");
    let h = defaults.harness.read();
    assert_eq!(h.audit, AuditMode::Ask);
    assert!(h.review_deliverables);
    assert!(h.review_global);
    assert!(h.reviews_enabled());
    assert!(h.effective_review_global());
    assert!(h.merge_review_warning().is_none());
    drop(h);

    let (off, _) =
        load("code:\n  audit: never\n  review_deliverables: false\n  review_global: false\n");
    let h = off.harness.read();
    assert_eq!(h.audit, AuditMode::Never);
    assert!(!h.reviews_enabled());
    assert!(!h.effective_review_global());
    drop(h);

    let (always, _) = load(
        "code:\n  audit: always\n  merge_after: deliverable\n  review_deliverables: false\n  review_global: true\n",
    );
    let h = always.harness.read();
    assert_eq!(h.audit, AuditMode::Always);
    assert_eq!(h.merge_after, MergeAfter::Deliverable);
    assert!(!h.effective_review_global());
    assert!(!h.reviews_enabled());
    assert!(h.merge_review_warning().is_some());
    drop(h);

    // Removed `ask_before_review` must be rejected by `deny_unknown_fields`.
    assert!(ConfigFile::parse("code:\n  ask_before_review: true\n").is_err());
}

#[test]
fn code_split_parses_deduplicates_and_rejects_empty_or_unknown() {
    use crate::domain::config::settings::CodePane;

    let (defaults, _) = load("");
    assert_eq!(
        defaults.harness.read().split,
        vec![CodePane::Spec, CodePane::Plan, CodePane::Build]
    );

    let (custom, _) = load("code:\n  split: [plan, build, plan, review]\n");
    assert_eq!(
        custom.harness.read().split,
        vec![CodePane::Plan, CodePane::Build, CodePane::Review]
    );

    assert!(ConfigFile::parse("code:\n  split: []\n").is_err());
    assert!(ConfigFile::parse("code:\n  split: [audit]\n").is_err());
}

#[test]
fn limits_are_one_or_more() {
    let code = load("code:\n  limits:\n    task_failures: 5\n").0;
    let limits = code.harness_limits();
    assert_eq!((limits.task_failures, limits.outline_gaps), (5, 2));
    for name in [
        "task_failures",
        "outline_gaps",
        "fixer_questions",
        "review_rounds",
    ] {
        let err = ConfigFile::parse(&format!("code:\n  limits:\n    {name}: 0\n")).unwrap_err();
        assert!(err.to_string().contains(name), "{err}");
    }
}

#[test]
fn default_auto_mode_supports_scalar_map_and_defaults_to_normal() {
    use crate::domain::config::settings::{AutoMode, DefaultAutoMode};

    let (empty, _) = load("");
    assert_eq!(
        empty.tui.read().default_auto_mode,
        DefaultAutoMode {
            chat: AutoMode::Normal,
            code: AutoMode::Normal,
        }
    );

    let (scalar, _) = load("tui:\n  default_auto_mode: test\n");
    assert_eq!(
        scalar.tui.read().default_auto_mode,
        DefaultAutoMode {
            chat: AutoMode::Test,
            code: AutoMode::Test,
        }
    );

    let (partial_map, _) = load("tui:\n  default_auto_mode:\n    code: yes_test\n");
    assert_eq!(
        partial_map.tui.read().default_auto_mode,
        DefaultAutoMode {
            chat: AutoMode::Normal,
            code: AutoMode::Test,
        }
    );

    let err = ConfigFile::parse("tui:\n  default_auto_mode:\n    other: test\n").unwrap_err();
    assert!(err.to_string().contains("other"), "{err}");
}

#[test]
fn rejects_negative_max_rounds_before_nudge() {
    let err = ConfigFile::parse("code:\n  max_rounds_before_nudge: -1\n").unwrap_err();
    assert!(err.to_string().contains("max_rounds_before_nudge"), "{err}");

    let err =
        ConfigFile::parse("code:\n  agents:\n    PenDev:\n      max_rounds_before_nudge: -1\n")
            .unwrap_err();
    assert!(err.to_string().contains("max_rounds_before_nudge"), "{err}");
}
