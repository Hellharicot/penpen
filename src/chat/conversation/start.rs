use crate::chat::Conversation;

use anyhow::{Context, Result};

impl Conversation {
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
        let has_messages = self.session.as_ref().is_some_and(|v| !v.is_empty());
        if let Some(name) = start.agent
            && !has_messages
        {
            let agent = self.use_agent(&name);
            agent.with_context(|| format!("Invalid `start.agent`: '{name}'"))?;
        }
        Ok(())
    }
}
