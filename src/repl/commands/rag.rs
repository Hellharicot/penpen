//! RAG: answering from a set of documents.
use super::menu::{Choice, choose};
use super::{Flow, Invocation};
use crate::chat::{Conversation, Kind, TEMP_RAG_NAME};

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

/// `:rag <name>` opens or creates it. `:rag` alone shows them.
pub fn rag(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let name = match call.args() {
            Some(name) => Some(name.to_string()),
            None => {
                let current = call.config.conversation.read().rag.clone();
                let is_current = |name: &str| current.as_ref().is_some_and(|v| v.name() == name);
                let names = Conversation::list_rags();
                let saved = names
                    .iter()
                    .filter(|v| *v != TEMP_RAG_NAME)
                    .map(|v| Choice::new(v, "", is_current(v)));
                let new = Choice::new(TEMP_RAG_NAME, "a new one, that is not kept", false);
                choose("RAG:", [new].into_iter().chain(saved).collect())?
            }
        };
        let Some(name) = name else {
            return Ok(Flow::Continue);
        };
        let name = (name != TEMP_RAG_NAME).then_some(name.as_str());
        Conversation::use_rag(&call.config, name, call.abort_signal.clone()).await?;
        Ok(Flow::Continue)
    })
}

pub fn docs(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        Conversation::edit_rag_docs(&call.config, call.abort_signal.clone()).await?;
        Ok(Flow::Continue)
    })
}

pub fn rebuild(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        Conversation::rebuild_rag(&call.config, call.abort_signal.clone()).await?;
        Ok(Flow::Continue)
    })
}

pub fn sources(call: &Invocation) -> Result<Flow> {
    let output = Conversation::rag_sources(&call.config)?;
    println!("{output}");
    Ok(Flow::Continue)
}

pub fn show(call: &Invocation) -> Result<Flow> {
    let info = call.config.conversation.read().rag_info()?;
    print!("{info}");
    Ok(Flow::Continue)
}

pub fn leave(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_rag()?;
    Ok(Flow::Continue)
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    Conversation::delete(&call.config, Kind::Rag, call.args())?;
    Ok(Flow::Continue)
}
