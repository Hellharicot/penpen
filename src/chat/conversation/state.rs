use crate::chat::session::Session;
use crate::chat::{Agent, AgentVariables, HarnessUsage, LastMessage, Role, StateFlags};
use crate::client::Model;
use crate::config::WorkingMode;
use crate::config::settings::{Settings, Shared};
use crate::function::ToolRegistry;
use crate::rag::Rag;

use anyhow::Result;

use std::collections::HashMap;
use std::sync::Arc;

/// State of the DEV harness: only meaningful in `WorkingMode::Dev`, never persisted.
#[derive(Debug, Clone, Default)]
pub struct DevState {
    /// Active pilot of the current phase (e.g. `%specifier%`), exposed to the prompt.
    pub pilot: Option<String>,
    /// Model of the active pilot, from its `agents/%role%/config.yaml` override.
    pub pilot_model: Option<String>,
    pub pilot_temperature: Option<f64>,
    pub pilot_top_p: Option<f64>,
    /// Tokens and cost across all pilots, reset when entering `:dev`.
    pub usage: HarnessUsage,
    /// Persistent session of the current phase's pilot. `save_session` is forced to
    /// `false`, so it never reaches `sessions/` and stays invisible to `:session`.
    pub pilot_session: Option<Session>,
    /// Persistent sub-agent sessions of the current phase, by role. Stored under
    /// `pilot_sessions/<phase>/<role>.yaml`, like `pilot_session` never in `sessions/`.
    pub subagent_sessions: HashMap<String, Session>,
}

/// The live chat: selected model, role, session, agent and RAG.
#[derive(Debug)]
pub struct Conversation {
    pub settings: Settings,
    pub tool_registry: Shared<ToolRegistry>,

    pub chat_model: String,
    pub dev_model: Option<String>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub use_tools: Option<String>,

    pub info_flag: bool,
    pub agent_variables: Option<AgentVariables>,
    pub working_mode: WorkingMode,
    pub model: Model,
    pub last_message: Option<LastMessage>,
    pub role: Option<Role>,
    pub session: Option<Session>,
    pub rag: Option<Arc<Rag>>,
    pub agent: Option<Agent>,
    pub dev: DevState,
    pub(in crate::chat) default_session: Option<String>,
    /// Lazily resolved base model for the current mode when no role, session or
    /// agent overrides `model`.
    pub(in crate::chat) base_model_cache: std::sync::RwLock<Option<Model>>,
}

impl Default for Conversation {
    fn default() -> Self {
        Self {
            settings: Default::default(),
            tool_registry: Default::default(),
            chat_model: Default::default(),
            dev_model: None,
            temperature: None,
            top_p: None,
            use_tools: None,
            info_flag: false,
            agent_variables: None,
            working_mode: WorkingMode::Cmd,
            model: Default::default(),
            last_message: None,
            role: None,
            session: None,
            rag: None,
            agent: None,
            dev: Default::default(),
            default_session: None,
            base_model_cache: Default::default(),
        }
    }
}

impl Clone for Conversation {
    /// Shares the settings and registry handles; the model cache starts empty.
    fn clone(&self) -> Self {
        Self {
            settings: self.settings.clone(),
            tool_registry: self.tool_registry.clone(),
            chat_model: self.chat_model.clone(),
            dev_model: self.dev_model.clone(),
            temperature: self.temperature,
            top_p: self.top_p,
            use_tools: self.use_tools.clone(),
            info_flag: self.info_flag,
            agent_variables: self.agent_variables.clone(),
            working_mode: self.working_mode,
            model: self.model.clone(),
            last_message: self.last_message.clone(),
            role: self.role.clone(),
            session: self.session.clone(),
            rag: self.rag.clone(),
            agent: self.agent.clone(),
            dev: self.dev.clone(),
            default_session: self.default_session.clone(),
            base_model_cache: Default::default(),
        }
    }
}

impl Conversation {
    pub fn state(&self) -> StateFlags {
        let mut flags = StateFlags::empty();
        if let Some(session) = &self.session {
            if session.is_empty() {
                flags |= StateFlags::SESSION_EMPTY;
            } else {
                flags |= StateFlags::SESSION;
            }
            if session.role_name().is_some() {
                flags |= StateFlags::ROLE;
            }
        } else if self.role.is_some() {
            flags |= StateFlags::ROLE;
        }
        if self.agent.is_some() {
            flags |= StateFlags::AGENT;
        }
        if self.rag.is_some() {
            flags |= StateFlags::RAG;
        }
        if self.working_mode.is_dev() {
            flags |= StateFlags::DEV;
        }
        flags
    }

    /// Switch the working mode of the current process only (never persisted on disk).
    /// Leaving DEV mode also exits any active session cleanly.
    pub fn set_working_mode(&mut self, mode: WorkingMode) -> Result<()> {
        if self.working_mode == mode {
            return Ok(());
        }
        if self.working_mode.is_dev() && !mode.is_dev() {
            // Changer le mode AVANT de quitter la session : `exit_session` se base
            // sur `working_mode.is_repl()` pour décider s'il faut proposer la
            // sauvegarde ; en DEV→CHAT il faut donc que le mode soit déjà Repl.
            self.working_mode = mode;
            self.exit_session()?;
        }
        self.working_mode = mode;
        // Re-resolve the base model for the new mode when no role/session/agent
        // overrides it, so `:info` reflects the mode's model immediately.
        if self.role_like_mut().is_none() {
            let model_id = self.base_model_id().to_string();
            if !model_id.is_empty() && self.model.id() != model_id {
                self.set_model(&model_id)?;
            } else {
                // Le model est déjà résolu : on invalide juste le cache pour que
                // la prochaine résolution reflète le nouveau mode (étape 14).
                *self.base_model_cache.write().unwrap() = None;
            }
        }
        Ok(())
    }
}
