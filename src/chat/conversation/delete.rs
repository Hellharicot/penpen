//! Deleting the sessions and agents of the user. A built-in agent cannot be deleted: deleting
//! the file of the user that replaces it brings it back.
use crate::chat::{AppContext, Conversation, list_user_agents};
use crate::config::paths;
use crate::utils::ui::{self, say, show};

use anyhow::{Context, Result, bail};

use std::fs::remove_file;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Session,
    Agent,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Session => "session",
            Kind::Agent => "agent",
        }
    }
}

impl Conversation {
    /// Deletes `name`, or those the user chooses, once they have agreed.
    pub fn delete(config: &AppContext, kind: Kind, name: Option<&str>) -> Result<()> {
        let names = config.conversation.read().names_of(kind);
        let chosen = match name {
            Some(name) if names.iter().any(|v| v == name) => vec![name.to_string()],
            Some(name) => bail!("Unknown {} '{name}'", kind.name()),
            None if names.is_empty() => bail!("No {} to delete", kind.name()),
            None => {
                let title = format!("Which {} to delete?", kind.name());
                let chosen = ui::choose_many(&title, &names).unwrap_or_default();
                chosen.into_iter().map(|i| names[i].clone()).collect()
            }
        };
        if chosen.is_empty() {
            return Ok(());
        }
        let current = config.conversation.read().current_name_of(kind);
        if let Some(current) = current.filter(|v| chosen.contains(v)) {
            match kind {
                Kind::Session => {
                    bail!("'{current}' is in use: start a new session first, with `:new`")
                }
                Kind::Agent => bail!("'{current}' is in use: leave it first, with `:agent leave`"),
            }
        }
        let paths: Vec<_> = {
            let conversation = config.conversation.read();
            chosen
                .iter()
                .map(|v| conversation.path_of(kind, v))
                .collect()
        };
        for path in &paths {
            show!("  {}", path.display());
        }
        if ui::confirm("Delete these files?", false) != Some(true) {
            show!("Nothing was deleted.");
            return Ok(());
        }
        for path in &paths {
            remove_file(path).with_context(|| format!("Failed to delete '{}'", path.display()))?;
        }
        say!(Done, "Deleted {}.", chosen.join(", "));
        Ok(())
    }

    /// Those of CODE mode (`_dev`...) are settings, not agents to delete.
    fn names_of(&self, kind: Kind) -> Vec<String> {
        match kind {
            Kind::Session => self.list_sessions(),
            Kind::Agent => list_user_agents(),
        }
    }

    fn current_name_of(&self, kind: Kind) -> Option<String> {
        match kind {
            Kind::Session => self
                .session
                .as_ref()
                .and_then(|v| v.name().map(str::to_string)),
            Kind::Agent => self.agent_name().map(|v| v.to_string()),
        }
    }

    fn path_of(&self, kind: Kind, name: &str) -> PathBuf {
        match kind {
            Kind::Session => self.session_file(name),
            Kind::Agent => paths::agent_file(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Kind;
    use crate::chat::{AppContext, Conversation, Role};
    use crate::config::paths;

    #[test]
    fn what_is_unknown_or_in_use_is_not_deleted() {
        std::fs::create_dir_all(paths::agents_dir()).unwrap();
        std::fs::write(paths::agent_file("in-use"), "prompt").unwrap();
        let config = AppContext::default();
        config
            .conversation
            .write()
            .use_agent_obj(Role::new("in-use", "prompt"))
            .unwrap();
        let delete = |name: &str| {
            let deleted = Conversation::delete(&config, Kind::Agent, Some(name));
            deleted.unwrap_err().to_string()
        };
        assert_eq!(delete("nope"), "Unknown agent 'nope'");
        // A built-in one has no file to delete.
        assert_eq!(delete("coder"), "Unknown agent 'coder'");
        assert!(delete("in-use").contains("`:agent leave`"));
        assert!(paths::agent_file("in-use").exists());
        std::fs::remove_file(paths::agent_file("in-use")).unwrap();
    }
}
