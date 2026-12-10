use crate::chat::{Conversation, Role, RoleLike};
use crate::client::{Model, ModelType};

use anyhow::{Result, bail};

impl Conversation {
    pub fn current_model(&self) -> Model {
        if let Some(session) = self.session.as_ref() {
            session.model().clone()
        } else if let Some(agent) = self.agent.as_ref() {
            agent.model().clone()
        } else if let Some(role) = self.role.as_ref() {
            role.model().clone()
        } else {
            // No role/session/agent override: the base model follows the working
            // mode (dev_model in DEV). `self.model` is only a fallback when the
            // mode's model id cannot be resolved to a known model.
            self.base_model()
        }
    }

    /// `dev_model` with fallback on `chat_model` (décision Q2), independent of the working mode.
    pub fn dev_model_id(&self) -> &str {
        self.dev_model.as_deref().unwrap_or(&self.chat_model)
    }

    /// Model id selected by the working mode when no role/session/agent overrides it:
    /// `chat_model` in CHAT, `dev_model` (fallback `chat_model`) in DEV.
    pub(in crate::chat) fn base_model_id(&self) -> &str {
        if self.working_mode.is_dev() {
            self.dev_model_id()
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
        match Model::retrieve_model(&self.settings.providers.read(), id, ModelType::Chat) {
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

    /// Définit le champ `reasoning` du modèle courant, à la volée.
    /// Réservé aux modèles Mistral : `null` -> `None`, sinon la valeur est
    /// parsée en JSON si possible (ex. `{"reasoning_effort": "high"}`),
    /// injectée telle quelle sinon.
    pub fn set_reasoning(&mut self, value: &str) -> Result<()> {
        let client = self.current_model().client_name().to_string();
        if client != "mistral" {
            bail!("reasoning can only be set on Mistral models (current: '{client}')");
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
                // Met à jour le modèle réellement servi quand aucun
                // role/session/agent ne surcharge : le cache `base_model_cache`
                // et, si base_model_id() == self.model.id(), `self.model`
                // lui-même (sinon base_model() retombe dessus via le fallback).
                *self.base_model_cache.write().unwrap() = None;
                if self.base_model_id() == self.model.id() {
                    self.model.data_mut().reasoning = parsed;
                } else {
                    // base_model() re-résout le modèle de base via
                    // retrieve_model (copie fraîche, sans le reasoning) : on met
                    // en cache une copie mutée pour que le reasoning soit visible
                    // partout (extract_role, :info, {reasoning}, body Mistral).
                    let mut base = self.base_model();
                    base.data_mut().reasoning = parsed;
                    *self.base_model_cache.write().unwrap() = Some(base);
                }
            }
        }
        Ok(())
    }

    pub fn set_model(&mut self, model_id: &str) -> Result<()> {
        let model =
            Model::retrieve_model(&self.settings.providers.read(), model_id, ModelType::Chat)?;
        match self.role_like_mut() {
            Some(role_like) => role_like.set_model(model),
            None => {
                // Étape 14 : sans role/session/agent, `base_model_id()` (chat_model
                // en CHAT, dev_model en DEV) doit rester synchronisé avec
                // `self.model`, sinon `base_model()` sert une copie obsolète via
                // `base_model_cache` et les mutations de `self.model`
                // (set_reasoning, set_max_output_tokens) deviennent invisibles.
                if self.working_mode.is_dev() {
                    self.dev_model = Some(model_id.to_string());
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
