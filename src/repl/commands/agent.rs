//! Agents: a role with its own tools, documents and conversation starters.
use super::reply::ask;
use super::{Flow, Invocation};
use crate::chat::{AgentVariables, AppContext, Conversation, Input, is_reserved_agent_name};
use crate::render::print_markdown;
use crate::repl::parse::{split_args_text, split_first_arg};
use crate::utils::{AbortSignal, dimmed_text};

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

pub fn agent(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        match split_first_arg(call.args()) {
            Some((name, args)) => {
                use_agent(&call.config, call.abort_signal.clone(), name, args).await?
            }
            None => println!(r#"Usage: :agent <agent-name> [session-name] [key=value]..."#),
        }
        Ok(Flow::Continue)
    })
}

/// `:starter <n>` sends the agent's n-th conversation starter; `:starter` lists them.
pub fn starter(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        let Some(id) = call.args() else {
            let banner = config.conversation.read().agent_banner()?;
            print_markdown(&config.settings.display.read(), &banner)?;
            return Ok(Flow::Continue);
        };
        let mut text = None;
        if let Some(agent) = config.conversation.read().agent.as_ref() {
            for (i, value) in agent.conversation_staters().iter().enumerate() {
                if (i + 1).to_string() == id {
                    text = Some(value.clone());
                }
            }
        }
        let Some(text) = text else {
            bail!("Invalid starter value");
        };
        println!("{}", dimmed_text(&format!(">> {text}")));
        let input = Input::from_str(config, &text, None);
        ask(config, call.abort_signal.clone(), input, true).await?;
        Ok(Flow::Continue)
    })
}

pub fn edit_config(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().edit_agent_config()?;
    Ok(Flow::Continue)
}

pub fn info(call: &Invocation) -> Result<Flow> {
    let info = call.config.conversation.read().agent_info()?;
    print!("{info}");
    Ok(Flow::Continue)
}

pub fn exit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_agent()?;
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
    if is_reserved_agent_name(agent_name) {
        bail!(
            "`{agent_name}` est un nom réservé au harnais (espace de noms `%...%`) : le routage interne seul est autorisé."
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
