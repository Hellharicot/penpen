use crate::chat::{Conversation, Role, RoleLike};
use crate::client::{Model, list_models};

use anyhow::{Result, bail};

/// A model to switch to.
#[derive(Debug, Clone)]
pub struct ModelChoice {
    pub id: String,
    pub description: String,
    pub status: ModelStatus,
}

impl ModelChoice {
    /// The names of the columns of the descriptions.
    pub fn header() -> String {
        Model::description_header()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelStatus {
    /// The one that answers now.
    Current,
    /// Listed in `clients.yaml`.
    Active,
    /// Its provider has it, and it can be used all the same.
    Available,
}

impl Conversation {
    /// The active models, then the others.
    pub fn model_choices(&self) -> Vec<ModelChoice> {
        let current = self.current_model().id();
        let models = list_models(&self.settings.providers.read()).into_iter();
        let choices = models.map(|model| ModelChoice {
            id: model.id(),
            description: model.description(),
            status: match model.is_active() {
                _ if model.id() == current => ModelStatus::Current,
                true => ModelStatus::Active,
                false => ModelStatus::Available,
            },
        });
        choices.collect()
    }

    pub fn current_model(&self) -> Model {
        if let Some(session) = self.session.as_ref() {
            session.model().clone()
        } else if let Some(agent) = self.agent.as_ref() {
            agent.model().clone()
        } else if let Some(role) = self.role.as_ref() {
            role.model().clone()
        } else {
            // No role/session/agent override: the base model follows the working
            // mode (code_model in CODE). `self.model` is only a fallback when the
            // mode's model id cannot be resolved to a known model.
            self.base_model()
        }
    }

    /// `code_model` with fallback on `chat_model`, independent of the working mode.
    pub fn code_model_id(&self) -> &str {
        self.code_model.as_deref().unwrap_or(&self.chat_model)
    }

    /// Model id selected by the working mode when no role/session/agent overrides it:
    /// `chat_model` in CHAT, `code_model` (fallback `chat_model`) in CODE.
    pub(in crate::chat) fn base_model_id(&self) -> &str {
        if self.working_mode.is_dev() {
            self.code_model_id()
        } else {
            &self.chat_model
        }
    }

    /// Base `Model` for the current working mode (no role/session/agent override).
    /// Falls back on `self.model` when the id cannot be resolved to a known model.
    pub(in crate::chat) fn base_model(&self) -> Model {
        let id = self.base_model_id();
        if id == self.model.id() {
            return self.model.clone();
        }
        {
            let cache = self.base_model_cache.read().unwrap();
            if let Some(model) = cache.as_ref()
                && model.id() == id
            {
                return model.clone();
            }
        }
        match Model::retrieve_model(&self.settings.providers.read(), id) {
            Ok(model) if model.id() == id => {
                *self.base_model_cache.write().unwrap() = Some(model.clone());
                model
            }
            _ => self.model.clone(),
        }
    }

    pub fn role_like_mut(&mut self) -> Option<&mut dyn RoleLike> {
        if let Some(session) = self.session.as_mut() {
            Some(session)
        } else if let Some(agent) = self.agent.as_mut() {
            Some(agent)
        } else if let Some(role) = self.role.as_mut() {
            Some(role)
        } else {
            None
        }
    }

    pub fn extract_role(&self) -> Role {
        if let Some(session) = self.session.as_ref() {
            session.to_role()
        } else if let Some(agent) = self.agent.as_ref() {
            agent.to_role()
        } else if let Some(role) = self.role.as_ref() {
            role.clone()
        } else {
            let mut role = Role::default();
            role.batch_set(
                &self.base_model(),
                self.temperature,
                self.top_p,
                self.use_tools.clone(),
            );
            role
        }
    }

    pub fn set_temperature(&mut self, value: Option<f64>) {
        match self.role_like_mut() {
            Some(role_like) => role_like.set_temperature(value),
            None => self.temperature = value,
        }
    }

    pub fn set_top_p(&mut self, value: Option<f64>) {
        match self.role_like_mut() {
            Some(role_like) => role_like.set_top_p(value),
            None => self.top_p = value,
        }
    }

    pub fn set_use_tools(&mut self, value: Option<String>) {
        match self.role_like_mut() {
            Some(role_like) => role_like.set_use_tools(value),
            None => self.use_tools = value,
        }
    }

    pub fn set_max_output_tokens(&mut self, value: Option<isize>) {
        match self.role_like_mut() {
            Some(role_like) => {
                let mut model = role_like.model().clone();
                model.set_max_tokens(value, true);
                role_like.set_model(model);
            }
            None => {
                self.model.set_max_tokens(value, true);
            }
        };
    }

    /// `value` is `null`, JSON, or an effort such as `high`, which not all providers take.
    pub fn set_reasoning(&mut self, value: &str) -> Result<()> {
        let model = self.current_model().clone();
        let takes_effort = {
            let providers = self.settings.providers.read();
            let mut clients = providers.clients.iter();
            let client = clients.find(|v| v.name() == model.client_name());
            client.is_some_and(|v| ["mistral", "gemini", "claude"].contains(&v.kind.as_str()))
        };
        if !takes_effort {
            bail!(
                "reasoning can only be set on Mistral, Gemini and Claude models (current: '{}')",
                model.id()
            );
        }
        let parsed = if value == "null" {
            None
        } else {
            match serde_json::from_str::<serde_json::Value>(value) {
                Ok(v) => Some(v),
                Err(_) => Some(serde_json::Value::String(value.to_string())),
            }
        };
        match self.role_like_mut() {
            Some(role_like) => {
                let mut m = role_like.model().clone();
                m.data_mut().reasoning = parsed;
                role_like.set_model(m);
            }
            None => {
                *self.base_model_cache.write().unwrap() = None;
                if self.base_model_id() == self.model.id() {
                    self.model.data_mut().reasoning = parsed;
                } else {
                    // `base_model()` returns a fresh copy without the reasoning, so the changed copy
                    // is cached.
                    let mut base = self.base_model();
                    base.data_mut().reasoning = parsed;
                    *self.base_model_cache.write().unwrap() = Some(base);
                }
            }
        }
        Ok(())
    }

    pub fn set_model(&mut self, model_id: &str) -> Result<()> {
        let model = Model::retrieve_model(&self.settings.providers.read(), model_id)?;
        match self.role_like_mut() {
            Some(role_like) => role_like.set_model(model),
            None => {
                // `base_model_id()` must follow `self.model`, or `base_model()` serves a stale
                // copy that later changes to `self.model` do not reach.
                if self.working_mode.is_dev() {
                    self.code_model = Some(model_id.to_string());
                } else {
                    self.chat_model = model_id.to_string();
                }
                *self.base_model_cache.write().unwrap() = None;
                self.model = model;
            }
        }
        Ok(())
    }
}
