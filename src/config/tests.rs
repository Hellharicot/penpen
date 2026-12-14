use crate::config::clients::ClientsFile;
use crate::config::file::ConfigFile;
use crate::config::providers::ProviderEntry;
use crate::config::settings::{ModelDefaults, Settings, SearchProvider, DEFAULT_CHAT_MODEL, DEFAULT_CODE_MODEL};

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
}

// OBJ-1: Test that DEFAULT_CHAT_MODEL and DEFAULT_CODE_MODEL constants are set correctly
#[test]
fn obj_1_default_chat_and_code_models_constants() {
    assert_eq!(DEFAULT_CHAT_MODEL, "mistral:mistral-small-latest",
        "OBJ-1 FAIL: Default chat model should be mistral:mistral-small-latest");
    assert_eq!(DEFAULT_CODE_MODEL, "mistral:mistral-large-latest",
        "OBJ-1 FAIL: Default code model should be mistral:mistral-large-latest");
}

// OBJ-1: Test that ModelDefaults uses the correct defaults
#[test]
fn obj_1_model_defaults_uses_correct_values() {
    let defaults = ModelDefaults::default();
    assert_eq!(defaults.chat, "mistral:mistral-small-latest",
        "OBJ-1 FAIL: ModelDefaults.chat should default to mistral:mistral-small-latest");
    assert_eq!(defaults.code, Some("mistral:mistral-large-latest".to_string()),
        "OBJ-1 FAIL: ModelDefaults.code should default to Some(mistral:mistral-large-latest)");
}

// OBJ-2: Test that ModelDefaults has code model set
#[test]
fn obj_2_model_defaults_has_code_model() {
    let defaults = ModelDefaults::default();
    assert_eq!(defaults.code, Some("mistral:mistral-large-latest".to_string()),
        "OBJ-2 FAIL: ModelDefaults.code should be Some(mistral:mistral-large-latest) for CODE mode");
}

// OBJ-3: Test that ProviderEntry can be created
#[test]
fn obj_3_provider_entry_creation() {
    let entry = ProviderEntry::new("test", vec![]);
    assert_eq!(entry.name(), "test");
}

// OBJ-4: Test that SearchProvider::ALL has Linkup as first provider
#[test]
fn obj_4_search_provider_order_linkup_first() {
    let all_providers = SearchProvider::ALL;
    assert!(!all_providers.is_empty(), "SearchProvider::ALL should not be empty");
    
    assert_eq!(all_providers[0], SearchProvider::Linkup,
        "OBJ-4 FAIL: First search provider should be Linkup");
    assert_eq!(all_providers[1], SearchProvider::Tavily,
        "OBJ-4 FAIL: Second search provider should be Tavily");
    assert_eq!(all_providers[2], SearchProvider::Staan,
        "OBJ-4 FAIL: Third search provider should be Staan");
}

// OBJ-5: Test that sessions directory name is 'sessions'
#[test]
fn obj_5_sessions_dir_name_is_sessions() {
    use crate::config::paths::SESSIONS_DIR_NAME;
    
    assert_eq!(SESSIONS_DIR_NAME, "sessions",
        "OBJ-5 FAIL: Sessions directory name should be 'sessions'");
}

// OBJ-6: Test that README.md doesn't contain forbidden terms
#[test]
fn obj_6_readme_no_forbidden_terms() {
    use std::fs;
    use std::path::Path;
    
    let readme_path = Path::new("README.md");
    assert!(readme_path.exists(), "OBJ-6 FAIL: README.md should exist");
    
    let content = fs::read_to_string(readme_path).expect("Failed to read README.md");
    
    let forbidden_terms = ["aichat", "homebrew", "discord"];
    for term in forbidden_terms {
        assert!(!content.to_lowercase().contains(&term.to_lowercase()),
            "OBJ-6 FAIL: README.md should not contain '{}'", term);
    }
    
    assert!(!content.to_lowercase().contains("all in one"),
        "OBJ-6 FAIL: README.md should not contain 'all in one'");
}

// OBJ-6: Test that README.md has European positioning section
#[test]
fn obj_6_readme_has_european_positioning() {
    use std::fs;
    use std::path::Path;
    
    let readme_path = Path::new("README.md");
    assert!(readme_path.exists(), "OBJ-6 FAIL: README.md should exist");
    
    let content = fs::read_to_string(readme_path).expect("Failed to read README.md");
    
    let eu_keywords = ["european", "eu", "europe", "mistral eu", "linkup"];
    let mut found_eu_keyword = false;
    
    for keyword in eu_keywords {
        if content.to_lowercase().contains(&keyword.to_lowercase()) {
            found_eu_keyword = true;
            break;
        }
    }
    
    assert!(found_eu_keyword,
        "OBJ-6 FAIL: README.md should have a European positioning section");
    
    let lines: Vec<&str> = content.lines().collect();
    let has_europe_section = lines.iter().any(|line| {
        line.to_lowercase().contains("europe") && 
        (line.contains("##") || line.contains("###") || line.contains("---"))
    });
    
    assert!(has_europe_section,
        "OBJ-6 FAIL: README.md should have a section header mentioning Europe");
}

// OBJ-1: empty chat model in config is parsed as empty; application applies pinned default later
#[test]
fn obj_1_empty_chat_model_config_parsed_as_empty() {
    use crate::config::file::ConfigFile;
    let config_str = r#"
models:
  chat: ""
  code: null
start: {}
repl: {}
tools: { enabled: false, use: none }
history: { save: false }
files: {}
code: {}
requests: {}
"#;
    let file = ConfigFile::parse(config_str).unwrap();
    let (_settings, models) = file.into_parts(crate::config::clients::ClientsFile::default());
    // The user explicitly set chat to empty string; the application applies pinned default later (e.g., ModelDefaults::default())
    assert_eq!(models.chat, "", "Empty chat model in config is parsed as empty; application applies pinned default later");
}
