use super::clients::provider_setting;
use super::file::PartFile;
use crate::domain::config::providers::ProviderEntry;
use crate::domain::config::settings::{
    DEFAULT_CHAT_MODEL, DEFAULT_CODE_MODEL, ModelDefaults, SearchProvider, Settings,
};
use crate::domain::config::store::ConfigPart;

use serde_json::json;

/// What PenPen ships, to start from.
fn example(part: ConfigPart) -> &'static str {
    match part {
        ConfigPart::Config => include_str!("../../../config/config.toml"),
        ConfigPart::Clients => include_str!("../../../config/clients.toml"),
        ConfigPart::Tools => include_str!("../../../config/tools.toml"),
        ConfigPart::Tui => include_str!("../../../config/tui.toml"),
        ConfigPart::Code => include_str!("../../../config/code.toml"),
    }
}

/// The settings of these files. The others are missing.
fn load_files(files: &[(ConfigPart, &str)]) -> anyhow::Result<Settings> {
    let settings = Settings::default();
    for part in ConfigPart::ALL {
        let content = files.iter().find(|v| v.0 == part).map_or("", |v| v.1);
        PartFile::parse(part, content)?.apply(&settings);
    }
    Ok(settings)
}

fn load(part: ConfigPart, content: &str) -> Settings {
    load_files(&[(part, content)]).unwrap()
}

fn models(config: &str) -> ModelDefaults {
    match PartFile::parse(ConfigPart::Config, config).unwrap() {
        PartFile::Config(file) => file.models.clone(),
        file => panic!("{file:?}"),
    }
}

fn error(part: ConfigPart, content: &str) -> String {
    format!("{:#}", PartFile::parse(part, content).unwrap_err())
}

/// Every setting must reach its part.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn files_are_distributed_to_their_parts() {
    let config = r#"
models = { chat = "a:chat", code = "a:code", compress = "a:mini" }
start = { session = "temp", agent = "short" }
requests = { stream = false, date = false, user_agent = "agent/1" }
chat = { activity_log = false }

[history]
save_session = true
compress_threshold = 123
compress_keep_last = 3
compress_merge = false
summarize_agent = "sum"
merge_agent = "merge"
"#;
    let tui = r##"
keybindings = "vi"
editor = "vim"
status_separator = "⋅"
highlight = false
show_thinking = false
show_tools = false
default_auto_mode = { chat = "normal", code = "test" }
wrap = "80"
wrap_code = true
status = [
  { fields = ["penpen", "mode"], background = "#b4befe", text = "black" },
  { fields = ["model", "cost"] },
]
colors.reply.list_marker = "#7aa2f7"
"##;
    let tools = r#"
enabled = false
use = ["fs", "read"]
max_output_chars = 8
keep_last_turns = 3
read_commands = ["jq"]
test_commands = ["cargo test"]
check_commands = { rs = "cargo check" }
command_env = { CARGO_BUILD_JOBS = "2" }
read_dotfiles = true
oracle_timeout_secs = 7
max_command_length = 9
language_server_timeout_secs = 5
search = { use = "linkup", staan = { market = "fr-fr" } }
loaders = { pdf = "mine $1" }

[[language_servers]]
command = "rust-analyzer"
languages = { rs = "rust" }
"#;
    let code = "max_rounds_before_nudge = 3\nactivity_log = false\nactivity_log_max_lines = 11\n";
    let settings = load_files(&[
        (ConfigPart::Config, config),
        (ConfigPart::Tui, tui),
        (ConfigPart::Tools, tools),
        (ConfigPart::Code, code),
    ])
    .unwrap();
    let models = models(config);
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
    assert_eq!(tools.use_tools.as_deref(), Some("fs,read"));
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
    assert_eq!(code.check_commands["rs"], "cargo check");
    assert_eq!(code.command_env["CARGO_BUILD_JOBS"], "2");
    assert!(code.read_dotfiles);
    assert_eq!((code.oracle_timeout_secs, code.max_command_length), (7, 9));
    assert_eq!(code.language_servers[0].command, "rust-analyzer");
    assert_eq!(code.language_server_timeout_secs, 5);
    assert_eq!(
        (code.max_rounds_before_nudge, code.activity_log),
        (3, false)
    );
    assert_eq!(code.activity_log_max_lines, 11);

    let run = settings.run.read();
    assert!(!run.stream && !run.system_prompt_date);
    let search = settings.search.read();
    assert_eq!(search.provider, Some(SearchProvider::Linkup));
    assert_eq!(search.staan.market, "fr-fr");
    let providers = settings.providers.read();
    assert_eq!(providers.user_agent.as_deref(), Some("agent/1"));
}

#[test]
fn unknown_settings_are_errors_that_say_where() {
    for (part, content, name) in [
        (ConfigPart::Config, "chat_model = \"a:b\"\n", "chat_model"),
        (ConfigPart::Config, "[tui]\n", "tui"),
        (ConfigPart::Tui, "light_theme = false\n", "light_theme"),
        (ConfigPart::Tools, "keep = 3\n", "keep"),
        // They are in tools.toml.
        (ConfigPart::Code, "test_commands = []\n", "test_commands"),
        (
            ConfigPart::Code,
            "[limits]\ntask_failure = 3\n",
            "task_failure",
        ),
    ] {
        let error = error(part, content);
        assert!(error.contains(name) && error.contains("line"), "{error}");
    }
    for part in ConfigPart::ALL {
        for content in ["", "# nothing\n"] {
            PartFile::parse(part, content).unwrap();
        }
    }
}

#[test]
fn code_agent_settings_are_strict_and_missing_fields_inherit() {
    use crate::domain::config::settings::AgentSettings;

    let settings = load(
        ConfigPart::Code,
        r#"
max_rounds_before_nudge = 12

[agents.PenCare]
model = "a:review"
reasoning = { effort = "high" }
temperature = 0.25
top_p = 0.75
compress_threshold = 0
compress_keep_last = 2
compress_merge = false
max_rounds_before_nudge = 5

[agents.PenSpecs]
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
        ("[agents.unknown]\n", "unknown"),
        ("[agents._reviewer]\n", "_reviewer"),
        ("[agents.PenCare]\nprompt = \"nope\"\n", "prompt"),
        ("[agents.PenCare]\ntemperature = \"hot\"\n", "temperature"),
    ] {
        let error = error(ConfigPart::Code, config);
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn environment_variables_win_over_the_file() {
    let with = |name: &str, value: &str, part: ConfigPart, content: &str| {
        let variables = [(name.to_string(), value.to_string())];
        PartFile::parse_with(part, content, &variables).map(|file| {
            let models = match &file {
                PartFile::Config(file) => file.models.clone(),
                _ => ModelDefaults::default(),
            };
            let settings = Settings::default();
            file.apply(&settings);
            (settings, models)
        })
    };
    let code = "[models]\ncode = \"a:b\"\n";
    // A text needs no quotes.
    let (settings, models) = with("PENPEN_MODELS_CHAT", "b:c", ConfigPart::Config, code).unwrap();
    assert_eq!(models.chat, "b:c");
    assert_eq!(models.code.as_deref(), Some("a:b"), "the rest stays");
    assert_eq!(settings.sessions.read().compress_keep_last, 6);
    let name = "PENPEN_HISTORY_COMPRESS_KEEP_LAST";
    let (settings, _) = with(name, "8", ConfigPart::Config, "").unwrap();
    assert_eq!(settings.sessions.read().compress_keep_last, 8);
    assert!(with("PENPEN_HISTORY_NOPE", "8", ConfigPart::Config, "").is_err());
    with("PENPEN_TOOLS_DIR", "/tmp", ConfigPart::Tools, "").unwrap();
    let name = "PENPEN_MODELS_SYNC_ON_STARTUP";
    let (settings, models) = with(name, "true", ConfigPart::Config, "").unwrap();
    assert!(models.sync_on_startup && settings.run.read().sync_on_startup);

    // Those of the other files are named after them.
    let name = "PENPEN_TOOLS_TEST_COMMANDS";
    let value = r#"["cargo test", "just check"]"#;
    let (settings, _) = with(name, value, ConfigPart::Tools, "test_commands = []\n").unwrap();
    assert_eq!(
        settings.harness.read().test_commands,
        ["cargo test", "just check"]
    );
    let (settings, _) = with("PENPEN_CODE_AUDIT", "never", ConfigPart::Code, "").unwrap();
    assert!(settings.harness.read().audit == crate::domain::config::settings::AuditMode::Never);
    // Empty or null, it takes the setting away.
    for value in ["", "null"] {
        let (_, models) = with("PENPEN_MODELS_CODE", value, ConfigPart::Config, code).unwrap();
        assert_eq!(models.code.as_deref(), Some(DEFAULT_CODE_MODEL));
    }
}

/// `models.code` and `wrap` apart, whose default is not to be unset.
#[test]
fn an_empty_text_is_as_if_it_were_not_there() {
    let empty = |names: &[&str]| {
        names
            .iter()
            .map(|v| format!("{v} = \"\"\n"))
            .collect::<String>()
    };
    let config = [
        "start.session",
        "start.agent",
        "models.compress",
        "requests.user_agent",
    ];
    let config = empty(&config) + &empty(&["history.summarize_agent", "history.merge_agent"]);
    let tools = [
        "use",
        "search.use",
        "search.tavily.endpoint",
        "search.tavily.api_base",
    ];
    let code = "[agents.PenDev]\nmodel = \"\"\nreasoning = \"\"\n";
    for (part, content, without) in [
        (ConfigPart::Config, config.as_str(), ""),
        (ConfigPart::Tools, &empty(&tools), ""),
        (ConfigPart::Tui, &empty(&["editor", "wrap"]), ""),
        (ConfigPart::Code, code, "[agents.PenDev]\n"),
    ] {
        let (settings, expected) = (load(part, content), load(part, without));
        for settings in [&settings, &expected] {
            settings.files.write().loaders.clear();
        }
        assert_eq!(format!("{settings:?}"), format!("{expected:?}"));
    }
    let client = ["type", "endpoint", "api_base", "organization_id", "proxy"];
    let client = format!("[mistral]\nmodels = [\"a\"]\n{}", empty(&client));
    let model = empty(&["real_name", "reasoning", "system_prompt_prefix"]);
    let clients = load(
        ConfigPart::Clients,
        &format!("{client}[mistral.a]\n{model}"),
    );
    let expected = load(ConfigPart::Clients, "[mistral]\nmodels = [\"a\"]\n");
    let text = |settings: &Settings| format!("{:?}", settings.providers.read());
    assert_eq!(text(&clients), text(&expected));
    assert!(error(ConfigPart::Tools, "search.use = \"nope\"\n").contains("nope"));
}

#[test]
fn models_are_synced_at_launch_only_when_asked() {
    assert!(!models("").sync_on_startup, "off by default");
    assert!(models("[models]\nsync_on_startup = true\n").sync_on_startup);
}

#[test]
fn activity_logs_are_opt_in() {
    for (chat, code) in [(false, false), (true, false), (false, true), (true, true)] {
        let config = format!("[chat]\nactivity_log = {chat}\n");
        let settings = load_files(&[
            (ConfigPart::Config, if chat { &config } else { "" }),
            (
                ConfigPart::Code,
                if code { "activity_log = true\n" } else { "" },
            ),
        ])
        .unwrap();
        assert_eq!(settings.chat.read().activity_log, chat);
        assert_eq!(settings.harness.read().activity_log, code);
    }
}

/// The examples show the default of each setting: they must stay valid and match the defaults.
#[test]
fn examples_are_valid() {
    let text = |settings: &Settings| {
        // In no given order.
        let loaders = std::mem::take(&mut settings.files.write().loaders);
        assert_eq!(loaders.len(), 2);
        format!("{settings:?}")
    };
    for part in ConfigPart::ALL
        .into_iter()
        .filter(|v| *v != ConfigPart::Clients)
    {
        let example = load(part, example(part));
        assert_eq!(text(&example), text(&load_files(&[]).unwrap()), "{part:?}");
    }
    let (example, default) = (models(example(ConfigPart::Config)), models(""));
    assert_eq!(format!("{example:?}"), format!("{default:?}"));
}

/// What is commented out in the examples is also right, once uncommented.
#[test]
fn commented_settings_are_valid() {
    for part in ConfigPart::ALL {
        let content = uncommented(part);
        PartFile::parse(part, &content).unwrap_or_else(|e| panic!("{part:?}: {e:#}\n{content}"));
    }
}

fn uncommented(part: ConfigPart) -> String {
    let lines = example(part)
        .lines()
        .map(|line| match line.strip_prefix("# ") {
            Some(v)
                if v.starts_with('[')
                    || v.split_once(" = ").is_some_and(|v| !v.0.contains(' ')) =>
            {
                v
            }
            _ => line,
        });
    lines.collect::<Vec<_>>().join("\n")
}

#[test]
fn the_example_of_clients_has_settings_for_its_models() {
    let file = PartFile::parse(ConfigPart::Clients, example(ConfigPart::Clients)).unwrap();
    let settings = Settings::default();
    file.apply(&settings);
    let clients = settings.providers.read().clients.clone();
    assert!(clients.len() > 3);
    assert_eq!(clients[0].models[1].name, "mistral-large-latest");
    assert_eq!(clients[0].models[1].reasoning, Some(json!("low")));
}

fn provider_entry(entry: serde_json::Value) -> ProviderEntry {
    serde_json::from_value(entry).unwrap()
}

#[test]
fn provider_entry_separates_shared_fields_from_settings() {
    let entry = provider_entry(json!({
        "type": "mistral", "name": "mine", "api_key": 123, "region": null,
        "extra": {"connect_timeout": 3}, "extensions": {"safe_prompt": true},
    }));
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
    let entry = provider_entry(json!({"type": "openai", "name": "env-test", "api_key": "file"}));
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

    // Loading an empty config (first run, no `models`) yields the same pinned defaults.
    let models = models("");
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

/// The pinned model is applied later for CHAT. CODE then follows the model of CHAT.
#[test]
fn an_empty_model_is_not_the_default_one() {
    let models = models("[models]\nchat = \"\"\ncode = \"\"\n");
    assert_eq!((models.chat.as_str(), models.code), ("", None));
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
fn audit_and_review_settings_parse() {
    use crate::domain::config::settings::{AuditMode, MergeAfter};

    let defaults = load_files(&[]).unwrap();
    let h = defaults.harness.read();
    assert_eq!(h.audit, AuditMode::Ask);
    assert!(h.review);
    assert!(h.reviews_enabled());
    assert!(h.reviews_branch());
    assert!(!h.reviews_deliverable());
    drop(h);

    let off = "audit = \"never\"\nreview = false\n";
    let off = load(ConfigPart::Code, off);
    let h = off.harness.read();
    assert_eq!(h.audit, AuditMode::Never);
    assert!(!h.review);
    assert!(!h.reviews_enabled());
    assert!(!h.reviews_branch());
    assert!(!h.reviews_deliverable());
    drop(h);

    let per_deliverable = load(
        ConfigPart::Code,
        "audit = \"always\"\nmerge_after = \"deliverable\"\nreview = true\n",
    );
    let h = per_deliverable.harness.read();
    assert_eq!(h.audit, AuditMode::Always);
    assert_eq!(h.merge_after, MergeAfter::Deliverable);
    assert!(h.reviews_enabled());
    assert!(h.reviews_deliverable());
    assert!(!h.reviews_branch());
    drop(h);

    // Removed review keys must be rejected by `deny_unknown_fields`.
    assert!(PartFile::parse(ConfigPart::Code, "ask_before_review = true\n").is_err());
    assert!(PartFile::parse(ConfigPart::Code, "review_deliverables = true\n").is_err());
    assert!(PartFile::parse(ConfigPart::Code, "review_global = true\n").is_err());
}

#[test]
fn code_split_parses_deduplicates_and_rejects_empty_or_unknown() {
    use crate::domain::config::settings::CodePane;

    let defaults = load_files(&[]).unwrap();
    assert_eq!(
        defaults.harness.read().split,
        vec![CodePane::Spec, CodePane::Plan, CodePane::Build]
    );

    let split = "split = [\"plan\", \"build\", \"plan\", \"review\"]\n";
    let custom = load(ConfigPart::Code, split);
    assert_eq!(
        custom.harness.read().split,
        vec![CodePane::Plan, CodePane::Build, CodePane::Review]
    );

    assert!(PartFile::parse(ConfigPart::Code, "split = []\n").is_err());
    assert!(PartFile::parse(ConfigPart::Code, "split = [\"audit\"]\n").is_err());
}

#[test]
fn limits_are_one_or_more() {
    let code = load(ConfigPart::Code, "[limits]\ntask_failures = 5\n");
    let limits = code.harness_limits();
    assert_eq!(
        (
            limits.task_failures,
            limits.outline_gaps,
            limits.max_covers_per_task
        ),
        (5, 2, 5)
    );
    for name in [
        "task_failures",
        "outline_gaps",
        "fixer_questions",
        "review_rounds",
        "max_covers_per_task",
    ] {
        let err = error(ConfigPart::Code, &format!("[limits]\n{name} = 0\n"));
        assert!(err.contains(name), "{err}");
    }
}

#[test]
fn default_auto_mode_supports_scalar_map_and_defaults_to_normal() {
    use crate::domain::config::settings::{AutoMode, DefaultAutoMode};

    let empty = load_files(&[]).unwrap();
    assert_eq!(
        empty.tui.read().default_auto_mode,
        DefaultAutoMode {
            chat: AutoMode::Normal,
            code: AutoMode::Normal,
        }
    );

    let scalar = load(ConfigPart::Tui, "default_auto_mode = \"test\"\n");
    assert_eq!(
        scalar.tui.read().default_auto_mode,
        DefaultAutoMode {
            chat: AutoMode::Test,
            code: AutoMode::Test,
        }
    );

    let partial_map = load(ConfigPart::Tui, "default_auto_mode.code = \"yes_test\"\n");
    assert_eq!(
        partial_map.tui.read().default_auto_mode,
        DefaultAutoMode {
            chat: AutoMode::Normal,
            code: AutoMode::Test,
        }
    );

    let err = error(ConfigPart::Tui, "default_auto_mode.other = \"test\"\n");
    assert!(err.contains("other"), "{err}");
}

#[test]
fn rejects_negative_max_rounds_before_nudge() {
    for agent in ["", "[agents.PenDev]\n"] {
        let err = error(
            ConfigPart::Code,
            &format!("{agent}max_rounds_before_nudge = -1\n"),
        );
        assert!(err.contains("max_rounds_before_nudge"), "{err}");
    }
}
