use super::catalog::list_agents_from;
use super::{
    AgentConfig, apply_agent_reasoning, internal_agent_role, is_internal_agent_name,
    resolve_default_agent_model,
};
use crate::chat::Conversation;
use crate::client::Model;
use crate::config::WorkingMode;
use crate::config::paths;

fn resolve_internal_agent_config(name: &str) -> Option<AgentConfig> {
    internal_agent_role(name)?;
    let path = paths::agent_config_file(name);
    if !path.is_file() {
        return None;
    }
    let mut config = AgentConfig::load(&path).ok()?;
    config.load_envs(name);
    Some(config)
}

pub(super) fn test_config_with_models() -> Conversation {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".into();
    config.code_model = Some("openai:gpt-4o-mini".into());
    config.working_mode = WorkingMode::Repl;
    config.model = Model::new("openai", "gpt-4o");
    let openai_config = ProviderEntry::new(
        "openai",
        vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")],
    );
    config.settings.providers.write().clients = vec![openai_config];
    config
}

#[test]
pub(super) fn harness_agent_without_model_uses_code_model() {
    let config = test_config_with_models();
    let model = resolve_default_agent_model(&config, "%dev%").unwrap();
    assert_eq!(model.id(), "openai:gpt-4o-mini");
}

#[test]
pub(super) fn list_agents_excludes_reserved_names() {
    let dir = std::env::temp_dir().join(format!("penpen-test-list-{}", std::process::id()));
    let free_dir = dir.join("free-agent");
    let reserved_dir = dir.join("%dev%");
    std::fs::create_dir_all(&free_dir).unwrap();
    std::fs::create_dir_all(&reserved_dir).unwrap();
    std::fs::write(free_dir.join(paths::AGENT_CARD_FILE_NAME), "name: free\n").unwrap();
    std::fs::write(
        reserved_dir.join(paths::AGENT_CARD_FILE_NAME),
        "name: dev\n",
    )
    .unwrap();
    std::fs::write(dir.join("agents.txt"), "listed-free\n%tester%\n").unwrap();

    let agents = list_agents_from(&dir);
    assert!(agents.contains(&"free-agent".to_string()));
    assert!(agents.contains(&"listed-free".to_string()));
    assert!(!agents.iter().any(|a| is_internal_agent_name(a)));

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
pub(super) fn harness_agent_config_present_loads_model() {
    let dir = std::env::temp_dir().join(format!("penpen-test-cfg-present-{}", std::process::id()));
    let agent_dir = dir.join("%dev%");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(agent_dir.join("config.yaml"), "model: openai:gpt-4o-mini\n").unwrap();
    unsafe { std::env::set_var("PENPEN_AGENTS_DIR", &dir) };
    let config = resolve_internal_agent_config("%dev%").expect("config must resolve");
    assert_eq!(config.model_id.as_deref(), Some("openai:gpt-4o-mini"));
    unsafe { std::env::remove_var("PENPEN_AGENTS_DIR") };
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
pub(super) fn agent_config_reasoning_overrides_model_reasoning() {
    let mut model = Model::default();
    model.data_mut().reasoning = Some(serde_json::json!({"reasoning_effort": "low"}));
    let mut agent_config = AgentConfig::default();
    agent_config.reasoning = Some(serde_json::json!({"reasoning_effort": "high"}));
    apply_agent_reasoning(&mut model, &agent_config);
    assert_eq!(
        model.data().reasoning,
        Some(serde_json::json!({"reasoning_effort": "high"}))
    );
}
