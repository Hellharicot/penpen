//! Which agents exist, and the internal agents (`%role%`) users cannot select.
use super::AgentDefinition;
use crate::config::paths;

use std::fs::read_to_string;
use std::path::Path;

/// Agents named `%role%` are internal: DEV mode runs them on the DEV model, and
/// users can neither list nor select them.
pub fn is_internal_agent_name(name: &str) -> bool {
    internal_agent_role(name).is_some()
}

pub(super) fn list_agents_from(agents_dir: &Path) -> Vec<String> {
    let mut agents = std::collections::BTreeSet::new();

    if let Ok(entries) = std::fs::read_dir(agents_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && path.join(paths::AGENT_CARD_FILE_NAME).is_file()
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
                && !is_internal_agent_name(name)
            {
                agents.insert(name.to_string());
            }
        }
    }

    let agents_file = agents_dir.join("agents.txt");
    if let Ok(contents) = read_to_string(agents_file) {
        for line in contents.lines() {
            let name = line.trim();
            if !name.is_empty() && !is_internal_agent_name(name) {
                agents.insert(name.to_string());
            }
        }
    }

    agents.into_iter().collect()
}

pub fn list_agents() -> Vec<String> {
    list_agents_from(&paths::agents_dir())
}

/// From its card. Empty when it has none.
pub fn agent_description(name: &str) -> String {
    let card = AgentDefinition::load(&paths::agent_card_file(name));
    card.map(|v| v.description).unwrap_or_default()
}

/// The role of an internal agent: `dev` for `%dev%`. `None` for any other name.
pub fn internal_agent_role(name: &str) -> Option<&str> {
    name.strip_prefix('%')
        .and_then(|s| s.strip_suffix('%'))
        .filter(|role| !role.is_empty() && !role.contains('%'))
}

pub fn complete_agent_variables(agent_name: &str) -> Vec<(String, Option<String>)> {
    let index_path = paths::agent_card_file(agent_name);
    if !index_path.exists() {
        return vec![];
    }
    let Ok(definition) = AgentDefinition::load(&index_path) else {
        return vec![];
    };
    definition
        .variables
        .iter()
        .map(|v| {
            let description = match &v.default {
                Some(default) => format!("{} [default: {default}]", v.description),
                None => v.description.clone(),
            };
            (format!("{}=", v.name), Some(description))
        })
        .collect()
}
