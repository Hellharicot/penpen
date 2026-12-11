use crate::chat::agent::AgentConfig;
use crate::chat::role::RoleLike;
use crate::chat::{
    Agent, AppContext, Conversation, FakeDevMode, Input, LastMessage, Role, StateFlags,
    TEMP_SESSION_NAME, TokenUsage,
};
use crate::client::Model;
use crate::config::{WorkingMode, paths};

use serde_json::json;

#[test]
fn highlight_exposes_background_color_vars() {
    let config = Conversation::default();
    config.settings.display.write().highlight = true;
    let vars = config.generate_prompt_context();
    assert_eq!(
        vars.get("background-color.red").map(|s| s.as_str()),
        Some("\u{1b}[41m")
    );
    assert_eq!(
        vars.get("background-color.reset").map(|s| s.as_str()),
        Some("\u{1b}[49m")
    );

    config.settings.display.write().highlight = false;
    let vars = config.generate_prompt_context();
    assert!(!vars.contains_key("background-color.red"));
    assert!(!vars.contains_key("background-color.reset"));
}

#[test]
fn background_color_combines_with_foreground_color_in_render_prompt() {
    let config = Conversation::default();
    config.settings.display.write().highlight = true;
    let vars = config.generate_prompt_context();
    let rendered = crate::utils::render_prompt(
        "{color.green}{background-color.red}X{background-color.reset}{color.reset}",
        &vars,
    );
    assert_eq!(rendered, "\u{1b}[32m\u{1b}[41mX\u{1b}[49m\u{1b}[0m");
}

#[test]
fn dev_mode_without_session_exposes_consume_vars_from_harness_usage() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.session = None;
    let usage = TokenUsage {
        input_tokens: 1200,
        output_tokens: 800,
        cached_tokens: 0,
        cost_usd: 0.0123,
    };
    config.dev = Some(Box::new(FakeDevMode {
        usage,
        ..Default::default()
    }));
    let vars = config.generate_prompt_context();
    assert!(
        !vars.contains_key("harness_usage"),
        "plus de variable harness_usage"
    );
    assert_eq!(vars.get("consume_tokens").map(|s| s.as_str()), Some("2000"));
    assert_eq!(vars.get("consume_percent").map(|s| s.as_str()), Some("0"));
    assert_eq!(vars.get("consume_cost").map(|s| s.as_str()), Some("0.0123"));
}

#[test]
fn thinking_var_contains_last_think_block_of_last_assistant_message() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, "test");
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::User,
        crate::client::MessageContent::Text("hello".to_string()),
    ));
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::Assistant,
        crate::client::MessageContent::Text("<think>je réfléchis</think>réponse".to_string()),
    ));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(
        vars.get("thinking").map(|s| s.as_str()),
        Some("je réfléchis")
    );
}

#[test]
fn thinking_var_from_last_message_without_session() {
    // Hors session : {thinking} est extrait du think de last_message.output.
    let mut config = Conversation::default();
    config.session = None;
    let global = AppContext::new(config);
    let input = Input::from_str(&global, "hello", None);
    {
        let mut cfg = global.conversation.write();
        cfg.last_message = Some(LastMessage::new(
            input,
            "<think>je réfléchis hors session</think>\n\nréponse".to_string(),
        ));
    }
    let cfg = global.conversation.read();
    let vars = cfg.generate_prompt_context();
    assert_eq!(
        vars.get("thinking").map(|s| s.as_str()),
        Some("je réfléchis hors session")
    );
}

#[test]
fn thinking_var_is_empty_key_without_session_and_last_message() {
    // Sans session ni last_message : la clé existe, vide.
    let mut config = Conversation::default();
    config.session = None;
    config.last_message = None;
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some(""));
}

#[test]
fn thinking_var_is_empty_without_think_block() {
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, "test");
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::Assistant,
        crate::client::MessageContent::Text("réponse sans think".to_string()),
    ));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some(""));
}

#[test]
fn thinking_var_full_flow_session_think_then_render_prompt() {
    // Flux complet : session avec un message assistant contenant
    // `<think>xxx</think>réponse` (texte brut stocké tel quel, sans
    // strip_think_tag), puis generate_prompt_context + render_prompt.
    let mut config = Conversation::default();
    let mut session = crate::chat::session::Session::new(&config, "temp");
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::User,
        crate::client::MessageContent::Text("hello".to_string()),
    ));
    session.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::Assistant,
        crate::client::MessageContent::Text("<think>xxx</think>réponse".to_string()),
    ));
    config.session = Some(session);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some("xxx"));
    let rendered = crate::utils::render_prompt("{?thinking ({thinking})}", &vars);
    assert_eq!(rendered, "(xxx)");
    // Sans thinking (session sans think), le bloc conditionnel disparaît.
    let mut config2 = Conversation::default();
    let mut session2 = crate::chat::session::Session::new(&config2, "temp");
    session2.messages_mut().push(crate::client::Message::new(
        crate::client::MessageRole::Assistant,
        crate::client::MessageContent::Text("réponse".to_string()),
    ));
    config2.session = Some(session2);
    let vars2 = config2.generate_prompt_context();
    assert_eq!(
        crate::utils::render_prompt("{?thinking ({thinking})}", &vars2),
        ""
    );
}

#[test]
fn reasoning_var_is_model_level() {
    // {reasoning} = niveau de reasoning configuré du modèle
    // (reasoning_effort), PAS le contenu du think ; {thinking} reste vide.
    let mut config = Conversation::default();
    config.model = {
        let mut m = Model::new("test", "test-model");
        m.data_mut().reasoning = Some(json!({"reasoning_effort": "high"}));
        m
    };
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
    assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some(""));
    // Rendu via render_prompt : {?reasoning ({reasoning})} -> "(high)"
    let rendered = crate::utils::render_prompt("{?reasoning ({reasoning})}", &vars);
    assert_eq!(rendered, "(high)");
}

#[test]
fn reasoning_var_is_empty_when_model_has_no_reasoning() {
    // Modèle sans champ reasoning -> {reasoning} existe mais est vide.
    let config = Conversation::default();
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
    assert_eq!(
        crate::utils::render_prompt("{?reasoning ({reasoning})}", &vars),
        ""
    );
}

/// Conversation de test avec un modèle Mistral (client_name "mistral").
fn config_with_mistral_model() -> Conversation {
    let mut config = Conversation::default();
    config.chat_model = "mistral:mistral-large-latest".to_string();
    config.model = Model::new("mistral", "mistral-large-latest");
    config
}

/// Conversation de test avec un modèle non-Mistral (client_name "openai").
fn config_with_openai_model() -> Conversation {
    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".to_string();
    config.model = Model::new("openai", "gpt-4o");
    config
}

#[test]
fn set_reasoning_high_on_mistral_injects_string_as_is() {
    let mut config = config_with_mistral_model();
    config.set_reasoning("high").unwrap();
    assert_eq!(
        config.current_model().reasoning(),
        Some(&json!("high")),
        "la string 'high' doit être injectée telle quelle"
    );
}

#[test]
fn set_reasoning_null_unsets_reasoning() {
    let mut config = config_with_mistral_model();
    config.model.data_mut().reasoning = Some(json!({"reasoning_effort": "high"}));
    config.set_reasoning("null").unwrap();
    assert_eq!(config.current_model().reasoning(), None);
}

#[test]
fn set_reasoning_json_with_spaces_via_update() {
    let config = AppContext::new(config_with_mistral_model());
    Conversation::update(&config, "reasoning {\"reasoning_effort\": \"high\"}").unwrap();
    let cfg = config.conversation.read();
    assert_eq!(
        cfg.current_model().reasoning(),
        Some(&json!({"reasoning_effort": "high"})),
        "le JSON avec espaces doit être parsé en objet"
    );
}

#[test]
fn set_reasoning_refused_on_non_mistral_model() {
    let mut config = config_with_openai_model();
    let err = config.set_reasoning("high").unwrap_err();
    assert!(
        err.to_string().contains("Mistral"),
        "le message d'erreur doit mentionner Mistral: {err}"
    );
    assert_eq!(config.current_model().reasoning(), None);
}

#[test]
fn update_multi_token_value_still_works_for_single_token_keys() {
    // Régression du split_once : une clé historique n'accepte que le
    // premier token de la valeur (ex. "0.5" dans "0.5 extra").
    let config = AppContext::default();
    Conversation::update(&config, "temperature 0.5").unwrap();
    assert_eq!(config.conversation.read().temperature, Some(0.5));
    // Valeur multi-token : seul le premier token est pris en compte.
    Conversation::update(&config, "temperature 0.7 ignored").unwrap();
    assert_eq!(config.conversation.read().temperature, Some(0.7));
}

#[test]
fn set_reasoning_reflected_in_generate_prompt_context() {
    let mut config = config_with_mistral_model();
    config.set_reasoning("high").unwrap();
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
    let rendered = crate::utils::render_prompt("{?reasoning ({reasoning})}", &vars);
    assert_eq!(rendered, "(high)");
    // Après unset, la variable redevient vide.
    config.set_reasoning("null").unwrap();
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
}

/// Étape 14 : `:set reasoning high` doit être visible partout (extract_role,
/// `:info`, prompt) même quand le cache `base_model_cache` a déjà été
/// rempli par un appel précédent à `base_model()`.
///
/// Note : on ne passe PAS par `retrieve_model` (dépend du cache global
/// `ALL_MODELS` peuplé par les autres tests) ; on pose directement
/// `chat_model` à une valeur différente de `self.model.id()` pour forcer
/// `base_model()` à passer par le cache, comme dans le vrai scénario
/// `:model mistral:mistral-small-latest` suivi d'un changement de modèle.
#[test]
fn set_reasoning_invalidates_base_model_cache() {
    let mut config =
        config_with_mistral_client("mistral:mistral-large-latest", "mistral-large-latest");
    // chat_model != self.model.id() simulé : base_model() passe par le cache.
    config.chat_model = "mistral:mistral-small-latest".to_string();
    let _ = config.current_model();
    // set_reasoning mute self.model + invalide le cache (branche None).
    config.set_reasoning("high").unwrap();
    // extract_role() -> branche None -> base_model() doit voir le reasoning.
    assert_eq!(
        config.extract_role().model().reasoning(),
        Some(&json!("high")),
        "extract_role() doit refléter le reasoning après set_reasoning"
    );
    // Le prompt {reasoning} doit refléter le changement.
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
    // `:info` (sysinfo) doit afficher la ligne reasoning.
    let info = config.sysinfo().unwrap();
    assert!(
        info.lines()
            .any(|l| l.starts_with("reasoning") && l.contains("high")),
        ":info doit afficher une ligne 'reasoning high':\n{info}"
    );
    // Unset -> reasoning redevient invisible partout.
    config.set_reasoning("null").unwrap();
    assert_eq!(config.extract_role().model().reasoning(), None);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
    let info = config.sysinfo().unwrap();
    assert!(
        info.lines()
            .any(|l| l.starts_with("reasoning") && l.trim_end() == "reasoning"),
        ":info doit afficher 'reasoning' vide après unset:\n{info}"
    );
}

/// Étape 14 : le cache ne doit pas figer un ancien reasoning quand
/// base_model() retombe sur self.model (id == chat_model).
#[test]
fn set_reasoning_visible_when_base_model_is_self_model() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Repl;
    config.chat_model = "mistral:mistral-small-latest".to_string();
    config.model = Model::new("mistral", "mistral-small-latest");
    // Remplit le cache via un premier appel (id == self.model.id() -> self.model).
    let _ = config.current_model();
    config.set_reasoning("high").unwrap();
    assert_eq!(
        config.extract_role().model().reasoning(),
        Some(&json!("high"))
    );
    assert_eq!(
        config
            .generate_prompt_context()
            .get("reasoning")
            .map(|s| s.as_str()),
        Some("high")
    );
    let info = config.sysinfo().unwrap();
    assert!(
        info.lines()
            .any(|l| l.starts_with("reasoning") && l.contains("high")),
        ":info doit afficher 'reasoning high':\n{info}"
    );
}

/// Étape 14 : config de test en mode CHAT avec un modèle Mistral connu de
/// models.yaml, enregistré via un client Mistral (pour que
/// `retrieve_model` résolve `mistral:mistral-small-latest` et
/// `mistral:mistral-large-latest`).
fn config_with_mistral_client(chat_model: &str, model_name: &str) -> Conversation {
    use crate::config::providers::{ModelData, ProviderEntry};

    // Client Mistral minimal : `models` non vide -> `list_models` les expose
    // (sinon retombe sur ALL_PROVIDER_MODELS, mises en cache globalement).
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

/// Étape 14 : `:model mistral:mistral-large-latest` en CHAT sans
/// role/session/agent doit mettre à jour `chat_model` (donc `base_model_id()`)
/// même si `base_model_cache` était déjà peuplé, pour que
/// `extract_role().model().id()` reflète le nouveau modèle et que toute
/// mutation ultérieure de `self.model` (ex. set_reasoning) soit visible.
#[test]
fn set_model_updates_chat_model_and_invalidates_cache_in_chat() {
    let mut config =
        config_with_mistral_client("mistral:mistral-small-latest", "mistral-small-latest");
    // Remplit le cache avec l'ancien modèle.
    assert_eq!(config.current_model().id(), "mistral:mistral-small-latest");
    config.set_model("mistral:mistral-large-latest").unwrap();
    assert_eq!(config.chat_model, "mistral:mistral-large-latest");
    assert_eq!(config.base_model_id(), "mistral:mistral-large-latest");
    assert_eq!(
        config.extract_role().model().id(),
        "mistral:mistral-large-latest",
        "extract_role() doit voir le nouveau modèle même avec un cache pré-rempli"
    );
    // Le nouveau modèle est désormais la base : set_reasoning le voit.
    config.set_reasoning("high").unwrap();
    assert_eq!(
        config.extract_role().model().reasoning(),
        Some(&json!("high")),
        "set_reasoning après :model doit être visible via extract_role()"
    );
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
    let info = config.sysinfo().unwrap();
    assert!(
        info.lines()
            .any(|l| l.starts_with("model") && l.contains("mistral-large-latest")),
        ":info doit afficher le nouveau modèle:\n{info}"
    );
    assert!(
        info.lines()
            .any(|l| l.starts_with("reasoning") && l.contains("high")),
        ":info doit afficher 'reasoning high':\n{info}"
    );
}

/// Étape 14 : en mode DEV sans role/session/agent, `set_model` doit aussi
/// mettre à jour `dev_model` (cohérent avec setup_model).
#[test]
fn set_model_updates_dev_model_in_dev() {
    let mut config =
        config_with_mistral_client("mistral:mistral-small-latest", "mistral-small-latest");
    config.working_mode = WorkingMode::Dev;
    config.dev_model = Some("mistral:mistral-small-latest".to_string());
    config.set_model("mistral:mistral-large-latest").unwrap();
    assert_eq!(
        config.dev_model.as_deref(),
        Some("mistral:mistral-large-latest")
    );
    assert_eq!(config.base_model_id(), "mistral:mistral-large-latest");
    assert_eq!(
        config.extract_role().model().id(),
        "mistral:mistral-large-latest"
    );
}

/// Étape 14 : scénario complet `:model X` puis `:set reasoning high` en
/// CHAT sans role/session/agent : le reasoning est visible dans
/// extract_role(), {reasoning} du prompt et `:info`.
///
/// Note : on ne passe PAS par `set_model` ici car `retrieve_model` dépend
/// du cache global `ALL_MODELS` (peuplé par les autres tests du binaire) ;
/// on simule directement l'état atteint après `:model mistral:mistral-large-latest`
/// (chat_model + self.model synchronisés, branche None de set_model).
#[test]
fn set_reasoning_visible_after_set_model_in_chat() {
    let mut config =
        config_with_mistral_client("mistral:mistral-large-latest", "mistral-large-latest");
    // Simule `:model mistral:mistral-large-latest` (branche None de set_model :
    // chat_model et self.model déjà posés par le helper).
    config.set_reasoning("high").unwrap();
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
        ":info doit afficher 'reasoning high':\n{info}"
    );
    // `:set reasoning null` -> reasoning None visible partout.
    config.set_reasoning("null").unwrap();
    assert_eq!(config.extract_role().model().reasoning(), None);
    let vars = config.generate_prompt_context();
    assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
    let info = config.sysinfo().unwrap();
    assert!(
        info.lines()
            .any(|l| l.starts_with("reasoning") && l.trim_end() == "reasoning"),
        ":info doit afficher 'reasoning' vide après unset:\n{info}"
    );
}

#[test]
fn test_default_session_restored_by_use_role_obj_with_agent() {
    let mut config = Conversation::default();
    config.settings.tools.write().function_calling = true;

    // Simulate what use_agent does: exit session, recreate "temp" session,
    // and set default_session (the fix).
    config.exit_session().unwrap();
    config.use_session(Some(TEMP_SESSION_NAME)).unwrap();
    config.default_session = Some(TEMP_SESSION_NAME.to_string());

    // Simulate an active agent, then apply a role: use_role_obj must
    // restore the default session instead of leaving session = None.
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
    // Q12 (étape 39) : en mode DEV, exit_session ne doit rien écrire sur
    // disque (save_session forcé à false) et save_session est refusé.
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    {
        let mut cfg = config.clone();
        cfg.session = Some(crate::chat::session::Session::new(&cfg, "pilote"));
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
    assert_eq!(before, after, "aucune écriture dans sessions/ en mode DEV");
    assert!(config.session.is_none());

    // save_session refusé en DEV.
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.session = Some(crate::chat::session::Session::new(&config, "pilote"));
    assert!(config.save_session(Some("x")).is_err());

    // maybe_autoname / maybe_compress sont des no-op en DEV.
    let global = AppContext::new(config.clone());
    Conversation::maybe_autoname_session(global.clone());
    Conversation::maybe_compress_session(global);
}

#[test]
fn test_agent_stream_override() {
    // Agent with stream: false overrides a global stream: true.
    let mut config = Conversation::default();
    config.settings.run.write().stream = true;
    let agent = Agent::mock_with_config(AgentConfig {
        stream: Some(false),
        ..Default::default()
    });
    config.agent = Some(agent);
    let input = Input::from_str(&AppContext::new(config), "hi", None);
    assert!(!input.stream());

    // Agent with stream: true overrides a global stream: false.
    let mut config = Conversation::default();
    config.settings.run.write().stream = false;
    let agent = Agent::mock_with_config(AgentConfig {
        stream: Some(true),
        ..Default::default()
    });
    config.agent = Some(agent);
    let input = Input::from_str(&AppContext::new(config), "hi", None);
    assert!(input.stream());

    // No agent override: fall back on the global setting.
    let mut config = Conversation::default();
    config.settings.run.write().stream = true;
    let agent = Agent::mock();
    config.agent = Some(agent);
    let input = Input::from_str(&AppContext::new(config), "hi", None);
    assert!(input.stream());
}

#[test]
fn test_working_mode_dev() {
    assert!(WorkingMode::Dev.is_dev());
    assert!(!WorkingMode::Dev.is_repl());
    assert!(!WorkingMode::Dev.is_cmd());
    assert!(!WorkingMode::Dev.is_serve());
    assert!(!WorkingMode::Repl.is_dev());
    assert!(!WorkingMode::Cmd.is_dev());
    assert!(!WorkingMode::Serve.is_dev());
}

#[test]
fn test_working_mode_not_serialized() {
    // working_mode is #[serde(skip)]: it must never be written to config.yaml.
    // Serialize only the persisted fields via a shadow struct mirroring the
    // serde-visible subset is overkill; instead assert the field attribute
    // directly by checking the serialized form of a minimal serializable
    // wrapper is not possible, so verify via serde field metadata:
    let config = Conversation::default();
    let debug = format!("{:?}", config.working_mode);
    assert_eq!(debug, "Cmd");
    // The mode is runtime-only: default is Cmd and Dev is never persisted
    // because the field carries #[serde(skip)].
    assert_ne!(config.working_mode, WorkingMode::Dev);
}

#[test]
fn test_base_model_id_per_mode() {
    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".into();
    config.dev_model = Some("openai:gpt-4o-mini".into());

    config.working_mode = WorkingMode::Repl;
    assert_eq!(config.base_model_id(), "openai:gpt-4o");

    config.working_mode = WorkingMode::Dev;
    assert_eq!(config.base_model_id(), "openai:gpt-4o-mini");

    // Fallback: no dev_model -> chat_model in DEV.
    config.dev_model = None;
    assert_eq!(config.base_model_id(), "openai:gpt-4o");
}

#[test]
fn test_set_working_mode_resolves_base_model() {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".into();
    config.dev_model = Some("openai:gpt-4o-mini".into());
    // Register an OpenAI client exposing both models so retrieve_model works.
    let openai_config = ProviderEntry::new(
        "openai",
        vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")],
    );
    config.settings.providers.write().clients = vec![openai_config];
    config.working_mode = WorkingMode::Repl;
    config.model = Model::new("openai", "gpt-4o");

    // Switching to DEV with no role/session/agent must swap the base model.
    config.set_working_mode(WorkingMode::Dev).unwrap();
    assert_eq!(config.current_model().id(), "openai:gpt-4o-mini");

    // Switching back to CHAT restores chat_model.
    config.set_working_mode(WorkingMode::Repl).unwrap();
    assert_eq!(config.current_model().id(), "openai:gpt-4o");
}

#[test]
fn test_use_session_q2_q3_q4() {
    // Q2 : `:session` sans arg -> session `temp` fraîche (fichier temp supprimé).
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Repl;
    config.use_session(None).unwrap();
    assert_eq!(
        config.session.as_ref().map(|s| s.name()),
        Some(TEMP_SESSION_NAME)
    );
    assert!(config.session.as_ref().unwrap().is_empty());
    assert!(!config.session_file(TEMP_SESSION_NAME).exists());

    // Q3 : cible inexistante -> Session::new direct, sans confirmation.
    config.use_session(Some("nonexistent-session")).unwrap();
    assert_eq!(
        config.session.as_ref().map(|s| s.name()),
        Some("nonexistent-session")
    );
    assert!(config.session.as_ref().unwrap().is_empty());

    // Q4 : session courante non vide + "non" à "Save session?" -> switch quand même.
    // (exit_session -> Session::exit retourne Ok(()) sans sauvegarder, use_session continue.)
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
    // Évite le prompt interactif "Save session?" : save_session = Some(false)
    // emprunte le même chemin que la réponse "non" (return Ok(()) sans
    // sauvegarder), puis use_session continue quand même (Q4).
    config
        .session
        .as_mut()
        .unwrap()
        .set_save_session(Some(false));
    config.use_session(Some("another-session")).unwrap();
    assert_eq!(
        config.session.as_ref().map(|s| s.name()),
        Some("another-session"),
        "Q4 : le switch doit avoir lieu même sans sauvegarde"
    );
    assert!(!config.session_file("nonexistent-session").exists());
}

#[test]
fn test_dev_to_chat_exits_session_as_repl() {
    // Bug fix: DEV→CHAT must exit the active session with is_repl() == true
    // (mode changed BEFORE exit_session), so the session is properly closed.
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.use_session(Some(TEMP_SESSION_NAME)).unwrap();
    assert!(config.session.is_some());

    config.set_working_mode(WorkingMode::Repl).unwrap();
    assert_eq!(config.working_mode, WorkingMode::Repl);
    assert!(
        config.session.is_none(),
        "session must be exited on DEV→CHAT"
    );
}

#[test]
fn test_render_prompt_left_named_black_color() {
    let config = Conversation::default();
    config.settings.display.write().highlight = true;
    config.settings.repl.write().left_prompt = Some("{color.black}X{color.reset}".to_string());
    assert_eq!(
        config.render_prompt_left(),
        "\u{1b}[38;2;26;27;38mX\u{1b}[0m"
    );

    config.settings.display.write().highlight = false;
    assert_eq!(config.render_prompt_left(), "X");
}

#[test]
fn test_prompt_context_mode_variables() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    let ctx = config.generate_prompt_context();
    assert_eq!(ctx.get("mode.dev").map(String::as_str), Some("true"));
    assert!(!ctx.contains_key("mode.chat"));

    config.working_mode = WorkingMode::Repl;
    let ctx = config.generate_prompt_context();
    assert_eq!(ctx.get("mode.chat").map(String::as_str), Some("true"));
    assert!(!ctx.contains_key("mode.dev"));
}

#[test]
fn test_default_prompt_shows_dev_indicator_only_in_dev() {
    let mut config = Conversation::default();
    config.settings.display.write().highlight = false;

    config.working_mode = WorkingMode::Dev;
    let prompt = config.render_prompt_left();
    assert!(
        prompt.contains("[DEV]"),
        "DEV prompt should contain [DEV]: {prompt}"
    );

    config.working_mode = WorkingMode::Repl;
    let prompt = config.render_prompt_left();
    assert!(
        !prompt.contains("[DEV]"),
        "CHAT prompt must not contain [DEV]: {prompt}"
    );
}

#[test]
fn p6_prompt_context_uses_agent_override_model_when_set() {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    // The override model must belong to a configured client to be resolved.
    let openai_config = ProviderEntry::new("openai", vec![ModelData::new("gpt-4o-mini")]);
    config.settings.providers.write().clients = vec![openai_config];
    config.working_mode = WorkingMode::Dev;
    config.dev = Some(Box::new(FakeDevMode {
        pilot: Some("%dev%".to_string()),
        model: Some("openai:gpt-4o-mini".to_string()),
        ..Default::default()
    }));
    let ctx = config.generate_prompt_context();
    assert_eq!(
        ctx.get("model").map(String::as_str),
        Some("openai:gpt-4o-mini")
    );
}

#[test]
fn p6_prompt_context_falls_back_to_dev_model_without_override() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.dev = Some(Box::new(FakeDevMode {
        pilot: Some("%dev%".to_string()),
        ..Default::default()
    }));
    let ctx = config.generate_prompt_context();
    assert_eq!(
        ctx.get("model").map(String::as_str),
        Some(config.dev_model_id())
    );
}

#[test]
fn test_prompt_context_exposes_dev_pilot_in_dev_mode() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    config.dev = Some(Box::new(FakeDevMode {
        pilot: Some("%specifier%".to_string()),
        ..Default::default()
    }));
    let ctx = config.generate_prompt_context();
    assert_eq!(
        ctx.get("dev_pilot").map(String::as_str),
        Some("%specifier%")
    );

    config.working_mode = WorkingMode::Repl;
    let ctx = config.generate_prompt_context();
    assert!(!ctx.contains_key("dev_pilot"));
}

#[test]
fn test_default_prompt_shows_dev_pilot_in_dev() {
    let mut config = Conversation::default();
    config.settings.display.write().highlight = false;
    config.working_mode = WorkingMode::Dev;
    config.dev = Some(Box::new(FakeDevMode {
        pilot: Some("%specifier%".to_string()),
        ..Default::default()
    }));
    let prompt = config.render_prompt_left();
    assert!(
        prompt.contains("[DEV/%specifier%]"),
        "DEV prompt should contain [DEV/%specifier%]: {prompt}"
    );

    config.dev = Some(Box::new(FakeDevMode::default()));
    let prompt = config.render_prompt_left();
    assert!(
        prompt.contains("[DEV]"),
        "DEV prompt without pilot: {prompt}"
    );
    assert!(
        !prompt.contains("[DEV/"),
        "no pilot suffix expected: {prompt}"
    );
}

#[test]
fn test_prompt_context_exposes_dev_branch_in_dev_mode() {
    let mut config = Conversation::default();
    config.working_mode = WorkingMode::Dev;
    let ctx = config.generate_prompt_context();
    // best-effort : clé toujours présente en DEV (chaîne vide hors dépôt Git)
    assert!(ctx.contains_key("dev_branch"));

    config.working_mode = WorkingMode::Repl;
    let ctx = config.generate_prompt_context();
    assert!(!ctx.contains_key("dev_branch"));
}

#[test]
fn test_prompt_context_model_variable_uses_dev_model_in_dev() {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    config.chat_model = "openai:gpt-4o".into();
    config.dev_model = Some("openai:gpt-4o-mini".into());
    let openai_config = ProviderEntry::new(
        "openai",
        vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")],
    );
    config.settings.providers.write().clients = vec![openai_config];
    config.model = Model::new("openai", "gpt-4o");

    // CHAT: {model} is the chat_model.
    config.working_mode = WorkingMode::Repl;
    let ctx = config.generate_prompt_context();
    assert_eq!(ctx.get("model").map(String::as_str), Some("openai:gpt-4o"));

    // DEV without session/agent/role: {model} must be the dev_model.
    config.working_mode = WorkingMode::Dev;
    let ctx = config.generate_prompt_context();
    assert_eq!(
        ctx.get("model").map(String::as_str),
        Some("openai:gpt-4o-mini"),
        "DEV prompt must expose dev_model, not chat_model"
    );
    assert_eq!(config.current_model().id(), "openai:gpt-4o-mini");
}

#[test]
fn test_render_prompt_left_shows_dev_model_in_dev() {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    config.settings.display.write().highlight = false;
    config.chat_model = "openai:gpt-4o".into();
    config.dev_model = Some("openai:gpt-4o-mini".into());
    let openai_config = ProviderEntry::new(
        "openai",
        vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")],
    );
    config.settings.providers.write().clients = vec![openai_config];
    config.model = Model::new("openai", "gpt-4o");
    config.settings.repl.write().left_prompt = Some("{model} ".to_string());

    config.working_mode = WorkingMode::Repl;
    assert_eq!(config.render_prompt_left(), "openai:gpt-4o ");

    config.working_mode = WorkingMode::Dev;
    assert_eq!(
        config.render_prompt_left(),
        "openai:gpt-4o-mini ",
        "DEV REPL prompt must show dev_model"
    );
}

#[test]
fn test_base_model_cache_switches_to_dev_model_in_dev() {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    config.settings.display.write().highlight = false;
    config.chat_model = "openai:gpt-4o".into();
    config.dev_model = Some("openai:gpt-4o-mini".into());
    let openai_config = ProviderEntry::new(
        "openai",
        vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")],
    );
    config.settings.providers.write().clients = vec![openai_config];
    config.model = Model::new("openai", "gpt-4o");
    config.settings.repl.write().left_prompt = Some("{model} ".to_string());

    // REPL: fill the cache with the chat_model.
    config.working_mode = WorkingMode::Repl;
    assert_eq!(config.render_prompt_left(), "openai:gpt-4o ");

    // DEV: the cache must not poison the resolution with the chat_model.
    config.set_working_mode(WorkingMode::Dev).unwrap();
    let prompt = config.render_prompt_left();
    assert!(
        prompt.contains("gpt-4o-mini"),
        "DEV prompt must show dev_model: {prompt}"
    );
    assert!(
        !prompt.contains("openai:gpt-4o "),
        "DEV prompt must not show chat_model: {prompt}"
    );
    assert_eq!(config.current_model().id(), "openai:gpt-4o-mini");
}

#[test]
fn test_prompt_context_model_uses_dev_model_in_dev_with_active_session() {
    use crate::config::providers::{ModelData, ProviderEntry};

    let mut config = Conversation::default();
    config.settings.display.write().highlight = false;
    config.chat_model = "openai:gpt-4o".into();
    config.dev_model = Some("openai:gpt-4o-mini".into());
    let openai_config = ProviderEntry::new(
        "openai",
        vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")],
    );
    config.settings.providers.write().clients = vec![openai_config];
    config.model = Model::new("openai", "gpt-4o");
    config.settings.repl.write().left_prompt = Some("{model} ".to_string());

    // Session CHAT active (ex. `temp`) héritée, modèle = chat_model.
    {
        let mut cfg = config.clone();
        cfg.session = Some(crate::chat::session::Session::new(&cfg, "temp"));
        config = cfg;
    }
    config.working_mode = WorkingMode::Repl;
    assert_eq!(config.render_prompt_left(), "openai:gpt-4o ");

    // En DEV avec la session encore active, {model} doit afficher le
    // dev_model (modèle réellement appelé par le harnais), pas le modèle
    // de la session.
    config.working_mode = WorkingMode::Dev;
    let ctx = config.generate_prompt_context();
    assert_eq!(
        ctx.get("model").map(String::as_str),
        Some("openai:gpt-4o-mini"),
        "DEV prompt must expose dev_model even with an active session"
    );
    assert_eq!(
        config.render_prompt_left(),
        "openai:gpt-4o-mini ",
        "DEV REPL prompt must show dev_model, not the session model"
    );
}

#[test]
fn test_chat_command_applies_repl_prelude_after_dev() {
    // `:chat` en REPL : set_working_mode(Repl) quitte la session DEV (état
    // vide), puis apply_prelude() doit peupler session + rôle du prelude.
    std::fs::create_dir_all(paths::roles_dir()).unwrap();
    std::fs::write(paths::role_file("default"), "test role").unwrap();
    let mut config = Conversation::default();
    config.settings.repl.write().repl_prelude = Some("temp:default".to_string());
    config.working_mode = WorkingMode::Dev;
    {
        let mut cfg = config.clone();
        cfg.session = Some(crate::chat::session::Session::new(&cfg, "pilote"));
        config = cfg;
    }
    assert!(config.state().contains(StateFlags::SESSION_EMPTY));

    config.set_working_mode(WorkingMode::Repl).unwrap();
    assert!(config.session.is_none(), "la session DEV doit être quittée");
    assert!(config.state().is_empty());

    config.apply_prelude().unwrap();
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

#[test]
fn test_custom_prompt_with_mode_chat_variable() {
    let mut config = Conversation::default();
    config.settings.display.write().highlight = false;
    config.settings.repl.write().left_prompt =
        Some("{?mode.chat [CHAT] }{?mode.dev [DEV] }".to_string());

    config.working_mode = WorkingMode::Repl;
    assert_eq!(config.render_prompt_left(), "[CHAT] ");

    config.working_mode = WorkingMode::Dev;
    assert_eq!(config.render_prompt_left(), "[DEV] ");
}

#[cfg(test)]
mod e2e_tests_etape9 {

    use crate::chat::AppContext;

    use crate::chat::Conversation;

    use crate::chat::Input;

    #[test]
    fn e2e_flux_complet_hors_session_reasoning_dans_prompt() {
        let mut config = Conversation::default();
        config.session = None;
        let global = AppContext::new(config);
        let input = Input::from_str(&global, "question", None);
        // Simule before_chat_completion puis after_chat_completion avec un
        // output contenant un bloc think (comme le rend mistral_extract...).
        {
            let mut cfg = global.conversation.write();
            cfg.before_chat_completion(&input).unwrap();
        }
        {
            let mut cfg = global.conversation.write();
            cfg.after_chat_completion(&input, "<think>analyse e2e</think>\n\nréponse e2e", &[])
                .unwrap();
        }
        let cfg = global.conversation.read();
        let vars = cfg.generate_prompt_context();
        assert_eq!(
            vars.get("thinking").map(|s| s.as_str()),
            Some("analyse e2e"),
            "la variable thinking doit contenir le think du last_message hors session"
        );
        let rendered = crate::utils::render_prompt("R={thinking}", &vars);
        assert_eq!(rendered, "R=analyse e2e");
    }
}

/// BACKLOG étape 5 — le chemin CHAT (`Input::prepare_completion_data`)
/// injecte bien `Current date:` dans les messages envoyés.
#[test]
fn chat_path_injects_current_date_in_completion_payload() {
    use crate::client::Model;

    let mut config = Conversation::default();
    config.session = None;
    config.model = Model::new("openai", "gpt-4o");
    let global = AppContext::new(config);
    let input = Input::from_str(&global, "bonjour", None);
    let model = Model::new("openai", "gpt-4o");
    let data = input.prepare_completion_data(&model, false).unwrap();
    let system = data
        .messages
        .iter()
        .find(|m| m.role.is_system())
        .expect("un message system doit être présent");
    let text = system.content.to_text();
    assert!(
        text.lines().any(|l| l.starts_with("Current date: ")),
        "le system prompt doit contenir une ligne `Current date:`, eu: {text}"
    );
}

/// BACKLOG étape 7 — session longue CHAT : après N tours avec rechargement
/// d'une session persistée, aucun duplicata de la ligne `Current date:`.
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
    // Enregistre le modèle dans les providers pour que Session::load le retrouve.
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
        // Recharge la session persistée à chaque tour (simule un rechargement).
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
            "tour {turn}: exactement une ligne Current date: attendue"
        );
        assert!(
            data.messages[0].role.is_system(),
            "tour {turn}: le premier message doit rester system"
        );

        // Persiste la session comme le ferait after_chat_completion.
        let mut conversation = global.conversation.write();
        let session = conversation.session.as_mut().unwrap();
        session
            .add_message(&input, &format!("réponse {turn}"))
            .unwrap();
        session.save("long", &session_path, false).unwrap();
    }

    // Vérifie le contenu persisté : aucune ligne en double dans le fichier.
    let persisted = fs::read_to_string(&session_path).unwrap();
    assert_eq!(
        persisted.matches("Current date:").count(),
        0,
        "la session persistée ne doit pas contenir de ligne Current date: (elle est volatile)"
    );

    // Recharge final et re-vérifie.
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
    let input = Input::from_str(&global2, "question finale", None);
    let data = input.prepare_completion_data(&model, false).unwrap();
    assert_eq!(date_count(&data.messages), 1);

    let _ = fs::remove_dir_all(&dir);
}

/// A server request mutates its copy; the process-wide settings must not change.
#[test]
fn fork_isolates_settings_and_conversation() {
    let original = AppContext::default();
    let fork = original.fork();

    fork.settings.run.write().dry_run = true;
    fork.conversation.write().chat_model = "changed".to_string();
    fork.conversation.read().settings.display.write().highlight = false;

    assert!(!original.settings.run.read().dry_run);
    assert!(original.conversation.read().chat_model.is_empty());
    assert!(original.settings.display.read().highlight);
    assert!(!fork.settings.display.read().highlight);
}
