//! Pure agent name rules and port for listing, reading, and locating agent files.
use crate::domain::client::FunctionDeclaration;
use crate::domain::conversation::role::Role;
use crate::domain::tools::delegate::declare_delegate;

use anyhow::{Result, bail};

use std::fmt::Debug;
use std::path::{Path, PathBuf};

/// An agent is a file right in the folder of agents.
pub fn check_agent_name(name: &str) -> Result<(), String> {
    let is_plain = !name.is_empty()
        && !name.contains(['/', '\\'])
        // `C:name` is on another drive.
        && !(cfg!(windows) && name.contains(':'));
    match is_plain {
        true => Ok(()),
        false => Err(format!(
            "Invalid agent name '{name}': it is the name of a file, without its folder"
        )),
    }
}

pub fn is_internal_agent_name(name: &str) -> bool {
    internal_agent_role(name).is_some()
}

/// The role of an agent of CODE mode, or `None` for any other name.
pub fn internal_agent_role(name: &str) -> Option<&str> {
    crate::domain::config::settings::HARNESS_AGENT_ROLES
        .iter()
        .copied()
        .find(|role| *role == name)
}

/// Port for discovering and accessing built-in and user-defined agents.
pub trait AgentStore: Debug + Send + Sync {
    /// Sorted list of available non-internal agents (user + built-in).
    fn list_agents(&self) -> Vec<String>;

    /// Non-internal agents backed by a user file (deletable).
    fn list_user_agents(&self) -> Vec<String>;

    /// Whether an agent exists (user file or built-in).
    fn has_agent(&self, name: &str) -> bool {
        self.agent_text(name).is_some()
    }

    /// Raw markdown content of the agent (user override or built-in).
    fn agent_text(&self, name: &str) -> Option<String>;

    /// Description from the agent's front matter, or empty if absent.
    fn agent_description(&self, name: &str) -> String {
        let text = self.agent_text(name).unwrap_or_default();
        Role::parse(name, &text).description().to_string()
    }

    /// Path to the user's file for this agent (used for editing, saving, deleting).
    fn agent_file(&self, name: &str) -> PathBuf;

    /// Ensures the user's agent file parent exists, copying a built-in agent first when absent.
    fn seed_user_agent_if_built_in(&self, name: &str) -> Result<PathBuf>;

    /// Persists an agent markdown definition to `path`.
    fn save_agent(&self, _name: &str, _content: &str, _path: &Path) -> Result<()> {
        bail!("AgentStore::save_agent is not configured")
    }
}

/// `None` when there is no one to call (including when already inside a delegated agent).
pub fn delegate_declaration(
    agent_store: &dyn AgentStore,
    is_delegate: bool,
    listed_delegates: Vec<String>,
) -> Option<FunctionDeclaration> {
    if is_delegate {
        return None;
    }
    let agents: Vec<String> = listed_delegates
        .into_iter()
        .filter(|v| agent_store.has_agent(v))
        .collect();
    declare_agents(agent_store, &agents)
}

/// Builds the `delegate` declaration by fetching each agent's description from `agent_store`.
pub fn declare_agents(
    agent_store: &dyn AgentStore,
    agents: &[String],
) -> Option<FunctionDeclaration> {
    let described: Vec<(&str, String)> = agents
        .iter()
        .map(|name| (name.as_str(), agent_store.agent_description(name)))
        .collect();
    declare_delegate(&described)
}
