//! RAG: answering from a set of documents.
use super::{Flow, Invocation};
use crate::chat::Conversation;

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

pub fn rag(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        Conversation::use_rag(&call.config, call.args(), call.abort_signal.clone()).await?;
        Ok(Flow::Continue)
    })
}

pub fn edit_docs(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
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

pub fn info(call: &Invocation) -> Result<Flow> {
    let info = call.config.conversation.read().rag_info()?;
    print!("{info}");
    Ok(Flow::Continue)
}

pub fn exit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_rag()?;
    Ok(Flow::Continue)
}
