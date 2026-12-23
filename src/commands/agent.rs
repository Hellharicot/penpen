//! Agents: a model with a system prompt and, if it has them, its own settings, tools and agents
//! to call.
use super::reply::ask;
use super::types::{Flow, Invocation, show_data_window};
use crate::chat::{AppContext, Conversation, Input, Kind};
use crate::domain::commands::menu::{Choice, choose};
use crate::domain::ui_port::say;
use crate::infra::storage::agents::{agent_description, is_internal_agent_name, list_agents};

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

/// `:agent <name>` switches to the agent, creating it if needed. `:agent <name> <text>` sends
/// the text to the agent, without switching. `:agent` alone shows them.
pub fn agent(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let chosen = match call.args() {
            Some(_) => None,
            None => choose_agent(&call)?,
        };
        if let Some(args) = call.args().or(chosen.as_deref()) {
            use_agent(&call, args).await?;
        }
        Ok(Flow::Continue)
    })
}

/// For `:agent <name> ...` and `:@<name> ...`.
pub async fn use_agent(call: &Invocation, args: &str) -> Result<()> {
    let config = &call.config;
    let (name, text) = match args.split_once(['\n', ' ']) {
        Some((name, text)) => (name.trim(), Some(text)),
        None => (args.trim(), None),
    };
    check_name(name)?;
    match text {
        Some(text) => {
            let agent = config.conversation.read().retrieve_agent(name)?;
            let input = Input::from_str(config, text, Some(agent));
            ask(config, call.abort_signal.clone(), input).await
        }
        None => switch(config, name),
    }
}

fn switch(config: &AppContext, name: &str) -> Result<()> {
    if !Conversation::has_agent(name) {
        config.conversation.write().new_agent(name)?;
    }
    config.conversation.write().use_agent(name)?;
    say!(Done, "Agent: {name}.");
    Ok(())
}

fn check_name(name: &str) -> Result<()> {
    if is_internal_agent_name(name) {
        bail!("`{name}` belongs to CODE mode: its agents only run there");
    }
    Ok(())
}

fn choose_agent(call: &Invocation) -> Result<Option<String>> {
    let names = list_agents();
    let current = call
        .config
        .conversation
        .read()
        .agent_name()
        .map(String::from);
    let choices = names
        .iter()
        .map(|v| Choice::new(v, &agent_description(v), current.as_deref() == Some(v)));
    choose("Agent:", choices.collect())
}

pub fn show(call: &Invocation) -> Result<Flow> {
    let conv = call.config.conversation.read();
    let title = conv
        .agent_name()
        .map(|n| format!("Agent: {n}"))
        .unwrap_or_else(|| "Agent".to_string());
    let info = conv.agent_info()?;
    drop(conv);
    Ok(show_data_window(&title, &info))
}

pub fn edit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().edit_agent()?;
    Ok(Flow::Continue)
}

pub fn save(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().save_agent(call.args())?;
    Ok(Flow::Continue)
}

pub fn leave(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_agent()?;
    say!(Done, "Left agent.");
    Ok(Flow::Continue)
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    crate::chat::delete_item(&call.config, Kind::Agent, call.args())?;
    Ok(Flow::Continue)
}
