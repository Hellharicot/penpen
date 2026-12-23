//! Pure schema builder for the `delegate` tool.
use crate::domain::client::FunctionDeclaration;
use crate::domain::conversation::agents::AgentStore;

pub const DELEGATE: &str = "delegate";
const DECLARATION: &str = include_str!("../../../assets/tools/delegate.yaml");

/// Builds the `delegate` function declaration for the given `(name, description)` agent entries.
/// Returns `None` when `agents` is empty.
pub fn declare_delegate(agents: &[(&str, String)]) -> Option<FunctionDeclaration> {
    if agents.is_empty() {
        return None;
    }
    let mut declaration: FunctionDeclaration =
        serde_yaml_ng::from_str(DECLARATION).expect("a valid declaration");
    let properties = declaration.parameters.properties.as_mut()?;
    let agent = properties.get_mut("agent")?;
    let lines = agents
        .iter()
        .map(|(name, description)| format!("\n- {name}: {description}"));
    let described = agent.description.take().unwrap_or_default() + &lines.collect::<String>();
    agent.description = Some(described);
    agent.enum_value = Some(agents.iter().map(|(name, _)| (*name).to_string()).collect());
    Some(declaration)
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
