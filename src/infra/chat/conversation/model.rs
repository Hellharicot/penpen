use crate::domain::client::{ClientRuntime, Model};
use crate::domain::conversation::model_choice::{ModelChoice, ModelStatus};
use crate::domain::conversation::role::{Role, RoleLike};
use crate::infra::chat::Conversation;

use anyhow::Result;

use std::sync::Arc;

impl Conversation {
    /// The active models, then the others.
    pub fn model_choices(&self) -> Vec<ModelChoice> {
        let current = self.current_model().id();
        let models = self.list_models().into_iter();
        let choices = models.map(|model| ModelChoice {
            id: model.id(),
            icons: model.icons(),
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
    pub(in crate::infra::chat) fn base_model_id(&self) -> &str {
        if self.working_mode.is_dev() {
            self.code_model_id()
        } else {
            &self.chat_model
        }
    }

    /// Returns either the already-resolved base model or the handles needed to resolve it
    /// outside any conversation lock.
    pub(in crate::infra::chat) fn base_model_plan(
        &self,
    ) -> Result<Model, (Arc<dyn ClientRuntime>, String, Model)> {
        let id = self.base_model_id();
        if id == self.model.id() {
            return Ok(self.model.clone());
        }
        let cache = self.base_model_cache.read().unwrap();
        if let Some(model) = cache.as_ref()
            && model.id() == id
        {
            return Ok(model.clone());
        }
        Err((
            self.client_runtime.clone(),
            id.to_string(),
            self.model.clone(),
        ))
    }

    /// Base `Model` for the current working mode (no role/session/agent override).
    /// Falls back on `self.model` when the id cannot be resolved to a known model.
    pub(in crate::infra::chat) fn base_model(&self) -> Model {
        match self.base_model_plan() {
            Ok(model) => model,
            Err((runtime, id, fallback)) => {
                match runtime.retrieve_model(&self.settings.providers.read(), &id) {
                    Ok(model) if model.id() == id => {
                        *self.base_model_cache.write().unwrap() = Some(model.clone());
                        model
                    }
                    _ => fallback,
                }
            }
        }
    }

    pub fn role_like_mut(&mut self) -> Option<&mut dyn RoleLike> {
        if let Some(session) = self.session.as_mut() {
            Some(session)
        } else {
            None
        }
    }

    pub fn extract_role(&self) -> Role {
        if let Some(session) = self.session.as_ref() {
            session.to_role()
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

    /// `value` is `null`, JSON, or an effort such as `high`.
    pub fn set_reasoning(&mut self, value: &str) {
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
    }

    pub fn apply_model(&mut self, model_id: &str, model: Model) {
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
    }

    pub fn set_model(&mut self, model_id: &str) -> Result<()> {
        let model = self.retrieve_model(model_id)?;
        self.apply_model(model_id, model);
        Ok(())
    }
}
