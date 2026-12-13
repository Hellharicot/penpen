use crate::config::file::ConfigFile;
use crate::config::providers::ProviderEntry;
use crate::config::settings::{DEFAULT_COMPRESS_THRESHOLD, SessionSettings};

#[test]
fn test_legacy_model_field_rejected() {
    let yaml = "model: openai:gpt-4o\nclients: []\n";
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap();
    assert!(
        value.get("model").is_some(),
        "legacy `model` field must be detected for rejection"
    );
    let yaml = "chat_model: openai:gpt-4o\nclients: []\n";
    let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap();
    assert!(value.get("model").is_none());
}

#[test]
fn old_names_of_code_mode_are_refused() {
    for (config, expected) in [
        ("dev_model: a:b", Some("`code_model`")),
        ("left_prompt: '{?dev_pilot x}'", Some("`code_pilot`")),
        ("right_prompt: '{dev_branch}'", Some("`code_branch`")),
        ("left_prompt: '{?mode.dev x}'", Some("`mode.code`")),
        ("left_prompt: '{?mode.code {code_pilot}}'", None),
        ("code_model: a:b", None),
        ("left_prompt: null", None),
    ] {
        let error = super::file::reject_old_names(config).err();
        let error = error.map(|v| v.to_string());
        match expected {
            Some(name) => assert!(error.unwrap().contains(name), "{config}"),
            None => assert_eq!(error, None, "{config}"),
        }
    }
}

/// Guards the hand-written flat-to-parts mapping: every key must reach its part.
#[test]
fn config_file_distributes_every_field_to_its_part() {
    let yaml = r#"
chat_model: openai:chat
code_model: openai:dev
temperature: 0.5
top_p: 0.25
dry_run: true
stream: false
save: true
keybindings: vi
editor: vim
wrap: "80"
wrap_code: true
function_calling: false
use_tools: fs
repl_prelude: role:repl
cmd_prelude: role:cmd
agent_prelude: agent
save_session: true
compress_threshold: 123
compress_keep_last: 3
compress_model: openai:mini
summarize_prompt: summarize
compress_merge: false
merge_prompt: merge
rag_embedding_model: embed
rag_reranker_model: rerank
rag_top_k: 9
rag_chunk_size: 100
rag_chunk_overlap: 10
rag_template: template
document_loaders:
  pdf: pdftotext
highlight: false
show_thinking: false
theme: light
tool_color: Cyan
left_prompt: left
right_prompt: right
serve_addr: 0.0.0.0:1
user_agent: agent/1
save_shell_history: false
sync_models_url: https://example.test/models.yaml
read_commands: [jq]
test_commands: [cargo test]
oracle_timeout_secs: 7
language_servers:
  - command: rust-analyzer
    languages: { rs: rust }
    initialization_options: { checkOnSave: false }
language_server_timeout_secs: 5
max_tool_output_chars: 8
tool_output_mask_keep_last: 3
max_rounds: 3
activity_log: false
activity_log_max_lines: 11
system_prompt_date: false
clients:
  - type: openai
    name: custom
"#;
    let file: ConfigFile = serde_yaml_ng::from_str(yaml).unwrap();
    let (settings, defaults) = file.into_parts();
    assert_eq!(defaults.chat_model, "openai:chat");
    assert_eq!(defaults.code_model.as_deref(), Some("openai:dev"));
    assert_eq!(defaults.temperature, Some(0.5));
    assert_eq!(defaults.top_p, Some(0.25));
    assert_eq!(defaults.use_tools.as_deref(), Some("fs"));

    {
        let run = settings.run.read();
        assert!(run.dry_run);
        assert!(!run.stream);
        assert!(!run.system_prompt_date);
    }
    {
        let repl = settings.repl.read();
        assert_eq!(repl.keybindings, "vi");
        assert_eq!(repl.editor.as_deref(), Some("vim"));
        assert_eq!(repl.repl_prelude.as_deref(), Some("role:repl"));
        assert_eq!(repl.cmd_prelude.as_deref(), Some("role:cmd"));
        assert_eq!(repl.agent_prelude.as_deref(), Some("agent"));
        assert_eq!(repl.left_prompt.as_deref(), Some("left"));
        assert_eq!(repl.right_prompt.as_deref(), Some("right"));
        assert!(!repl.save_shell_history);
    }
    {
        let display = settings.display.read();
        assert_eq!(display.wrap.as_deref(), Some("80"));
        assert!(display.wrap_code);
        assert!(!display.highlight);
        assert!(!display.show_thinking);
        assert_eq!(display.theme.as_deref(), Some("light"));
        assert_eq!(display.tool_color.as_deref(), Some("Cyan"));
    }
    {
        let sessions = settings.sessions.read();
        assert!(sessions.save);
        assert_eq!(sessions.save_session, Some(true));
        assert_eq!(sessions.compress_threshold, 123);
        assert_eq!(sessions.compress_keep_last, 3);
        assert_eq!(sessions.compress_model.as_deref(), Some("openai:mini"));
        assert_eq!(SessionSettings::default().compress_threshold, DEFAULT_COMPRESS_THRESHOLD);
        assert_eq!(DEFAULT_COMPRESS_THRESHOLD, 32_000);
        assert_eq!(sessions.summarize_prompt.as_deref(), Some("summarize"));
        assert!(!sessions.compress_merge);
        assert_eq!(sessions.merge_prompt.as_deref(), Some("merge"));
        assert!(SessionSettings::default().compress_merge, "compress_merge defaults to true");
        assert_eq!(SessionSettings::default().merge_prompt, None);
    }
    {
        let rag = settings.rag.read();
        assert_eq!(rag.embedding_model.as_deref(), Some("embed"));
        assert_eq!(rag.reranker_model.as_deref(), Some("rerank"));
        assert_eq!(rag.top_k, 9);
        assert_eq!(rag.chunk_size, Some(100));
        assert_eq!(rag.chunk_overlap, Some(10));
        assert_eq!(rag.template.as_deref(), Some("template"));
        assert_eq!(rag.document_loaders["pdf"], "pdftotext");
    }
    {
        let tools = settings.tools.read();
        assert!(!tools.function_calling);
        assert_eq!(tools.max_tool_output_chars, 8);
        assert_eq!(tools.tool_output_mask_keep_last, 3);
    }
    {
        let harness = settings.harness.read();
        assert_eq!(harness.read_commands, ["jq"]);
        assert_eq!(harness.test_commands, ["cargo test"]);
        assert_eq!(harness.oracle_timeout_secs, 7);
        let server = &harness.language_servers[0];
        assert_eq!(server.command, "rust-analyzer");
        assert_eq!(server.languages["rs"], "rust");
        assert_eq!(server.initialization_options["checkOnSave"], false);
        assert_eq!(harness.language_server_timeout_secs, 5);
        assert_eq!(harness.max_rounds, 3);
        assert!(!harness.activity_log);
        assert_eq!(harness.activity_log_max_lines, 11);
    }
    {
        let providers = settings.providers.read();
        assert_eq!(providers.clients.len(), 1);
        assert_eq!(providers.user_agent.as_deref(), Some("agent/1"));
        assert_eq!(
            providers.sync_models_url.as_deref(),
            Some("https://example.test/models.yaml")
        );
    }
    assert_eq!(settings.serve.read().serve_addr(), "0.0.0.0:1");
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
    let err = entry.required_setting("api_base").unwrap_err();
    assert_eq!(err.to_string(), "Miss 'api_base'");
}

#[test]
fn environment_wins_over_the_provider_entry() {
    let entry = provider_entry("type: openai\nname: envtest\napi_key: file\n");
    unsafe { std::env::set_var("ENVTEST_API_KEY", "env") };
    let value = entry.setting("api_key");
    unsafe { std::env::remove_var("ENVTEST_API_KEY") };
    assert_eq!(value.as_deref(), Some("env"));
}

#[test]
fn patch_is_rejected_with_migration_advice() {
    let client = provider_entry("type: gemini\npatch:\n  chat_completions: {}\n");
    let err = client.reject_patch().unwrap_err().to_string();
    assert!(
        err.contains("client 'gemini'") && err.contains("`extensions`"),
        "{err}"
    );

    let model = provider_entry("type: openai\nmodels:\n  - name: m\n    patch: {}\n");
    let err = model.reject_patch().unwrap_err().to_string();
    assert!(err.contains("model 'm'"), "{err}");

    let clean = provider_entry("type: openai\nmodels:\n  - name: m\n");
    assert!(clean.reject_patch().is_ok());
}
