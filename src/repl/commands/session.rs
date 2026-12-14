//! Sessions: conversations kept across messages, and saved on demand.
use super::menu::{Choice, choose};
use super::{Flow, Invocation};
use crate::chat::{Conversation, Kind, TEMP_SESSION_NAME};
use crate::utils::abortable_run_with_spinner;
use crate::utils::icons::OK;

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

/// `:session <name>` opens or creates it. `:session` alone shows them.
pub fn session(call: &Invocation) -> Result<Flow> {
    let name = match call.args() {
        Some(name) => Some(name.to_string()),
        None => {
            let conversation = call.config.conversation.read();
            let current = conversation.session.as_ref().map(|v| v.name().to_string());
            let names = conversation.list_sessions();
            let saved = names
                .iter()
                .filter(|v| *v != TEMP_SESSION_NAME)
                .map(|v| Choice::new(v, "", current.as_ref() == Some(v)));
            let mut choices = vec![Choice::new(
                TEMP_SESSION_NAME,
                "a new one, to name when you save it",
                false,
            )];
            choices.extend(saved);
            drop(conversation);
            choose("Session:", choices)?
        }
    };
    if let Some(name) = name {
        call.config.conversation.write().use_session(Some(&name))?;
    }
    Ok(Flow::Continue)
}

pub fn clear(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().empty_session()?;
    Ok(Flow::Continue)
}

pub fn compress(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let compress = Conversation::compress_session(&call.config);
        abortable_run_with_spinner(compress, "Compressing", call.abort_signal.clone()).await?;
        println!("{OK} Successfully compressed the session.");
        Ok(Flow::Continue)
    })
}

pub fn show(call: &Invocation) -> Result<Flow> {
    let info = call.config.conversation.read().session_info()?;
    println!("{info}");
    Ok(Flow::Continue)
}

/// `:stats`: tokens, cache hit rate, cost, and rounds of the current mode.
pub fn stats(call: &Invocation) -> Result<Flow> {
    let output = call.config.conversation.read().usage_stats()?;
    print!("{output}");
    Ok(Flow::Continue)
}

pub fn edit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().edit_session()?;
    Ok(Flow::Continue)
}

/// `:session save [name]`, and `:w`.
pub fn save(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().save_session(call.args())?;
    Ok(Flow::Continue)
}

/// `:wq`: saves first, so a failed save keeps the REPL open. Leaving the REPL
/// exits the session.
pub fn save_and_exit(call: &Invocation) -> Result<Flow> {
    save(call)?;
    Ok(Flow::Exit)
}

/// An agent's session is left through the agent.
pub fn leave(call: &Invocation) -> Result<Flow> {
    let mut conversation = call.config.conversation.write();
    match conversation.agent.is_some() {
        true => conversation.exit_agent_session()?,
        false => conversation.exit_session()?,
    }
    Ok(Flow::Continue)
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    Conversation::delete(&call.config, Kind::Session, call.args())?;
    Ok(Flow::Continue)
}
