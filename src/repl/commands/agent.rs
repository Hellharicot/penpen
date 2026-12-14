//! Agents: a role with its own tools and documents.
use super::menu::{Choice, choose};
use super::{Flow, Invocation};
use crate::chat::{
    AgentVariables, AppContext, Conversation, Kind, agent_description, is_internal_agent_name,
    list_agents,
};
use crate::config::paths;
use crate::repl::parse::{split_args_text, split_first_arg};
use crate::utils::AbortSignal;

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

/// `:agent <name>` uses it. `:agent` alone shows them.
pub fn agent(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let chosen = match call.args() {
            Some(_) => None,
            None => choose_agent(&call)?,
        };
        let args = call.args().or(chosen.as_deref());
        if let Some((name, args)) = split_first_arg(args) {
            use_agent(&call.config, call.abort_signal.clone(), name, args).await?;
        }
        Ok(Flow::Continue)
    })
}

fn choose_agent(call: &Invocation) -> Result<Option<String>> {
    let names = list_agents();
    if names.is_empty() {
        bail!("No agent in '{}'", paths::agents_dir().display());
    }
    let current = call.config.conversation.read();
    let current = current.agent.as_ref().map(|v| v.name().to_string());
    let choices = names
        .iter()
        .map(|v| Choice::new(v, &agent_description(v), current.as_ref() == Some(v)));
    choose("Agent:", choices.collect())
}

pub fn edit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().edit_agent_config()?;
    Ok(Flow::Continue)
}

pub fn show(call: &Invocation) -> Result<Flow> {
    let info = call.config.conversation.read().agent_info()?;
    print!("{info}");
    Ok(Flow::Continue)
}

pub fn leave(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_agent()?;
    Ok(Flow::Continue)
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    Conversation::delete(&call.config, Kind::Agent, call.args())?;
    Ok(Flow::Continue)
}

/// For `:agent <name> ...` and `:@<name> ...`: an optional session name, then
/// `key=value` variables.
pub async fn use_agent(
    config: &AppContext,
    abort_signal: AbortSignal,
    agent_name: &str,
    args: Option<&str>,
) -> Result<()> {
    if is_internal_agent_name(agent_name) {
        bail!(
            "`{agent_name}` is a name reserved for the harness (`%...%` namespace): only internal routing is allowed."
        );
    }
    let (new_args, _) = split_args_text(args.unwrap_or_default(), cfg!(windows));
    let (session_name, variable_pairs) = match new_args.first() {
        Some(name) if name.contains('=') => (None, new_args.as_slice()),
        Some(name) => (Some(name.as_str()), &new_args[1..]),
        None => (None, &[] as &[String]),
    };
    let variables: AgentVariables = variable_pairs
        .iter()
        .filter_map(|v| v.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    if variables.len() != variable_pairs.len() {
        bail!("Some variable values are not key=value pairs");
    }
    if !variables.is_empty() {
        config.conversation.write().agent_variables = Some(variables);
    }
    let ret = Conversation::use_agent(config, agent_name, session_name, abort_signal).await;
    config.conversation.write().agent_variables = None;
    ret
}
