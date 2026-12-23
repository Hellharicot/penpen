//! Deleting the sessions and agents of the user. A built-in agent cannot be deleted: deleting
//! the file of the user that replaces it brings it back.
use crate::chat::Conversation;
use crate::infra::storage::agents::list_user_agents;
use crate::infra::storage::paths;

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Session,
    Agent,
}

impl Kind {
    pub(in crate::chat) fn name(self) -> &'static str {
        match self {
            Kind::Session => "session",
            Kind::Agent => "agent",
        }
    }
}

impl Conversation {
    /// Those of CODE mode (`_dev`...) are settings, not agents to delete.
    pub(in crate::chat) fn names_of(&self, kind: Kind) -> Vec<String> {
        match kind {
            Kind::Session => self.list_sessions(),
            Kind::Agent => list_user_agents(),
        }
    }

    pub(in crate::chat) fn current_name_of(&self, kind: Kind) -> Option<String> {
        match kind {
            Kind::Session => self
                .session
                .as_ref()
                .and_then(|v| v.name().map(str::to_string)),
            Kind::Agent => self.agent_name().map(|v| v.to_string()),
        }
    }

    pub(in crate::chat) fn path_of(&self, kind: Kind, name: &str) -> PathBuf {
        match kind {
            Kind::Session => self.session_file(name),
            Kind::Agent => paths::agent_file(name),
        }
    }
}
