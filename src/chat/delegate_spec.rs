//! Adapter connecting the pure `delegate` tool schema to stored agents.
use crate::domain::client::FunctionDeclaration;
use crate::domain::conversation::agents::AgentStore;
pub use crate::domain::tools::DELEGATE;
use crate::domain::tools::declare_delegate;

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
    declare(agent_store, &agents)
}

pub(super) fn declare(
    agent_store: &dyn AgentStore,
    agents: &[String],
) -> Option<FunctionDeclaration> {
    let described: Vec<(&str, String)> = agents
        .iter()
        .map(|name| (name.as_str(), agent_store.agent_description(name)))
        .collect();
    declare_delegate(&described)
}
