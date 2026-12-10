use crate::chat::Conversation;
use crate::config::WorkingMode;

use anyhow::{Context, Result, bail};

impl Conversation {
    pub fn apply_prelude(&mut self) -> Result<()> {
        if !self.state().is_empty() {
            return Ok(());
        }
        let prelude = match self.working_mode {
            WorkingMode::Repl | WorkingMode::Dev => self.settings.repl.read().repl_prelude.clone(),
            WorkingMode::Cmd => self.settings.repl.read().cmd_prelude.clone(),
            WorkingMode::Serve => return Ok(()),
        };
        let prelude = match prelude {
            Some(v) => {
                if v.is_empty() {
                    return Ok(());
                }
                v.to_string()
            }
            None => return Ok(()),
        };

        let err_msg = || format!("Invalid prelude '{prelude}");
        match prelude.split_once(':') {
            Some(("role", name)) => {
                self.use_role(name).with_context(err_msg)?;
            }
            Some(("session", name)) => {
                self.use_session(Some(name)).with_context(err_msg)?;
                self.default_session = Some(name.to_string());
            }
            Some((session_name, role_name)) => {
                self.use_session(Some(session_name)).with_context(err_msg)?;
                self.default_session = Some(session_name.to_string());
                if let Some(true) = self.session.as_ref().map(|v| v.is_empty()) {
                    self.use_role(role_name).with_context(err_msg)?;
                }
            }
            _ => {
                bail!("{}", err_msg())
            }
        }
        Ok(())
    }
}
