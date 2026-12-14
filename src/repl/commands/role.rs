//! Roles: a prompt and settings to talk with.
use super::menu::{Choice, choose};
use super::reply::ask;
use super::{Flow, Invocation};
use crate::chat::{Conversation, Input, Kind};

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

/// `:role <name>` switches to the role, creating it if needed. `:role <name> <text>`
/// sends the text with the role, without switching. `:role` alone shows them.
pub fn role(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        let chosen = match call.args() {
            Some(_) => None,
            None => choose_role(&call)?,
        };
        let Some(args) = call.args().or(chosen.as_deref()) else {
            return Ok(Flow::Continue);
        };
        match args.split_once(['\n', ' ']) {
            Some((name, text)) => {
                let role = config.conversation.read().retrieve_role(name.trim())?;
                let input = Input::from_str(config, text, Some(role));
                ask(config, call.abort_signal.clone(), input, false).await?;
            }
            None => {
                let name = args;
                if !Conversation::has_role(name) {
                    config.conversation.write().new_role(name)?;
                }
                config.conversation.write().use_role(name)?;
            }
        }
        Ok(Flow::Continue)
    })
}

fn choose_role(call: &Invocation) -> Result<Option<String>> {
    let names = Conversation::list_roles();
    if names.is_empty() {
        bail!("No role yet: `:role <name>` creates one");
    }
    let current = call.config.conversation.read().extract_role();
    let choices = names.iter().map(|name| {
        let prompt = Conversation::role_prompt(name).unwrap_or_default();
        let mut lines = prompt.lines().map(|v| v.trim());
        let start: String = lines
            .find(|v| !v.is_empty())
            .map(|v| v.chars().take(60).collect())
            .unwrap_or_default();
        Choice::new(name, &start, current.name() == name)
    });
    choose("Role:", choices.collect())
}

pub fn show(call: &Invocation) -> Result<Flow> {
    let info = call.config.conversation.read().role_info()?;
    println!("{info}");
    Ok(Flow::Continue)
}

pub fn edit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().edit_role()?;
    Ok(Flow::Continue)
}

pub fn save(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().save_role(call.args())?;
    Ok(Flow::Continue)
}

pub fn leave(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_role()?;
    Ok(Flow::Continue)
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    Conversation::delete(&call.config, Kind::Role, call.args())?;
    Ok(Flow::Continue)
}
