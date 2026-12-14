use crate::config::clients::ClientsFile;
use crate::config::file::ConfigFile;
use crate::config::providers::ProviderEntry;
use crate::config::settings::{ModelDefaults, Settings};

const EXAMPLE: &str = include_str!("../../config.example.yaml");
const CLIENTS_EXAMPLE: &str = include_str!("../../clients.example.yaml");

fn load(config: &str) -> (Settings, ModelDefaults) {
    let file = ConfigFile::parse(config).unwrap();
    file.into_parts(ClientsFile::default())
}

/// Every setting must reach its part.
#[test]
fn groups_are_distributed_to_their_parts() {
    let (settings, models) = load(
        r#"
models: { chat: a:chat, code: a:code, compress: a:mini }
start: { session: temp, role: short, agent_session: work }
repl:
  keybindings: vi
  editor: vim
  left_prompt: left
  right_prompt: right
  highlight: false
  show_thinking: false
  theme: light
  tool_color: Cyan
  wrap: "80"
  wrap_code: true
tools: { enabled: false, use: fs, max_output_chars: 8, keep_last_turns: 3 }
history:
  save: true
  save_session: true
  compress_threshold: 123
  compress_keep_last: 3
  compress_merge: false
  summarize_role: sum
  merge_role: merge
files:
  loaders: { pdf: mine $1 }
code:
  read_commands: [jq]
  test_commands: [cargo test]
  oracle_timeout_secs: 7
  language_servers:
    - command: rust-analyzer
      languages: { rs: rust }
  language_server_timeout_secs: 5
  max_rounds: 3
  activity_log: false
  activity_log_max_lines: 11
requests: { stream: false, date: false, user_agent: agent/1 }
"#,
    );
    assert_eq!(models.chat, "a:chat");
    assert_eq!(models.code.as_deref(), Some("a:code"));

    let start = settings.start.read();
    assert_eq!(start.session.as_deref(), Some("temp"));
    assert_eq!(start.role.as_deref(), Some("short"));
    assert_eq!(start.agent_session.as_deref(), Some("work"));

    let repl = settings.repl.read();
    assert_eq!(repl.keybindings, "vi");
    assert_eq!(repl.editor.as_deref(), Some("vim"));
    assert_eq!(repl.left_prompt.as_deref(), Some("left"));
    assert_eq!(repl.right_prompt.as_deref(), Some("right"));

    let display = settings.display.read();
    assert!(!display.highlight && !display.show_thinking && display.wrap_code);
    assert_eq!(display.theme.as_deref(), Some("light"));
    assert_eq!(display.tool_color.as_deref(), Some("Cyan"));
    assert_eq!(display.wrap.as_deref(), Some("80"));

    let tools = settings.tools.read();
    assert!(!tools.function_calling);
    assert_eq!(tools.use_tools.as_deref(), Some("fs"));
    assert_eq!(tools.max_tool_output_chars, 8);
    assert_eq!(tools.tool_output_mask_keep_last, 3);

    let sessions = settings.sessions.read();
    assert!(sessions.save && !sessions.compress_merge);
    assert_eq!(sessions.save_session, Some(true));
    assert_eq!(sessions.compress_threshold, 123);
    assert_eq!(sessions.compress_keep_last, 3);
    assert_eq!(sessions.compress_model.as_deref(), Some("a:mini"));
    assert_eq!(sessions.summarize_role.as_deref(), Some("sum"));
    assert_eq!(sessions.merge_role.as_deref(), Some("merge"));

    let files = settings.files.read();
    assert_eq!(files.loaders["pdf"], "mine $1");
    assert!(files.loaders.contains_key("docx"), "built in");

    let code = settings.harness.read();
    assert_eq!(code.read_commands, ["jq"]);
    assert_eq!(code.test_commands, ["cargo test"]);
    assert_eq!(code.oracle_timeout_secs, 7);
    assert_eq!(code.language_servers[0].command, "rust-analyzer");
    assert_eq!(code.language_server_timeout_secs, 5);
    assert_eq!((code.max_rounds, code.activity_log), (3, false));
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
        ("repl:\n  light_theme: false\n", "light_theme"),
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
}

/// The examples show the default of each setting: they must stay valid, and true.
#[test]
fn examples_are_valid() {
    let example = load(EXAMPLE);
    let default = load("");
    let text = |settings: &Settings| {
        let settings = settings.clone();
        // What the example shows is not the default, but what it looks like.
        settings.repl.write().left_prompt = None;
        settings.repl.write().right_prompt = None;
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
    assert_eq!(entry.setting("api_key").as_deref(), Some("123"));
    assert_eq!(entry.setting("region"), None);
    assert_eq!(entry.extra.connect_timeout, Some(3));
    assert_eq!(entry.extensions["safe_prompt"], true);
}

#[test]
fn environment_wins_over_the_provider_entry() {
    let entry = provider_entry("type: openai\nname: env-test\napi_key: file\n");
    unsafe { std::env::set_var("ENV_TEST_API_KEY", "env") };
    let value = entry.setting("api_key");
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
