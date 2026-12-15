//! The agent a conversation talks with: outside of a session, `Conversation::role`; in one, the
//! session keeps it.
use crate::chat::agents::{agent_text, has_agent, is_built_in};
use crate::chat::{Conversation, Role, RoleLike};
use crate::client::Model;
use crate::config::{ensure_parent_exists, paths};
use crate::utils::edit_file;
use crate::utils::icons::OK;

use anyhow::{Result, anyhow, bail};
use inquire::validator::Validation;
use inquire::{Confirm, Text};

/// The agent that `--prompt` makes, until `:agent save` names it.
pub const TEMP_AGENT_NAME: &str = "%%";

impl Conversation {
    pub fn use_prompt(&mut self, prompt: &str) -> Result<()> {
        let mut agent = Role::new(TEMP_AGENT_NAME, prompt);
        agent.set_model(self.current_model().clone());
        self.use_agent_obj(agent)
    }

    pub fn use_agent(&mut self, name: &str) -> Result<()> {
        let agent = self.retrieve_agent(name)?;
        self.use_agent_obj(agent)
    }

    pub fn use_agent_obj(&mut self, agent: Role) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            session.guard_empty()?;
            session.set_role(agent);
        } else {
            self.role = Some(agent);
        }
        Ok(())
    }

    /// The name of the agent in use, in the session or outside of it.
    pub fn agent_name(&self) -> Option<&str> {
        let name = match &self.session {
            Some(session) => session.role_name(),
            None => self.role.as_ref().map(|v| v.name()),
        };
        name.filter(|v| !v.is_empty())
    }

    /// The agents that the one in use may call, as its file lists them.
    pub fn agent_delegates(&self) -> Vec<String> {
        let Some(name) = self.agent_name() else {
            return vec![];
        };
        let text = agent_text(name).unwrap_or_default();
        Role::new(name, &text).delegates().to_vec()
    }

    pub fn agent_info(&self) -> Result<String> {
        if let Some(session) = &self.session {
            if session.role_name().is_some() {
                Ok(session.to_role().export())
            } else {
                bail!("The session has no agent")
            }
        } else if let Some(agent) = &self.role {
            Ok(agent.export())
        } else {
            bail!("No agent")
        }
    }

    pub fn exit_agent(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            session.guard_empty()?;
            session.clear_role();
        } else if self.role.take().is_some() {
            self.tool_registry.write().active_toolkits.clear();
        }
        Ok(())
    }

    /// With its model and reasoning, or else the current ones.
    pub fn retrieve_agent(&self, name: &str) -> Result<Role> {
        let Some(text) = agent_text(name) else {
            bail!("Unknown agent `{name}`");
        };
        let mut agent = Role::new(name, &text);
        let current_model = self.current_model().clone();
        let mut model = match agent.model_id() {
            Some(id) if id != current_model.id() => {
                Model::retrieve_model(&self.settings.providers.read(), id)?
            }
            Some(_) => current_model,
            None => {
                if agent.temperature().is_none() {
                    agent.set_temperature(self.temperature);
                }
                if agent.top_p().is_none() {
                    agent.set_top_p(self.top_p);
                }
                current_model
            }
        };
        if let Some(reasoning) = agent.reasoning() {
            model.data_mut().reasoning = Some(reasoning.clone());
        }
        agent.set_model(model);
        Ok(agent)
    }

    pub fn new_agent(&mut self, name: &str) -> Result<()> {
        let create = Confirm::new("Create a new agent?")
            .with_default(true)
            .prompt()?;
        if !create {
            bail!("No agent");
        }
        self.upsert_agent(name)
    }

    pub fn edit_agent(&mut self) -> Result<()> {
        let name = match self.session.as_ref() {
            Some(session) if !session.is_empty() => {
                bail!("The session has messages: its agent can no longer change")
            }
            Some(session) => session.role_name().map(|v| v.to_string()),
            None => self.role.as_ref().map(|v| v.name().to_string()),
        };
        let name = name
            .filter(|v| v != TEMP_AGENT_NAME)
            .ok_or_else(|| anyhow!("No agent to edit: `:agent save` names this one first"))?;
        self.upsert_agent(&name)?;
        self.use_agent(&name)
    }

    /// A built-in agent is copied to the folder of the user first: the copy replaces it.
    pub fn upsert_agent(&mut self, name: &str) -> Result<()> {
        let path = paths::agent_file(name);
        ensure_parent_exists(&path)?;
        if !path.exists()
            && is_built_in(name)
            && let Some(text) = agent_text(name)
        {
            std::fs::write(&path, text)?;
        }
        let editor = self.settings.repl.read().editor()?;
        edit_file(&editor, &path)?;
        if self.working_mode.is_repl() {
            println!("{OK} Saved the agent to '{}'.", path.display());
        }
        Ok(())
    }

    pub fn save_agent(&mut self, name: Option<&str>) -> Result<()> {
        let Some(agent) = &self.role else {
            bail!("No agent")
        };
        let mut name = name.unwrap_or(agent.name()).to_string();
        if name == TEMP_AGENT_NAME {
            name = Text::new("Agent name:")
                .with_validator(|input: &str| {
                    let input = input.trim();
                    if input.is_empty() {
                        Ok(Validation::Invalid("This name is required".into()))
                    } else if input.contains('%') || input.contains(['/', '\\']) {
                        Ok(Validation::Invalid(
                            "Use letters, digits, `-` or `_`".into(),
                        ))
                    } else {
                        Ok(Validation::Valid)
                    }
                })
                .prompt()?;
        }
        let path = paths::agent_file(&name);
        let is_repl = self.working_mode.is_repl();
        if let Some(agent) = self.role.as_mut() {
            agent.save(&name, &path, is_repl)?;
        }
        Ok(())
    }

    /// The system prompt of an agent, without the rest of it.
    pub fn agent_prompt(name: &str) -> Result<String> {
        let Some(text) = agent_text(name) else {
            bail!("Unknown agent `{name}`");
        };
        Ok(Role::new(name, &text).prompt().to_string())
    }

    pub fn has_agent(name: &str) -> bool {
        has_agent(name)
    }
}
