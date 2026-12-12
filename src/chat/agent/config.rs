//! An agent's `config.yaml`, with environment overrides, and the model it runs.
use super::{AgentVariables, internal_agent_role};
use crate::chat::Conversation;
use crate::client::{Model, ModelType};
use crate::config::env::{read_env_bool, read_env_value};
use crate::utils::normalize_env_name;

use anyhow::{Context, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use std::env;
use std::fs::read_to_string;
use std::path::Path;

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
    pub fn new(config: &Conversation) -> Self {
        Self {
            use_tools: config.use_tools.clone(),
            agent_prelude: config.settings.repl.read().agent_prelude.clone(),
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

    pub(super) fn load_envs(&mut self, name: &str) {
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

/// Applies the agent config's `reasoning` field to the resolved model, for **any**
/// agent (harness or not). The agent config is the most specific layer: its
/// `reasoning`, when present, takes priority over the one set on the model
/// (global config, models.yaml).
pub(super) fn apply_agent_reasoning(model: &mut Model, agent_config: &AgentConfig) {
    if let Some(reasoning) = &agent_config.reasoning {
        model.data_mut().reasoning = Some(reasoning.clone());
    }
}

/// Default model of an agent without an explicit `model`: a harness agent
/// `%role%` (reserved name) uses `dev_model` (falling back on `chat_model`);
/// any other agent keeps the current model.
///
/// `reasoning` does not depend on this choice: `apply_agent_reasoning` (called in
/// `Agent::init`) applies it to any resolved model, whatever the role.
pub(super) fn resolve_default_agent_model(config: &Conversation, name: &str) -> Result<Model> {
    if internal_agent_role(name).is_some() {
        let dev_model_id = config.dev_model_id().to_string();
        Model::retrieve_model(
            &config.settings.providers.read(),
            &dev_model_id,
            ModelType::Chat,
        )
    } else {
        Ok(config.current_model().clone())
    }
}
