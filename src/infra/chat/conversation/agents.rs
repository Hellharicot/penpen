//! The agent the current session talks with.
use crate::domain::client::{ClientRuntime, Model};
use crate::domain::config::settings::{ProviderSettings, Shared, TuiSettings};
use crate::domain::conversation::agents::{AgentStore, check_agent_name};
use crate::domain::conversation::role::{Role, RoleLike};
use crate::domain::conversation::system_prompt::SystemEnv;
use crate::domain::ui_port::{self as ui, say};
use crate::infra::chat::Conversation;

use anyhow::{Context, Error, Result, anyhow, bail};

use std::path::PathBuf;
use std::sync::Arc;

/// The agent that `--prompt` makes, until `:agent save` names it.
pub const TEMP_AGENT_NAME: &str = "%%";

/// Snapshot of conversation state needed to load an agent without holding any lock.
pub struct AgentLoader {
    agent_store: Arc<dyn AgentStore>,
    client_runtime: Arc<dyn ClientRuntime>,
    system_env: Arc<dyn SystemEnv>,
    providers: Shared<ProviderSettings>,
    workdir: Option<PathBuf>,
    session_model: Option<Model>,
    base_model_id: String,
    cached_base_model: Option<Model>,
    fallback_model: Model,
    temperature: Option<f64>,
    top_p: Option<f64>,
}

impl AgentLoader {
    fn resolve_current_model(&self) -> Model {
        if let Some(model) = &self.session_model {
            return model.clone();
        }
        if self.base_model_id == self.fallback_model.id() {
            return self.fallback_model.clone();
        }
        if let Some(model) = &self.cached_base_model
            && model.id() == self.base_model_id
        {
            return model.clone();
        }
        match self
            .client_runtime
            .retrieve_model(&self.providers.read(), &self.base_model_id)
        {
            Ok(model) if model.id() == self.base_model_id => model,
            _ => self.fallback_model.clone(),
        }
    }

    /// Whether the conversation fields this snapshot depends on are unchanged.
    pub fn is_fresh(&self, conversation: &Conversation) -> bool {
        self.workdir == conversation.workdir
            && self.temperature == conversation.temperature
            && self.top_p == conversation.top_p
            && self.base_model_id == conversation.base_model_id()
            && self.fallback_model == conversation.model
            && self.session_model.as_ref() == conversation.session.as_ref().map(RoleLike::model)
    }

    /// Reads the agent definition and resolves its model without holding any conversation lock.
    pub fn load(&self, name: &str) -> Result<Role> {
        let Some(mut text) = self.agent_store.agent_text(name) else {
            bail!("Unknown agent `{name}`");
        };
        Role::check(&text).with_context(|| format!("Failed to load the agent `{name}`"))?;
        if let Some(workdir) = &self.workdir {
            // Before `Role::new`, which would put the folder of the process.
            text = text.replace("{{__cwd__}}", &workdir.display().to_string());
        }
        let mut agent = Role::new_with(name, &text, |s| self.system_env.interpolate_variables(s));
        let current_model = self.resolve_current_model();
        let mut model = match agent.model_id() {
            Some(id) if id != current_model.id() => self
                .client_runtime
                .retrieve_model(&self.providers.read(), id)?,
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
}

/// Snapshot of state needed to seed and edit an agent file without holding any lock.
pub(in crate::infra::chat) struct AgentEditor {
    name: String,
    agent_store: Arc<dyn AgentStore>,
    system_env: Arc<dyn SystemEnv>,
    tui: Shared<TuiSettings>,
    is_repl: bool,
}

impl AgentEditor {
    pub(in crate::infra::chat) fn name(&self) -> &str {
        &self.name
    }

    pub(in crate::infra::chat) fn run(&self) -> Result<()> {
        // It can come from the file of a session.
        check_agent_name(&self.name).map_err(Error::msg)?;
        let path = self.agent_store.seed_user_agent_if_built_in(&self.name)?;
        self.system_env.edit_file(&self.tui.read(), &path)?;
        if let Some(text) = self.agent_store.agent_text(&self.name) {
            Role::check(&text).with_context(|| format!("In '{}'", path.display()))?;
        }
        if self.is_repl {
            say!(Done, "Saved the agent to '{}'.", path.display());
        }
        Ok(())
    }
}

impl Conversation {
    pub fn use_prompt(&mut self, prompt: &str) -> Result<()> {
        let mut agent = Role::new_with(TEMP_AGENT_NAME, prompt, |s| {
            self.system_env.interpolate_variables(s)
        });
        agent.set_model(self.current_model().clone());
        self.use_agent_obj(agent)
    }

    /// Captures the handles and defaults needed to load an agent after releasing any lock.
    /// Does not call `AgentStore` or `ClientRuntime` while held.
    pub fn agent_loader(&self) -> AgentLoader {
        let base_model_id = self.base_model_id().to_string();
        let cached_base_model = self.base_model_cache.read().unwrap().clone();
        AgentLoader {
            agent_store: self.agent_store.clone(),
            client_runtime: self.client_runtime.clone(),
            system_env: self.system_env.clone(),
            providers: self.settings.providers.clone(),
            workdir: self.workdir.clone(),
            session_model: self.session.as_ref().map(|s| s.model().clone()),
            base_model_id,
            cached_base_model,
            fallback_model: self.model.clone(),
            temperature: self.temperature,
            top_p: self.top_p,
        }
    }

    pub fn use_agent_obj(&mut self, agent: Role) -> Result<()> {
        self.ensure_session();
        if let Some(session) = self.session.as_mut() {
            session.guard_empty()?;
            session.set_role(agent);
        }
        Ok(())
    }

    /// The name of the agent in use in the current session.
    pub fn agent_name(&self) -> Option<&str> {
        self.session
            .as_ref()
            .and_then(|session| session.role_name())
            .filter(|v| !v.is_empty())
    }

    /// The agents that the one in use may call, as its file lists them.
    pub fn agent_delegates(&self) -> Vec<String> {
        let Some(name) = self.agent_name() else {
            return vec![];
        };
        let text = self.agent_store.agent_text(name).unwrap_or_default();
        Role::new_with(name, &text, |s| self.system_env.interpolate_variables(s))
            .delegates()
            .to_vec()
    }

    pub fn agent_info(&self) -> Result<String> {
        if let Some(session) = &self.session
            && session.role_name().is_some()
        {
            Ok(session.to_role().export())
        } else {
            bail!("No agent")
        }
    }

    pub fn exit_agent(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            session.guard_empty()?;
            session.clear_role();
            self.tool_registry.write().active_toolkits.clear();
        }
        Ok(())
    }

    /// With its model and reasoning, or else the current ones.
    #[cfg(test)]
    pub fn retrieve_agent(&self, name: &str) -> Result<Role> {
        self.agent_loader().load(name)
    }

    /// Captures handles needed to create and edit a named agent outside any lock.
    pub(in crate::infra::chat) fn new_agent_editor(&self, name: &str) -> Result<AgentEditor> {
        // Before the question, which would be for nothing.
        check_agent_name(name).map_err(Error::msg)?;
        Ok(AgentEditor {
            name: name.to_string(),
            agent_store: self.agent_store.clone(),
            system_env: self.system_env.clone(),
            tui: self.settings.tui.clone(),
            is_repl: self.working_mode.is_repl(),
        })
    }

    /// Captures the editable agent and handles needed to run the editor outside any lock.
    pub(in crate::infra::chat) fn agent_editor(&self) -> Result<AgentEditor> {
        let name = match self.session.as_ref() {
            Some(session) if !session.is_empty() => {
                bail!("The session has messages: its agent can no longer change")
            }
            Some(session) => session.role_name().map(|v| v.to_string()),
            None => None,
        };
        let name = name
            .filter(|v| v != TEMP_AGENT_NAME)
            .ok_or_else(|| anyhow!("No agent to edit: `:agent save` names this one first"))?;
        Ok(AgentEditor {
            name,
            agent_store: self.agent_store.clone(),
            system_env: self.system_env.clone(),
            tui: self.settings.tui.clone(),
            is_repl: self.working_mode.is_repl(),
        })
    }

    pub fn save_agent(&mut self, name: Option<&str>) -> Result<()> {
        let Some(mut agent) = self
            .session
            .as_ref()
            .filter(|s| s.role_name().is_some())
            .map(|s| s.to_role())
        else {
            bail!("No agent")
        };
        let mut name = name.unwrap_or(agent.name()).to_string();
        if name == TEMP_AGENT_NAME {
            let answer = ui::ask_valid("Agent name:", validate_agent_name_input);
            name = answer.ok_or_else(|| anyhow!("The agent was not saved"))?;
        }
        check_agent_name(&name).map_err(Error::msg)?;
        let path = self.agent_store.agent_file(&name);
        let is_repl = self.working_mode.is_repl();
        self.agent_store.save_agent(&name, &agent.export(), &path)?;
        if is_repl {
            say!(Done, "Saved the agent to '{}'.", path.display());
        }
        agent.set_name(&name);
        if let Some(session) = self.session.as_mut()
            && session.is_empty()
        {
            session.set_role(agent);
        }
        Ok(())
    }

    pub fn has_agent(&self, name: &str) -> bool {
        self.agent_store.has_agent(name)
    }
}

fn validate_agent_name_input(input: &str) -> std::result::Result<(), String> {
    if input.contains(['/', '\\']) || (cfg!(windows) && input.contains(':')) {
        return Err("Use letters, digits, `-` or `_`".to_string());
    }
    check_agent_name(input)
}
