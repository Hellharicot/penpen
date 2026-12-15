use crate::chat::Conversation;

use anyhow::{Context, Result};

impl Conversation {
    /// Enters the session and the agent of `start`, unless something else was chosen.
    pub fn apply_start(&mut self) -> Result<()> {
        if !self.state().is_empty() {
            return Ok(());
        }
        let start = self.settings.start.read().clone();
        if let Some(name) = start.session {
            let session = self.use_session(Some(&name));
            session.with_context(|| format!("Invalid `start.session`: '{name}'"))?;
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
