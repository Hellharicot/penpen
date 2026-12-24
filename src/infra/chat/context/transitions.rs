use super::app::AppContext;
use crate::domain::client::{ClientRuntime, Model};
use crate::domain::session::store::SessionStore;
use crate::infra::chat::conversation::{AgentLoader, BaseModelPlan};

use anyhow::{Context, Result, bail};

use std::path::PathBuf;
use std::sync::Arc;

enum SessionLoadPlan {
    Existing(Box<ExistingSessionPlan>),
    New(Result<Box<Model>, Box<BaseModelPlan>>),
}

struct ExistingSessionPlan {
    session_store: Arc<dyn SessionStore>,
    agent_loader: AgentLoader,
    runtime: Arc<dyn ClientRuntime>,
    name: String,
    session_path: PathBuf,
}

impl AppContext {
    /// Resolves `model_id` without holding the conversation lock, then applies it
    /// only if the conversation mode, session, and agent have not changed.
    pub fn set_model(&self, model_id: &str) -> Result<()> {
        let (runtime, mode, has_session, session_name, agent_name) = {
            let conv = self.conversation.read();
            (
                conv.client_runtime.clone(),
                conv.working_mode,
                conv.session.is_some(),
                conv.session
                    .as_ref()
                    .and_then(|s| s.name().map(str::to_string)),
                conv.agent_name().map(str::to_string),
            )
        };
        let model = runtime.retrieve_model(&self.settings.providers.read(), model_id)?;
        let mut conv = self.conversation.write();
        if conv.working_mode != mode
            || conv.session.is_some() != has_session
            || conv.session.as_ref().and_then(|s| s.name()) != session_name.as_deref()
            || conv.agent_name() != agent_name.as_deref()
        {
            bail!("Conversation changed while setting model `{model_id}`; please retry");
        }
        conv.apply_model(model_id, model);
        Ok(())
    }

    /// Prompts to confirm and creates/edits a named agent without holding the conversation lock.
    pub fn new_agent(&self, name: &str) -> Result<()> {
        let editor = self.conversation.read().new_agent_editor(name)?;
        if crate::domain::ui_port::confirm("Create a new agent?", true) != Some(true) {
            bail!("No agent");
        }
        editor.run()
    }

    /// Edits the current agent outside the conversation lock, then reloads it with retries.
    pub fn edit_agent(&self) -> Result<()> {
        let editor = self.conversation.read().agent_editor()?;
        editor.run()?;
        const MAX_ATTEMPTS: usize = 3;
        for _ in 0..MAX_ATTEMPTS {
            let loader = self.conversation.read().agent_loader();
            let loaded = loader.load(editor.name());
            let mut conv = self.conversation.write();
            if conv.session.as_ref().is_some_and(|s| !s.is_empty()) {
                bail!("The session has messages: its agent can no longer change");
            }
            if conv.agent_name() != Some(editor.name()) {
                bail!(
                    "Conversation changed while editing agent `{}`; please retry",
                    editor.name()
                );
            }
            let agent = loaded?;
            if loader.is_fresh(&conv) {
                return conv.use_agent_obj(agent);
            }
        }
        bail!(
            "Conversation changed while reloading agent `{}`; please retry",
            editor.name()
        )
    }

    /// Switches working mode without holding the conversation lock during base-model lookup.
    pub fn set_working_mode(&self, mode: crate::domain::config::WorkingMode) -> Result<()> {
        let pending = self.conversation.write().begin_working_mode(mode)?;
        let Some(plan) = pending else {
            return Ok(());
        };
        let model = plan
            .runtime
            .retrieve_model(&self.settings.providers.read(), &plan.id)?;
        let mut conv = self.conversation.write();
        if conv.working_mode == mode
            && conv.role_like_mut().is_none()
            && conv.base_model_id() == plan.id
            && conv.model == plan.fallback
        {
            conv.apply_model(&plan.id, model);
        }
        Ok(())
    }

    /// Ensures an active unnamed session exists in CHAT/REPL mode without calling
    /// `ClientRuntime::retrieve_model` while holding any conversation lock.
    fn ensure_session_unlocked(&self) {
        const MAX_ATTEMPTS: usize = 3;
        for _ in 0..MAX_ATTEMPTS {
            let Some(plan) = self.missing_session_plan() else {
                return;
            };
            let (expected_id, model, cacheable) = self.resolve_base_model_plan(plan);
            let mut conv = self.conversation.write();
            if conv.session.is_some() || conv.working_mode.is_dev() {
                return;
            }
            if let Some(ref id) = expected_id
                && conv.base_model_id() != id
            {
                continue;
            }
            if cacheable {
                *conv.base_model_cache.write().unwrap() = Some(model.clone());
            }
            let session = conv.new_session_with_model(None, &model);
            conv.session = Some(session);
            return;
        }
    }

    fn missing_session_plan(&self) -> Option<Result<Model, Box<BaseModelPlan>>> {
        let conv = self.conversation.read();
        if conv.session.is_some() || conv.working_mode.is_dev() {
            return None;
        }
        Some(conv.base_model_plan())
    }

    fn resolve_base_model_plan(
        &self,
        plan: Result<Model, Box<BaseModelPlan>>,
    ) -> (Option<String>, Model, bool) {
        match plan {
            Ok(model) => (None, model, false),
            Err(plan) => match plan
                .runtime
                .retrieve_model(&self.settings.providers.read(), &plan.id)
            {
                Ok(model) if model.id() == plan.id => (Some(plan.id), model, true),
                _ => (Some(plan.id), plan.fallback, false),
            },
        }
    }

    /// Switches to or creates a session without holding the conversation lock during
    /// `SessionStore::load_session`, `AgentStore::agent_text`, or `ClientRuntime::retrieve_model`.
    pub fn use_session(&self, session_name: Option<&str>) -> Result<()> {
        if let Some(name) = session_name {
            // First, or a wrong name would leave the current session.
            crate::domain::session::store::check_session_name(name).map_err(anyhow::Error::msg)?;
        }
        let session = match self.plan_session_load(session_name)? {
            SessionLoadPlan::Existing(plan) => {
                let ExistingSessionPlan {
                    session_store,
                    agent_loader,
                    runtime,
                    name,
                    session_path,
                } = *plan;
                let mut resolve_model = |model_id: &str| {
                    runtime.retrieve_model(&self.settings.providers.read(), model_id)
                };
                let mut load_role = |role_name: &str| agent_loader.load(role_name).ok();
                session_store.load_session(
                    &name,
                    &session_path,
                    &mut resolve_model,
                    &mut load_role,
                )?
            }
            SessionLoadPlan::New(base_plan) => {
                let (expected_id, model, cacheable) =
                    self.resolve_base_model_plan(base_plan.map(|m| *m));
                let mut conv = self.conversation.write();
                if let Some(ref id) = expected_id
                    && conv.base_model_id() == id
                    && cacheable
                {
                    *conv.base_model_cache.write().unwrap() = Some(model.clone());
                }
                let session = conv.new_session_with_model(session_name, &model);
                conv.install_session(session);
                return Ok(());
            }
        };
        self.conversation.write().install_session(session);
        Ok(())
    }

    fn plan_session_load(&self, session_name: Option<&str>) -> Result<SessionLoadPlan> {
        let mut conv = self.conversation.write();
        if conv.session.is_some() {
            conv.exit_session()?;
        }
        let Some(name) = session_name else {
            return Ok(SessionLoadPlan::New(conv.base_model_plan().map(Box::new)));
        };
        let session_path = conv.session_file(name);
        if !session_path.exists() {
            return Ok(SessionLoadPlan::New(conv.base_model_plan().map(Box::new)));
        }
        Ok(SessionLoadPlan::Existing(Box::new(ExistingSessionPlan {
            session_store: conv.session_store.clone(),
            agent_loader: conv.agent_loader(),
            runtime: conv.client_runtime.clone(),
            name: name.to_string(),
            session_path,
        })))
    }

    /// Applies `start.agent` without holding the conversation lock during agent loading
    /// or session base-model resolution.
    pub fn apply_start_agent(&self) -> Result<()> {
        const MAX_ATTEMPTS: usize = 3;
        for _ in 0..MAX_ATTEMPTS {
            self.ensure_session_unlocked();
            let Some((loader, name)) = self.start_agent_plan() else {
                return Ok(());
            };
            let loaded = loader
                .load(&name)
                .with_context(|| format!("Invalid `start.agent`: '{name}'"));
            let mut conv = self.conversation.write();
            if conv.working_mode.is_dev() {
                return Ok(());
            }
            let can_apply = conv
                .session
                .as_ref()
                .is_some_and(|s| s.is_empty() && s.role_name().is_none());
            if !can_apply {
                return Ok(());
            }
            let role = loaded?;
            if loader.is_fresh(&conv) {
                return conv
                    .use_agent_obj(role)
                    .with_context(|| format!("Invalid `start.agent`: '{name}'"));
            }
        }
        bail!("Conversation changed while loading `start.agent`; please retry")
    }

    fn start_agent_plan(&self) -> Option<(AgentLoader, String)> {
        let conv = self.conversation.read();
        if conv.working_mode.is_dev() {
            return None;
        }
        let can_apply = conv
            .session
            .as_ref()
            .is_some_and(|s| s.is_empty() && s.role_name().is_none());
        if !can_apply {
            return None;
        }
        let name = conv.settings.start.read().agent.clone()?;
        Some((conv.agent_loader(), name))
    }

    /// Enters the configured `start.session` and `start.agent` without holding the
    /// conversation lock during session or agent loading.
    pub fn apply_start(&self) -> Result<()> {
        let start_session = {
            let conv = self.conversation.read();
            if conv.working_mode.is_dev() {
                return Ok(());
            }
            let already_configured = conv
                .session
                .as_ref()
                .is_some_and(|s| s.is_named() || !s.is_empty() || s.role_name().is_some());
            if already_configured {
                return Ok(());
            }
            conv.settings
                .start
                .read()
                .session
                .clone()
                .filter(|n| n != "temp")
        };
        if let Some(name) = start_session {
            self.use_session(Some(&name))
                .with_context(|| format!("Invalid `start.session`: '{name}'"))?;
        } else {
            self.ensure_session_unlocked();
        }
        self.apply_start_agent()
    }

    /// Replays the current session history when non-empty, optionally announcing its name first.
    pub fn replay_non_empty_session(&self, announce: bool) {
        let display_name = {
            let conv = self.conversation.read();
            conv.session
                .as_ref()
                .filter(|session| !session.is_empty())
                .map(|session| session.display_name().to_string())
        };
        let Some(name) = display_name else {
            return;
        };
        if announce {
            crate::domain::ui_port::say!(Done, "Session: {name}.");
        }
        let conv = self.conversation.read();
        if let Some(session) = &conv.session
            && !session.is_empty()
        {
            session.replay_history();
        }
    }
}
