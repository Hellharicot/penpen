//! The schema of the `delegate` tool, separate from running a delegated turn.
use crate::domain::client::FunctionDeclaration;
use crate::infra::storage::agents::{agent_description, has_agent};

pub const DELEGATE: &str = "delegate";
const DECLARATION: &str = include_str!("../../assets/tools/delegate.yaml");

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
    if agents.is_empty() {
        return None;
    }
    let mut declaration: FunctionDeclaration =
        serde_yaml_ng::from_str(DECLARATION).expect("a valid declaration");
    let properties = declaration.parameters.properties.as_mut()?;
    let agent = properties.get_mut("agent")?;
    let lines = agents
        .iter()
        .map(|v| format!("\n- {v}: {}", agent_description(v)));
    let described = agent.description.take().unwrap_or_default() + &lines.collect::<String>();
    agent.description = Some(described);
    agent.enum_value = Some(agents.to_vec());
    Some(declaration)
}
