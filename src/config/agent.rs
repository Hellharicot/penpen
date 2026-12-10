use super::AGENT_CARD_FILE_NAME;
use super::{
    Arc, Config, Confirm, GlobalConfig, HashMap, IndexMap, MESSAGES_FILE_NAME, ModelType, Rag,
    Role, RoleLike, anyhow, bail, env, json, read_env_bool, read_env_value,
};
use crate::utils::{
    AbortSignal, IS_STDOUT_TERMINAL, interpolate_variables, is_url, normalize_env_name,
    safe_join_path,
};

use crate::{
    client::Model,
    function::{Functions, run_llm_function},
};

use anyhow::{Context, Result};
use inquire::{Text, validator::Validation};
use std::{fs::read_to_string, path::Path};

use serde::{Deserialize, Serialize};

const DEFAULT_AGENT_NAME: &str = "rag";

pub type AgentVariables = IndexMap<String, String>;

#[derive(Debug, Clone)]
pub struct Agent {
    name: String,
    config: AgentConfig,
    definition: AgentDefinition,
    shared_variables: AgentVariables,
    session_variables: Option<AgentVariables>,
    shared_dynamic_instructions: Option<String>,
    session_dynamic_instructions: Option<String>,
    functions: Functions,
    rag: Option<Arc<Rag>>,
    model: Model,
}

impl Agent {
    #[cfg(test)]
    pub fn mock() -> Self {
        Self::mock_with_config(AgentConfig::default())
    }

    #[cfg(test)]
    pub fn mock_with_config(config: AgentConfig) -> Self {
        Self {
            name: "mock".to_string(),
            config,
            definition: AgentDefinition::default(),
            shared_variables: IndexMap::new(),
            session_variables: None,
            shared_dynamic_instructions: None,
            session_dynamic_instructions: None,
            functions: Functions::default(),
            rag: None,
            model: Model::default(),
        }
    }

    pub async fn init(
        config: &GlobalConfig,
        name: &str,
        abort_signal: AbortSignal,
    ) -> Result<Self> {
        let agent_dir = Config::agent_dir(name);
        let definition_file_path = Config::agent_card_file(name);
        if !definition_file_path.exists() {
            bail!("Unknown agent `{name}`");
        }
        let rag_path = Config::agent_rag_file(name, DEFAULT_AGENT_NAME);
        let config_path = Config::agent_config_file(name);
        let mut agent_config = if config_path.exists() {
            AgentConfig::load(&config_path)?
        } else {
            AgentConfig::new(&config.read())
        };
        if agent_config.agent_prelude.is_none() {
            agent_config.agent_prelude = config.read().agent_prelude.clone();
        }
        let definition = AgentDefinition::load(&definition_file_path)?;
        if (agent_config.use_tools.is_none()
            || (!config_path.exists() && definition.use_tools.is_some()))
            && let Some(use_tools) = &definition.use_tools
        {
            agent_config.use_tools = Some(use_tools.clone());
        }
        agent_config.load_envs(&definition.name);

        let mut model = {
            let config = config.read();
            match agent_config.model_id.as_ref() {
                Some(model_id) => Model::retrieve_model(&config, model_id, ModelType::Chat)?,
                None => {
                    if agent_config.temperature.is_none() {
                        agent_config.temperature = config.temperature;
                    }
                    if agent_config.top_p.is_none() {
                        agent_config.top_p = config.top_p;
                    }
                    resolve_default_agent_model(&config, name)?
                }
            }
        };
        apply_agent_reasoning(&mut model, &agent_config);

        let rag = if rag_path.exists() {
            Some(Arc::new(Rag::load(config, DEFAULT_AGENT_NAME, &rag_path)?))
        } else if !definition.documents.is_empty() && !config.read().info_flag {
            let mut ans = false;
            if *IS_STDOUT_TERMINAL {
                ans = Confirm::new("The agent has the documents, init RAG?")
                    .with_default(true)
                    .prompt()?;
            }
            if ans {
                let mut document_paths = vec![];
                for path in &definition.documents {
                    if is_url(path) {
                        document_paths.push(path.to_string());
                    } else {
                        let new_path = safe_join_path(&agent_dir, path)
                            .ok_or_else(|| anyhow!("Invalid document path: '{path}'"))?;
                        document_paths.push(new_path.display().to_string())
                    }
                }
                let rag =
                    Rag::init(config, "rag", &rag_path, &document_paths, abort_signal).await?;
                Some(Arc::new(rag))
            } else {
                None
            }
        } else {
            None
        };

        Ok(Self {
            name: name.to_string(),
            config: agent_config,
            definition,
            shared_variables: Default::default(),
            session_variables: None,
            shared_dynamic_instructions: None,
            session_dynamic_instructions: None,
            functions: Functions::default(),
            rag,
            model,
        })
    }

    pub fn init_agent_variables(
        agent_variables: &[AgentVariable],
        variables: &AgentVariables,
        no_interaction: bool,
    ) -> Result<AgentVariables> {
        let mut output = IndexMap::new();
        if agent_variables.is_empty() {
            return Ok(output);
        }
        let mut printed = false;
        let mut unset_variables = vec![];
        for agent_variable in agent_variables {
            let key = agent_variable.name.clone();
            match variables.get(&key) {
                Some(value) => {
                    output.insert(key, value.clone());
                }
                None => {
                    if let Some(value) = agent_variable.default.clone() {
                        output.insert(key, value);
                        continue;
                    }
                    if no_interaction {
                        continue;
                    }
                    if *IS_STDOUT_TERMINAL {
                        if !printed {
                            println!("⚙ Init agent variables...");
                            printed = true;
                        }
                        let value = Text::new(&format!(
                            "{} ({}):",
                            agent_variable.name, agent_variable.description
                        ))
                        .with_validator(|input: &str| {
                            if input.trim().is_empty() {
                                Ok(Validation::Invalid("This field is required".into()))
                            } else {
                                Ok(Validation::Valid)
                            }
                        })
                        .prompt()?;
                        output.insert(key, value);
                    } else {
                        unset_variables.push(agent_variable)
                    }
                }
            }
        }
        if !unset_variables.is_empty() {
            bail!(
                "The following agent variables are required:\n{}",
                unset_variables
                    .iter()
                    .map(|v| format!("  - {}: {}", v.name, v.description))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        }
        Ok(output)
    }

    pub fn export(&self) -> Result<String> {
        let mut value = json!({});
        value["name"] = json!(self.name());
        let variables = self.variables();
        if !variables.is_empty() {
            value["variables"] = serde_json::to_value(variables)?;
        }
        value["config"] = json!(self.config);
        let mut definition = self.definition.clone();
        definition.instructions = self.interpolated_instructions();
        value["definition"] = json!(definition);
        value["agent_dir"] = Config::agent_dir(&self.name).display().to_string().into();
        value["tools_dir"] = Config::agent_tools_dir(&self.name)
            .display()
            .to_string()
            .into();
        value["config_file"] = Config::agent_config_file(&self.name)
            .display()
            .to_string()
            .into();
        let data = serde_yaml_ng::to_string(&value)?;
        Ok(data)
    }

    pub fn banner(&self) -> String {
        self.definition.banner()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn functions(&self) -> &Functions {
        &self.functions
    }

    pub fn rag(&self) -> Option<Arc<Rag>> {
        self.rag.clone()
    }

    pub fn conversation_staters(&self) -> &[String] {
        &self.definition.conversation_starters
    }

    pub fn interpolated_instructions(&self) -> String {
        let mut output = self
            .session_dynamic_instructions
            .clone()
            .or_else(|| self.shared_dynamic_instructions.clone())
            .or_else(|| self.config.instructions.clone())
            .unwrap_or_else(|| self.definition.instructions.clone());
        for (k, v) in self.variables() {
            output = output.replace(&format!("{{{{{k}}}}}"), v)
        }
        interpolate_variables(&mut output);
        output
    }

    pub fn agent_prelude(&self) -> Option<&str> {
        self.config.agent_prelude.as_deref()
    }

    pub fn variables(&self) -> &AgentVariables {
        match &self.session_variables {
            Some(variables) => variables,
            None => &self.shared_variables,
        }
    }

    pub fn variable_envs(&self) -> HashMap<String, String> {
        self.variables()
            .iter()
            .map(|(k, v)| {
                (
                    format!("LLM_AGENT_VAR_{}", normalize_env_name(k)),
                    v.clone(),
                )
            })
            .collect()
    }

    pub fn config_variables(&self) -> &AgentVariables {
        &self.config.variables
    }

    pub fn stream(&self) -> Option<bool> {
        self.config.stream
    }

    #[cfg(test)]
    pub fn set_stream(&mut self, value: Option<bool>) {
        self.config.stream = value;
    }

    pub fn shared_variables(&self) -> &AgentVariables {
        &self.shared_variables
    }

    pub fn set_shared_variables(&mut self, shared_variables: AgentVariables) {
        self.shared_variables = shared_variables;
    }

    pub fn set_session_variables(&mut self, session_variables: AgentVariables) {
        self.session_variables = Some(session_variables);
    }

    pub fn defined_variables(&self) -> &[AgentVariable] {
        &self.definition.variables
    }

    pub fn exit_session(&mut self) {
        self.session_variables = None;
        self.session_dynamic_instructions = None;
    }

    pub fn is_dynamic_instructions(&self) -> bool {
        self.definition.dynamic_instructions
    }

    pub fn update_shared_dynamic_instructions(&mut self, force: bool) -> Result<()> {
        if self.is_dynamic_instructions() && (force || self.shared_dynamic_instructions.is_none()) {
            self.shared_dynamic_instructions = Some(self.run_instructions_fn()?);
        }
        Ok(())
    }

    pub fn update_session_dynamic_instructions(&mut self, value: Option<String>) -> Result<()> {
        if self.is_dynamic_instructions() {
            let value = match value {
                Some(v) => v,
                None => self.run_instructions_fn()?,
            };
            self.session_dynamic_instructions = Some(value);
        }
        Ok(())
    }

    fn run_instructions_fn(&self) -> Result<String> {
        let (exit_code, value) = run_llm_function(
            self.name().to_string(),
            vec!["_instructions".into(), "{}".into()],
            self.variable_envs(),
        )?;
        match (exit_code, value) {
            (0, Some(v)) => Ok(v),
            (0, None) => bail!("No return value from '_instructions' function"),
            (exit_code, _) => bail!("Tool call exit with {exit_code}"),
        }
    }
}

impl RoleLike for Agent {
    fn to_role(&self) -> Role {
        let prompt = self.interpolated_instructions();
        let mut role = Role::new("", &prompt);
        role.sync(self);
        role
    }

    fn model(&self) -> &Model {
        &self.model
    }

    fn temperature(&self) -> Option<f64> {
        self.config.temperature
    }

    fn top_p(&self) -> Option<f64> {
        self.config.top_p
    }

    fn use_tools(&self) -> Option<String> {
        self.config.use_tools.clone()
    }

    fn set_model(&mut self, model: Model) {
        self.config.model_id = Some(model.id());
        self.model = model;
    }

    fn set_temperature(&mut self, value: Option<f64>) {
        self.config.temperature = value;
    }

    fn set_top_p(&mut self, value: Option<f64>) {
        self.config.top_p = value;
    }

    fn set_use_tools(&mut self, value: Option<String>) {
        self.config.use_tools = value;
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AgentConfig {
    #[serde(rename(serialize = "model", deserialize = "model"))]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_tools: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_prelude: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub variables: AgentVariables,
}

impl AgentConfig {
    pub fn new(config: &Config) -> Self {
        Self {
            use_tools: config.use_tools.clone(),
            agent_prelude: config.agent_prelude.clone(),
            ..Default::default()
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let contents = read_to_string(path)
            .with_context(|| format!("Failed to read agent config file at '{}'", path.display()))?;
        let config: Self = serde_yaml_ng::from_str(&contents)
            .with_context(|| format!("Failed to load agent config at '{}'", path.display()))?;
        Ok(config)
    }

    fn load_envs(&mut self, name: &str) {
        let with_prefix = |v: &str| normalize_env_name(&format!("{name}_{v}"));

        if let Some(v) = read_env_value::<String>(&with_prefix("model")) {
            self.model_id = v;
        }
        if let Some(v) = read_env_value::<f64>(&with_prefix("temperature")) {
            self.temperature = v;
        }
        if let Some(v) = read_env_value::<f64>(&with_prefix("top_p")) {
            self.top_p = v;
        }
        if let Ok(v) = env::var(with_prefix("reasoning"))
            && let Ok(v) = serde_json::from_str(&v)
        {
            self.reasoning = Some(v);
        }
        if let Some(v) = read_env_value::<String>(&with_prefix("use_tools")) {
            self.use_tools = v;
        }
        if let Some(Some(v)) = read_env_bool(&with_prefix("stream")) {
            self.stream = Some(v);
        }
        if let Some(v) = read_env_value::<String>(&with_prefix("agent_prelude")) {
            self.agent_prelude = v;
        }
        if let Some(v) = read_env_value::<String>(&with_prefix("instructions")) {
            self.instructions = v;
        }
        if let Ok(v) = env::var(with_prefix("variables"))
            && let Ok(v) = serde_json::from_str(&v)
        {
            self.variables = v;
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AgentDefinition {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub use_tools: Option<String>,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub dynamic_instructions: bool,
    #[serde(default)]
    pub variables: Vec<AgentVariable>,
    #[serde(default)]
    pub conversation_starters: Vec<String>,
    #[serde(default)]
    pub documents: Vec<String>,
}

impl AgentDefinition {
    pub fn load(path: &Path) -> Result<Self> {
        let contents = read_to_string(path)
            .with_context(|| format!("Failed to read agent index file at '{}'", path.display()))?;
        let definition: Self = serde_yaml_ng::from_str(&contents)
            .with_context(|| format!("Failed to load agent index at '{}'", path.display()))?;
        Ok(definition)
    }

    fn banner(&self) -> String {
        let AgentDefinition {
            name,
            description,
            version,
            conversation_starters,
            ..
        } = self;
        let starters = if conversation_starters.is_empty() {
            String::new()
        } else {
            let starters = conversation_starters
                .iter()
                .map(|v| format!("- {v}"))
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                r#"

## Conversation Starters
{starters}"#
            )
        };
        format!(
            r#"# {name} {version}
{description}{starters}"#
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AgentVariable {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(skip_deserializing, default)]
    pub value: String,
}

/// Applique le champ `reasoning` de la config agent au modèle résolu, pour **tout**
/// agent (harnais ou non). La config agent est la couche la plus spécifique : son
/// `reasoning`, quand il est présent, prime sur celui défini sur le modèle
/// (config globale models.yaml).
fn apply_agent_reasoning(model: &mut Model, agent_config: &AgentConfig) {
    if let Some(reasoning) = &agent_config.reasoning {
        model.data_mut().reasoning = Some(reasoning.clone());
    }
}

/// Modèle par défaut d'un agent sans `model` explicite (étape 13) : un agent harnais
/// `%role%` (nom réservé) utilise `dev_model` (fallback `chat_model`, décision Q2) ;
/// un agent libre conserve le modèle courant.
///
/// Cause racine (OBJ-2) de l'ignorage passé du champ `reasoning` hors harnais : la
/// résolution du modèle par défaut était conditionnée à `harness_role(name).is_some()`,
/// ce qui restreignait l'application effective du champ `reasoning` de la config agent
/// aux seuls agents du harnais. Depuis T-1, le `reasoning` est appliqué à tout modèle
/// résolu via `apply_agent_reasoning` (appelé dans `Agent::init`), indépendamment du rôle.
fn resolve_default_agent_model(config: &Config, name: &str) -> Result<Model> {
    if harness_role(name).is_some() {
        let dev_model_id = config.dev_model_id().to_string();
        Model::retrieve_model(config, &dev_model_id, ModelType::Chat)
    } else {
        Ok(config.current_model().clone())
    }
}

/// Vrai si le nom est un espace de noms réservé au harnais (`%role%`).
pub fn is_reserved_agent_name(name: &str) -> bool {
    harness_role(name).is_some()
}

fn list_agents_from(agents_dir: &Path) -> Vec<String> {
    let mut agents = std::collections::BTreeSet::new();

    if let Ok(entries) = std::fs::read_dir(agents_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && path.join(AGENT_CARD_FILE_NAME).is_file()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                // Les noms `%...%` sont réservés au harnais : non listables (étape 12).
                if !is_reserved_agent_name(name) {
                    agents.insert(name.to_string());
                }
            }
        }
    }

    let agents_file = agents_dir.join("agents.txt");
    if let Ok(contents) = read_to_string(agents_file) {
        for line in contents.lines() {
            let name = line.trim();
            if !name.is_empty() && !is_reserved_agent_name(name) {
                agents.insert(name.to_string());
            }
        }
    }

    agents.into_iter().collect()
}

pub fn list_agents() -> Vec<String> {
    list_agents_from(&Config::agents_dir())
}

/// Extrait le rôle d'un nom d'agent harnais de la forme `%role%`.
/// Retourne `None` si le nom n'est pas un espace de noms réservé bien formé.
pub fn harness_role(name: &str) -> Option<&str> {
    name.strip_prefix('%')
        .and_then(|s| s.strip_suffix('%'))
        .filter(|role| !role.is_empty() && !role.contains('%'))
}

/// Source résolue d'un agent harnais `%role%`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessAgentSource {
    /// Surcharge utilisateur depuis `~/.config/penpen/agents/%role%/` (prioritaire).
    UserOverride,
    /// Assets embarqués dans le binaire (`assets/harness`, décision Q4).
    Embedded,
}

/// Résout un agent harnais `%role%` contre un répertoire d'agents donné :
/// surcharge utilisateur prioritaire, sinon fallback sur les assets embarqués.
/// Retourne `(source, agent_card, messages)` ou `None` si le rôle est inconnu.
pub fn resolve_harness_agent_with(
    agents_dir: &Path,
    name: &str,
) -> Option<(HarnessAgentSource, String, String)> {
    let role = harness_role(name)?;
    let card_path = agents_dir.join(name).join(AGENT_CARD_FILE_NAME);
    if card_path.is_file() {
        let card = read_to_string(&card_path).ok()?;
        let messages_path = agents_dir.join(name).join(MESSAGES_FILE_NAME);
        let messages = read_to_string(&messages_path).unwrap_or_default();
        Some((HarnessAgentSource::UserOverride, card, messages))
    } else {
        let card = crate::harness::assets::agent_card(role)?;
        let messages = crate::harness::assets::agent_messages(role)?;
        Some((
            HarnessAgentSource::Embedded,
            card.to_string(),
            messages.to_string(),
        ))
    }
}

/// Résout un agent harnais `%role%` : surcharge `~/.config/penpen/agents/%role%/`
/// prioritaire, fallback sur les assets embarqués (étape 11).
pub fn resolve_harness_agent(name: &str) -> Option<(HarnessAgentSource, String, String)> {
    resolve_harness_agent_with(&Config::agents_dir(), name)
}

/// Résout la configuration d'un agent harnais `%role%` depuis
/// `agents_dir()/<name>/config.yaml` (via `Config::agent_config_file`), avec
/// application des variables d'environnement `%ROLE%_MODEL` etc.
/// Retourne `None` si le nom n'est pas réservé ou si le fichier n'existe pas.
#[cfg(test)]
pub fn resolve_harness_agent_config(name: &str) -> Option<AgentConfig> {
    harness_role(name)?;
    let path = Config::agent_config_file(name);
    if !path.is_file() {
        return None;
    }
    let mut config = AgentConfig::load(&path).ok()?;
    config.load_envs(name);
    Some(config)
}

pub fn complete_agent_variables(agent_name: &str) -> Vec<(String, Option<String>)> {
    let index_path = Config::agent_card_file(agent_name);
    if !index_path.exists() {
        return vec![];
    }
    let Ok(definition) = AgentDefinition::load(&index_path) else {
        return vec![];
    };
    definition
        .variables
        .iter()
        .map(|v| {
            let description = match &v.default {
                Some(default) => format!("{} [default: {default}]", v.description),
                None => v.description.clone(),
            };
            (format!("{}=", v.name), Some(description))
        })
        .collect()
}

#[cfg(test)]
mod harness_resolution_tests {
    use super::{
        AGENT_CARD_FILE_NAME, AgentConfig, HarnessAgentSource, apply_agent_reasoning, harness_role,
        is_reserved_agent_name, list_agents_from, resolve_default_agent_model,
        resolve_harness_agent_config, resolve_harness_agent_with,
    };
    use crate::config::{Config, MESSAGES_FILE_NAME, Model, WorkingMode, normalize_env_name};
    use crate::harness::assets::HARNESS_ROLES;

    #[test]
    fn diag_agent_config_resolution() {
        use crate::utils::get_env_name;
        let tmp = std::env::temp_dir().join(format!("penpen-diag-{}", std::process::id()));
        let agent_dir = tmp.join("agents").join("%specifier%");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(agent_dir.join("config.yaml"), "model: test:model-x\n").unwrap();

        let env_name = get_env_name("config_dir");
        eprintln!("[diag] get_env_name(\"config_dir\") = {env_name}");
        unsafe { std::env::set_var(&env_name, &tmp) };

        let config_dir = Config::config_dir();
        let agents_dir = Config::agents_dir();
        let agent_dir_resolved = Config::agent_dir("%specifier%");
        let config_file = Config::agent_config_file("%specifier%");
        let expected = tmp.join("agents").join("%specifier%").join("config.yaml");

        eprintln!(
            "[diag] Config::config_dir()               = {}",
            config_dir.display()
        );
        eprintln!(
            "[diag] Config::agents_dir()               = {}",
            agents_dir.display()
        );
        eprintln!(
            "[diag] Config::agent_dir(\"%specifier%\")    = {}",
            agent_dir_resolved.display()
        );
        eprintln!(
            "[diag] Config::agent_config_file(\"%specifier%\") = {}",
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

        let resolved = resolve_harness_agent_config("%specifier%");
        eprintln!(
            "[diag] resolve_harness_agent_config(\"%specifier%\").model_id = {:?}",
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
    fn harness_role_parses_reserved_names() {
        assert_eq!(harness_role("%dev%"), Some("dev"));
        assert_eq!(harness_role("dev"), None);
        assert_eq!(harness_role("%dev"), None);
        assert_eq!(harness_role("%%"), None);
        assert_eq!(harness_role("%a%b%"), None);
    }

    #[test]
    fn all_ten_roles_resolve_from_embedded_assets() {
        let empty_dir = std::env::temp_dir().join("penpen-test-no-such-agents-dir");
        for role in HARNESS_ROLES {
            let name = format!("%{role}%");
            let (source, card, messages) =
                resolve_harness_agent_with(&empty_dir, &name).expect("role must resolve");
            assert_eq!(source, HarnessAgentSource::Embedded);
            assert!(card.contains("name:"), "card for {role}");
            assert!(!messages.is_empty(), "messages for {role}");
        }
    }

    #[test]
    fn unknown_role_does_not_resolve() {
        let empty_dir = std::env::temp_dir().join("penpen-test-no-such-agents-dir");
        assert!(resolve_harness_agent_with(&empty_dir, "%nope%").is_none());
        assert!(resolve_harness_agent_with(&empty_dir, "plain").is_none());
    }

    fn test_config_with_models() -> Config {
        use crate::client::{ClientConfig, ModelData};

        let mut config = Config::default();
        config.chat_model = "openai:gpt-4o".into();
        config.dev_model = Some("openai:gpt-4o-mini".into());
        config.working_mode = WorkingMode::Repl;
        config.model = Model::new("openai", "gpt-4o");
        let openai_config = match ClientConfig::default() {
            ClientConfig::OpenAIConfig(mut c) => {
                c.models = vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")];
                ClientConfig::OpenAIConfig(c)
            }
            other => other,
        };
        config.clients = vec![openai_config];
        config
    }

    #[test]
    fn harness_agent_without_model_uses_dev_model() {
        let config = test_config_with_models();
        let model = resolve_default_agent_model(&config, "%dev%").unwrap();
        assert_eq!(model.id(), "openai:gpt-4o-mini");
    }

    #[test]
    fn harness_agent_without_model_falls_back_to_chat_model() {
        let mut config = test_config_with_models();
        config.dev_model = None;
        let model = resolve_default_agent_model(&config, "%tester%").unwrap();
        assert_eq!(model.id(), "openai:gpt-4o");
    }

    #[test]
    fn free_agent_without_model_keeps_current_model() {
        let config = test_config_with_models();
        let model = resolve_default_agent_model(&config, "my-agent").unwrap();
        assert_eq!(model.id(), "openai:gpt-4o");
    }

    #[test]
    fn list_agents_excludes_reserved_names() {
        let dir = std::env::temp_dir().join(format!("penpen-test-list-{}", std::process::id()));
        let free_dir = dir.join("free-agent");
        let reserved_dir = dir.join("%dev%");
        std::fs::create_dir_all(&free_dir).unwrap();
        std::fs::create_dir_all(&reserved_dir).unwrap();
        std::fs::write(free_dir.join(AGENT_CARD_FILE_NAME), "name: free\n").unwrap();
        std::fs::write(reserved_dir.join(AGENT_CARD_FILE_NAME), "name: dev\n").unwrap();
        std::fs::write(dir.join("agents.txt"), "listed-free\n%tester%\n").unwrap();

        let agents = list_agents_from(&dir);
        assert!(agents.contains(&"free-agent".to_string()));
        assert!(agents.contains(&"listed-free".to_string()));
        assert!(!agents.iter().any(|a| is_reserved_agent_name(a)));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn harness_agent_config_absent_returns_none() {
        // Nom non réservé -> None, même si un fichier existait.
        assert!(resolve_harness_agent_config("plain-agent").is_none());
        // Nom réservé sans config.yaml -> None (répertoire temporaire vide).
        let dir =
            std::env::temp_dir().join(format!("penpen-test-cfg-absent-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("%dev%")).unwrap();
        unsafe { std::env::set_var("PENPEN_AGENTS_DIR", &dir) };
        assert!(resolve_harness_agent_config("%dev%").is_none());
        unsafe { std::env::remove_var("PENPEN_AGENTS_DIR") };
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn harness_agent_config_present_loads_model() {
        let dir =
            std::env::temp_dir().join(format!("penpen-test-cfg-present-{}", std::process::id()));
        let agent_dir = dir.join("%dev%");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(agent_dir.join("config.yaml"), "model: openai:gpt-4o-mini\n").unwrap();
        unsafe { std::env::set_var("PENPEN_AGENTS_DIR", &dir) };
        let config = resolve_harness_agent_config("%dev%").expect("config must resolve");
        assert_eq!(config.model_id.as_deref(), Some("openai:gpt-4o-mini"));
        unsafe { std::env::remove_var("PENPEN_AGENTS_DIR") };
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn free_agent_reasoning_high_is_applied_to_model() {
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
    fn agent_config_reasoning_overrides_model_reasoning() {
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
    fn model_reasoning_kept_when_agent_config_has_none() {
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
    fn diag_default_model_resolution_is_role_conditioned() {
        // Diagnostic (OBJ-2) : la résolution du modèle par défaut distingue les rôles
        // harnais `%role%` (dev_model) des agents libres (modèle courant). C'est cette
        // condition `harness_role(name).is_some()` qui restreignait auparavant
        // l'application effective du reasoning aux seuls agents du harnais.
        let config = test_config_with_models();
        let harness_model = resolve_default_agent_model(&config, "%dev%").unwrap();
        let free_model = resolve_default_agent_model(&config, "my-agent").unwrap();
        assert_eq!(harness_model.id(), "openai:gpt-4o-mini");
        assert_eq!(free_model.id(), "openai:gpt-4o");
    }

    #[test]
    fn harness_agent_specifier_keeps_custom_reasoning() {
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
    fn agent_config_deserializes_reasoning_yaml() {
        let yaml = "model: mistral:mistral-large-latest\nreasoning:\n  reasoning_effort: medium\n";
        let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(
            config.reasoning,
            Some(serde_json::json!({"reasoning_effort": "medium"}))
        );
    }

    #[test]
    fn agent_config_loads_reasoning_from_env() {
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
    fn reserved_names_are_detected() {
        assert!(is_reserved_agent_name("%dev%"));
        assert!(is_reserved_agent_name("%anything%"));
        assert!(!is_reserved_agent_name("dev"));
        assert!(!is_reserved_agent_name("%dev"));
        assert!(!is_reserved_agent_name("%%"));
    }

    #[test]
    fn user_override_takes_priority_over_embedded() {
        let dir = std::env::temp_dir().join(format!("penpen-test-override-{}", std::process::id()));
        let agent_dir = dir.join("%dev%");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(agent_dir.join(AGENT_CARD_FILE_NAME), "name: custom-dev\n").unwrap();
        std::fs::write(agent_dir.join(MESSAGES_FILE_NAME), "custom messages\n").unwrap();

        let (source, card, messages) =
            resolve_harness_agent_with(&dir, "%dev%").expect("override must resolve");
        assert_eq!(source, HarnessAgentSource::UserOverride);
        assert!(card.contains("custom-dev"));
        assert_eq!(messages, "custom messages\n");

        // Sans surcharge, on retombe sur l'embarqué.
        let (source, card, _) =
            resolve_harness_agent_with(&dir, "%tester%").expect("embedded must resolve");
        assert_eq!(source, HarnessAgentSource::Embedded);
        assert!(card.contains("name:"));

        std::fs::remove_dir_all(&dir).ok();
    }
}
