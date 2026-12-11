//! Agents: a role with its own tools, documents, variables and conversation starters.
//! `Agent` is defined here; each file adds one concern.

mod catalog;
mod config;
mod definition;
mod loading;
mod role;
#[cfg(test)]
mod tests;
mod variables;

use self::config::{apply_agent_reasoning, resolve_default_agent_model};
use self::definition::{AgentDefinition, AgentVariable};
use crate::client::Model;
use crate::config::paths;
use crate::function::Functions;
use crate::rag::Rag;

use anyhow::Result;
use indexmap::IndexMap;
use serde_json::json;

use std::sync::Arc;

pub use self::catalog::{
    complete_agent_variables, internal_agent_role, is_internal_agent_name, list_agents,
};
pub use self::config::AgentConfig;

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
        value["agent_dir"] = paths::agent_dir(&self.name).display().to_string().into();
        value["tools_dir"] = paths::agent_tools_dir(&self.name)
            .display()
            .to_string()
            .into();
        value["config_file"] = paths::agent_config_file(&self.name)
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

    pub fn agent_prelude(&self) -> Option<&str> {
        self.config.agent_prelude.as_deref()
    }

    pub fn stream(&self) -> Option<bool> {
        self.config.stream
    }

    #[cfg(test)]
    pub fn set_stream(&mut self, value: Option<bool>) {
        self.config.stream = value;
    }
}
