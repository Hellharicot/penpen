//! Roles: a prompt and settings to talk with.
use super::reply::ask;
use super::{Flow, Invocation};
use crate::chat::{Conversation, Input};

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

/// `:role <name>` switches to the role, creating it if needed. `:role <name> <text>`
/// sends the text with the role, without switching.
pub fn role(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        let Some(args) = call.args() else {
            println!(
                r#"Usage:
    :role <name>                    # If the role exists, switch to it; otherwise, create a new role
    :role <name> [text]...          # Temporarily switch to the role, send the text, and switch back"#
            );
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

pub fn info(call: &Invocation) -> Result<Flow> {
    let info = call.config.conversation.read().role_info()?;
    print!("{info}");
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

pub fn exit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_role()?;
    Ok(Flow::Continue)
}
