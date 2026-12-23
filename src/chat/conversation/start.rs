use crate::chat::Conversation;

use anyhow::{Context, Result};

impl Conversation {
    /// Applies `start.agent` from config when in CHAT mode with an empty session that
    /// does not already have an agent.
    pub fn apply_start_agent(&mut self) -> Result<()> {
        if self.working_mode.is_dev() {
            return Ok(());
        }
        self.ensure_session();
        let can_apply = self
            .session
            .as_ref()
            .is_some_and(|s| s.is_empty() && s.role_name().is_none());
        if !can_apply {
            return Ok(());
        }
        let agent = self.settings.start.read().agent.clone();
        if let Some(name) = agent {
            let role = self
                .agent_loader()
                .load(&name)
                .with_context(|| format!("Invalid `start.agent`: '{name}'"))?;
            self.use_agent_obj(role)
                .with_context(|| format!("Invalid `start.agent`: '{name}'"))?;
        }
        Ok(())
    }

    /// Enters the session and the agent of `start`, unless something else was chosen,
    /// and ensures CHAT mode always has an active session.
    pub fn apply_start(&mut self) -> Result<()> {
        if self.working_mode.is_dev() {
            return Ok(());
        }
        let already_configured = self
            .session
            .as_ref()
            .is_some_and(|s| s.is_named() || !s.is_empty() || s.role_name().is_some());
        if already_configured {
            return Ok(());
        }
        let start = self.settings.start.read().clone();
        if let Some(name) = start.session.filter(|n| n != "temp") {
            let session = self.use_session(Some(&name));
            session.with_context(|| format!("Invalid `start.session`: '{name}'"))?;
        } else {
            self.ensure_session();
        }
        self.apply_start_agent()
    }
}
