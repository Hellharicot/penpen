//! Sessions: conversations kept across messages, and saved on demand.
use super::{Flow, Invocation};
use crate::chat::Conversation;
use crate::utils::abortable_run_with_spinner;

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

pub fn session(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().use_session(call.args())?;
    Conversation::maybe_autoname_session(call.config.clone());
    Ok(Flow::Continue)
}

pub fn empty(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().empty_session()?;
    Ok(Flow::Continue)
}

pub fn compress(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let compress = Conversation::compress_session(&call.config);
        abortable_run_with_spinner(compress, "Compressing", call.abort_signal.clone()).await?;
        println!("✓ Successfully compressed the session.");
        Ok(Flow::Continue)
    })
}

pub fn history(call: &Invocation) -> Result<Flow> {
    let info = call.config.conversation.read().session_info()?;
    print!("{info}");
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

/// `:save session [name]`, and `:w`.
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
pub fn exit(call: &Invocation) -> Result<Flow> {
    let mut conversation = call.config.conversation.write();
    match conversation.agent.is_some() {
        true => conversation.exit_agent_session()?,
        false => conversation.exit_session()?,
    }
    Ok(Flow::Continue)
}
