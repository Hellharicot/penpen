//! Pure schema builder for the `delegate` tool.
use crate::domain::client::FunctionDeclaration;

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
