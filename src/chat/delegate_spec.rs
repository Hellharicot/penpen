//! Adapter connecting the pure `delegate` tool schema to stored agents.
use crate::domain::client::FunctionDeclaration;
pub use crate::domain::tools::DELEGATE;
use crate::domain::tools::declare_delegate;
use crate::infra::storage::agents::{agent_description, has_agent};

/// `None` when there is no one to call (including when already inside a delegated agent).
pub fn delegate_declaration(
    is_delegate: bool,
    listed_delegates: Vec<String>,
) -> Option<FunctionDeclaration> {
    if is_delegate {
        return None;
    }
    let agents: Vec<String> = listed_delegates
        .into_iter()
        .filter(|v| has_agent(v))
        .collect();
    declare(&agents)
}

pub(super) fn declare(agents: &[String]) -> Option<FunctionDeclaration> {
    let described: Vec<(&str, String)> = agents
        .iter()
        .map(|name| (name.as_str(), agent_description(name)))
        .collect();
    declare_delegate(&described)
}
