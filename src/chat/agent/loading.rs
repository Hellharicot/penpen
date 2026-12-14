//! Loading an agent: its definition, config, variables and tools.
use super::{
    Agent, AgentConfig, AgentDefinition, AgentVariable, AgentVariables, apply_agent_reasoning,
    resolve_default_agent_model,
};
use crate::chat::AppContext;
use crate::client::Model;
use crate::config::paths;
use crate::utils::IS_STDOUT_TERMINAL;
use crate::utils::icons::WORKING;

use anyhow::{Result, bail};
use indexmap::IndexMap;
use inquire::Text;
use inquire::validator::Validation;

impl Agent {
    pub fn init(config: &AppContext, name: &str) -> Result<Self> {
        let definition_file_path = paths::agent_card_file(name);
        if !definition_file_path.exists() {
            bail!("Unknown agent `{name}`");
        }
        let config_path = paths::agent_config_file(name);
        let mut agent_config = if config_path.exists() {
            AgentConfig::load(&config_path)?
        } else {
            AgentConfig::new(&config.conversation.read())
        };
        if agent_config.agent_prelude.is_none() {
            agent_config.agent_prelude = config.settings.start.read().agent_session.clone();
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
                Some(model_id) => {
                    Model::retrieve_model(&config.settings.providers.read(), model_id)?
                }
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

        Ok(Self {
            name: name.to_string(),
            config: agent_config,
            definition,
            shared_variables: Default::default(),
            session_variables: None,
            shared_dynamic_instructions: None,
            session_dynamic_instructions: None,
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
                            println!("{WORKING} Init agent variables...");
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
