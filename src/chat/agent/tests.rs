use super::catalog::list_agents_from;
use super::{
    AgentConfig, apply_agent_reasoning, internal_agent_role, is_internal_agent_name,
    resolve_default_agent_model,
};
use crate::chat::Conversation;
use crate::client::Model;
use crate::config::WorkingMode;
use crate::config::paths;
use crate::utils::normalize_env_name;

/// Résout la configuration d'un agent interne `%role%` depuis
/// `agents_dir()/<name>/config.yaml` (via `Conversation::agent_config_file`), avec
/// application des variables d'environnement `%ROLE%_MODEL` etc.
/// Retourne `None` si le nom n'est pas réservé ou si le fichier n'existe pas.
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

#[test]
pub(super) fn diag_agent_config_resolution() {
    use crate::utils::get_env_name;
    let tmp = std::env::temp_dir().join(format!("penpen-diag-{}", std::process::id()));
    let agent_dir = tmp.join("agents").join("%specifier%");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(agent_dir.join("config.yaml"), "model: test:model-x\n").unwrap();

    let env_name = get_env_name("config_dir");
    eprintln!("[diag] get_env_name(\"config_dir\") = {env_name}");
    unsafe { std::env::set_var(&env_name, &tmp) };

    let config_dir = paths::config_dir();
    let agents_dir = paths::agents_dir();
    let agent_dir_resolved = paths::agent_dir("%specifier%");
    let config_file = paths::agent_config_file("%specifier%");
    let expected = tmp.join("agents").join("%specifier%").join("config.yaml");

    eprintln!(
        "[diag] paths::config_dir()               = {}",
        config_dir.display()
    );
    eprintln!(
        "[diag] paths::agents_dir()               = {}",
        agents_dir.display()
    );
    eprintln!(
        "[diag] paths::agent_dir(\"%specifier%\")    = {}",
        agent_dir_resolved.display()
    );
    eprintln!(
        "[diag] paths::agent_config_file(\"%specifier%\") = {}",
        config_file.display()
    );
    eprintln!(
        "[diag] expected                            = {}",
        expected.display()
    );
    eprintln!(
        "[diag] path == expected ?                  = {}",
        config_file == expected
    );
    eprintln!(
        "[diag] path.is_file()                      = {}",
        config_file.is_file()
    );

    let resolved = resolve_internal_agent_config("%specifier%");
    eprintln!(
        "[diag] resolve_internal_agent_config(\"%specifier%\").model_id = {:?}",
        resolved.as_ref().and_then(|c| c.model_id.clone())
    );

    assert_eq!(
        config_file, expected,
        "resolved path must match <tmp>/agents/%specifier%/config.yaml"
    );
    assert_eq!(
        resolved.and_then(|c| c.model_id).as_deref(),
        Some("test:model-x")
    );

    unsafe { std::env::remove_var(&env_name) };
    std::fs::remove_dir_all(&tmp).ok();
}

#[test]
pub(super) fn harness_role_parses_reserved_names() {
    assert_eq!(internal_agent_role("%dev%"), Some("dev"));
    assert_eq!(internal_agent_role("dev"), None);
    assert_eq!(internal_agent_role("%dev"), None);
    assert_eq!(internal_agent_role("%%"), None);
    assert_eq!(internal_agent_role("%a%b%"), None);
}

pub(super) fn test_config_with_models() -> Conversation {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".into();
    config.dev_model = Some("openai:gpt-4o-mini".into());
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
pub(super) fn harness_agent_without_model_uses_dev_model() {
    let config = test_config_with_models();
    let model = resolve_default_agent_model(&config, "%dev%").unwrap();
    assert_eq!(model.id(), "openai:gpt-4o-mini");
}

#[test]
pub(super) fn harness_agent_without_model_falls_back_to_chat_model() {
    let mut config = test_config_with_models();
    config.dev_model = None;
    let model = resolve_default_agent_model(&config, "%tester%").unwrap();
    assert_eq!(model.id(), "openai:gpt-4o");
}

#[test]
pub(super) fn free_agent_without_model_keeps_current_model() {
    let config = test_config_with_models();
    let model = resolve_default_agent_model(&config, "my-agent").unwrap();
    assert_eq!(model.id(), "openai:gpt-4o");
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
pub(super) fn harness_agent_config_absent_returns_none() {
    // Nom non réservé -> None, même si un fichier existait.
    assert!(resolve_internal_agent_config("plain-agent").is_none());
    // Nom réservé sans config.yaml -> None (répertoire temporaire vide).
    let dir = std::env::temp_dir().join(format!("penpen-test-cfg-absent-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("%dev%")).unwrap();
    unsafe { std::env::set_var("PENPEN_AGENTS_DIR", &dir) };
    assert!(resolve_internal_agent_config("%dev%").is_none());
    unsafe { std::env::remove_var("PENPEN_AGENTS_DIR") };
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
pub(super) fn free_agent_reasoning_high_is_applied_to_model() {
    // Agent non-harnais (nom libre) avec `reasoning: high` : le champ doit être
    // effectif sur le modèle résolu (ici le modèle courant), pas seulement pour
    // les rôles harnais `%role%`.
    let config = test_config_with_models();
    let mut model = resolve_default_agent_model(&config, "my-agent").unwrap();
    let mut agent_config = AgentConfig::default();
    agent_config.reasoning = Some(serde_json::json!({"reasoning_effort": "high"}));
    apply_agent_reasoning(&mut model, &agent_config);
    assert_eq!(
        model.data().reasoning,
        Some(serde_json::json!({"reasoning_effort": "high"}))
    );
}

#[test]
pub(super) fn agent_config_reasoning_overrides_model_reasoning() {
    // La config agent est la couche la plus spécifique : son `reasoning`
    // prime sur celui défini sur le modèle (models.yaml).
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

#[test]
pub(super) fn model_reasoning_kept_when_agent_config_has_none() {
    // Sans champ `reasoning` dans la config agent, le modèle conserve son
    // propre `reasoning`.
    let mut model = Model::default();
    model.data_mut().reasoning = Some(serde_json::json!({"reasoning_effort": "low"}));
    let agent_config = AgentConfig::default();
    apply_agent_reasoning(&mut model, &agent_config);
    assert_eq!(
        model.data().reasoning,
        Some(serde_json::json!({"reasoning_effort": "low"}))
    );
}

#[test]
pub(super) fn diag_default_model_resolution_is_role_conditioned() {
    // Diagnostic (OBJ-2) : la résolution du modèle par défaut distingue les rôles
    // harnais `%role%` (dev_model) des agents libres (modèle courant). C'est cette
    // condition `internal_agent_role(name).is_some()` qui restreignait auparavant
    // l'application effective du reasoning aux seuls agents du harnais.
    let config = test_config_with_models();
    let harness_model = resolve_default_agent_model(&config, "%dev%").unwrap();
    let free_model = resolve_default_agent_model(&config, "my-agent").unwrap();
    assert_eq!(harness_model.id(), "openai:gpt-4o-mini");
    assert_eq!(free_model.id(), "openai:gpt-4o");
}

#[test]
pub(super) fn harness_agent_specifier_keeps_custom_reasoning() {
    // Non-régression OBJ-3 : un agent harnais (%specifier%) avec un champ
    // `reasoning` personnalisé conserve ce niveau après la correction OBJ-1.
    let config = test_config_with_models();
    let mut model = resolve_default_agent_model(&config, "%specifier%").unwrap();
    let mut agent_config = AgentConfig::default();
    agent_config.reasoning = Some(serde_json::json!({"reasoning_effort": "high"}));
    apply_agent_reasoning(&mut model, &agent_config);
    assert_eq!(
        model.data().reasoning,
        Some(serde_json::json!({"reasoning_effort": "high"}))
    );
}

#[test]
pub(super) fn agent_config_deserializes_reasoning_yaml() {
    let yaml = "model: mistral:mistral-large-latest\nreasoning:\n  reasoning_effort: medium\n";
    let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
    assert_eq!(
        config.reasoning,
        Some(serde_json::json!({"reasoning_effort": "medium"}))
    );
}

#[test]
pub(super) fn agent_config_loads_reasoning_from_env() {
    let env_name = normalize_env_name("myagent_reasoning");
    unsafe { std::env::set_var(&env_name, "{\"reasoning_effort\":\"high\"}") };
    let mut config = AgentConfig::default();
    config.load_envs("myagent");
    unsafe { std::env::remove_var(&env_name) };
    assert_eq!(
        config.reasoning,
        Some(serde_json::json!({"reasoning_effort": "high"}))
    );
}

#[test]
pub(super) fn reserved_names_are_detected() {
    assert!(is_internal_agent_name("%dev%"));
    assert!(is_internal_agent_name("%anything%"));
    assert!(!is_internal_agent_name("dev"));
    assert!(!is_internal_agent_name("%dev"));
    assert!(!is_internal_agent_name("%%"));
}
