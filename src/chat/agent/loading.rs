//! Loading an agent: its definition, config, variables, tools and documents.
use super::{
    Agent, AgentConfig, AgentDefinition, AgentVariable, AgentVariables, apply_agent_reasoning,
    resolve_default_agent_model,
};
use crate::chat::AppContext;
use crate::client::{Model, ModelType};
use crate::config::paths;
use crate::function::Functions;
use crate::rag::Rag;
use crate::utils::{AbortSignal, IS_STDOUT_TERMINAL, is_url, safe_join_path};

use anyhow::{Result, anyhow, bail};
use indexmap::IndexMap;
use inquire::validator::Validation;
use inquire::{Confirm, Text};

use std::sync::Arc;

impl Agent {
    pub async fn init(config: &AppContext, name: &str, abort_signal: AbortSignal) -> Result<Self> {
        let agent_dir = paths::agent_dir(name);
        let definition_file_path = paths::agent_card_file(name);
        if !definition_file_path.exists() {
            bail!("Unknown agent `{name}`");
        }
        let rag_path = paths::agent_rag_file(name, DEFAULT_AGENT_NAME);
        let config_path = paths::agent_config_file(name);
        let mut agent_config = if config_path.exists() {
            AgentConfig::load(&config_path)?
        } else {
            AgentConfig::new(&config.conversation.read())
        };
        if agent_config.agent_prelude.is_none() {
            agent_config.agent_prelude = config.settings.repl.read().agent_prelude.clone();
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
            let config = config.conversation.read();
            match agent_config.model_id.as_ref() {
                Some(model_id) => Model::retrieve_model(
                    &config.settings.providers.read(),
                    model_id,
                    ModelType::Chat,
                )?,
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
            Some(Arc::new(Rag::load(
                &config.settings.rag_context(),
                DEFAULT_AGENT_NAME,
                &rag_path,
            )?))
        } else if !definition.documents.is_empty() && !config.conversation.read().info_flag {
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
                let rag = Rag::init(
                    &config.settings.rag_context(),
                    "rag",
                    &rag_path,
                    &document_paths,
                    abort_signal,
                )
                .await?;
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
}

pub(super) const DEFAULT_AGENT_NAME: &str = "rag";
