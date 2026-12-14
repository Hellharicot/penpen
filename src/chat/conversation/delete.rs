//! Deleting the roles, sessions, agents and RAGs of the user.
use crate::chat::{AppContext, Conversation, list_agents};
use crate::config::paths;
use crate::utils::icons::OK;

use anyhow::{Context, Result, bail};
use inquire::{Confirm, MultiSelect};

use std::fs::{remove_dir_all, remove_file};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Role,
    Session,
    Agent,
    Rag,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Role => "role",
            Kind::Session => "session",
            Kind::Agent => "agent",
            Kind::Rag => "RAG",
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
                let chosen = MultiSelect::new(&title, names).prompt_skippable()?;
                chosen.unwrap_or_default()
            }
        };
        if chosen.is_empty() {
            return Ok(());
        }
        let current = config.conversation.read().current_name_of(kind);
        if let Some(current) = current.filter(|v| chosen.contains(v)) {
            let noun = kind.name().to_lowercase();
            bail!("'{current}' is in use: leave it first, with `:{noun} leave`");
        }
        let paths: Vec<_> = {
            let conversation = config.conversation.read();
            chosen
                .iter()
                .map(|v| conversation.path_of(kind, v))
                .collect()
        };
        for path in &paths {
            println!("  {}", path.display());
        }
        let question = match kind {
            Kind::Agent => "Delete these folders, with all they contain?",
            _ => "Delete these files?",
        };
        if Confirm::new(question)
            .with_default(false)
            .prompt_skippable()?
            != Some(true)
        {
            println!("Nothing was deleted.");
            return Ok(());
        }
        for path in &paths {
            let deleted = match kind {
                Kind::Agent => remove_dir_all(path),
                _ => remove_file(path),
            };
            deleted.with_context(|| format!("Failed to delete '{}'", path.display()))?;
        }
        println!("{OK} Deleted {}.", chosen.join(", "));
        Ok(())
    }

    /// Those of CODE mode (`%dev%`...) are settings, not agents to delete.
    fn names_of(&self, kind: Kind) -> Vec<String> {
        match kind {
            Kind::Role => Self::list_roles(),
            Kind::Session => self.list_sessions(),
            Kind::Agent => list_agents(),
            Kind::Rag => Self::list_rags(),
        }
    }

    fn current_name_of(&self, kind: Kind) -> Option<String> {
        match kind {
            Kind::Role => match &self.session {
                Some(session) => session.role_name().map(|v| v.to_string()),
                None => self.role.as_ref().map(|v| v.name().to_string()),
            },
            Kind::Session => self.session.as_ref().map(|v| v.name().to_string()),
            Kind::Agent => self.agent.as_ref().map(|v| v.name().to_string()),
            Kind::Rag => self.rag.as_ref().map(|v| v.name().to_string()),
        }
    }

    fn path_of(&self, kind: Kind, name: &str) -> PathBuf {
        match kind {
            Kind::Role => paths::role_file(name),
            Kind::Session => self.session_file(name),
            Kind::Agent => paths::agent_dir(name),
            Kind::Rag => paths::rags_dir().join(format!("{name}.yaml")),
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
        std::fs::create_dir_all(paths::roles_dir()).unwrap();
        std::fs::write(paths::role_file("in-use"), "prompt").unwrap();
        let config = AppContext::default();
        config.conversation.write().role = Some(Role::new("in-use", "prompt"));
        let delete = |name: &str| {
            let deleted = Conversation::delete(&config, Kind::Role, Some(name));
            deleted.unwrap_err().to_string()
        };
        assert_eq!(delete("nope"), "Unknown role 'nope'");
        assert!(delete("in-use").contains("`:role leave`"));
        assert!(paths::role_file("in-use").exists());
        std::fs::remove_file(paths::role_file("in-use")).unwrap();
    }
}
