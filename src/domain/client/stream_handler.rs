//! Events emitted while a reply streams from a provider, and the sink that receives them.
use super::tool::ToolCall;
use crate::base::AbortSignal;

use anyhow::Result;

#[derive(Debug)]
pub enum SseEvent {
    Text(String),
    Thinking(String),
    Done,
}

/// Receives pieces of a streamed reply as a provider produces them.
pub trait StreamSink: Send {
    fn text(&mut self, text: &str) -> Result<()>;

    /// Reasoning, with its tags: in the text of the reply, but it can be hidden.
    fn thinking(&mut self, text: &str) -> Result<()>;

    fn done(&mut self);

    fn tool_call(&mut self, call: ToolCall) -> Result<()>;

    fn abort(&self) -> AbortSignal;

    fn usage(&mut self, input_tokens: u64, cached_tokens: u64, output_tokens: u64);

    fn cache_write(&mut self, extra: u64);

    fn cut(&mut self);
}
