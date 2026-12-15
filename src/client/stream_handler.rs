//! What callers get from a streamed reply: its events, and what it adds up to.
use super::{ChatCompletionsOutput, ToolCall};
use crate::utils::AbortSignal;

use anyhow::{Context, Result};
use log::warn;
use tokio::sync::mpsc::UnboundedSender;

pub struct SseHandler {
    sender: UnboundedSender<SseEvent>,
    abort_signal: AbortSignal,
    buffer: String,
    tool_calls: Vec<ToolCall>,
    usage: Option<(u64, u64, u64)>,
    cache_write_extra: u64,
    is_cut: bool,
}

impl SseHandler {
    pub fn new(sender: UnboundedSender<SseEvent>, abort_signal: AbortSignal) -> Self {
        Self {
            sender,
            abort_signal,
            buffer: String::new(),
            tool_calls: Vec::new(),
            usage: None,
            cache_write_extra: 0,
            is_cut: false,
        }
    }

    pub fn text(&mut self, text: &str) -> Result<()> {
        self.add(text, SseEvent::Text)
    }

    /// Reasoning, with its tags: in the text of the reply, but it can be hidden.
    pub fn thinking(&mut self, text: &str) -> Result<()> {
        self.add(text, SseEvent::Thinking)
    }

    fn add(&mut self, text: &str, event: fn(String) -> SseEvent) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.buffer.push_str(text);
        let ret = self
            .sender
            .send(event(text.to_string()))
            .with_context(|| "Failed to send a piece of the reply");
        if let Err(err) = ret {
            if self.abort_signal.aborted() {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    pub fn done(&mut self) {
        let ret = self.sender.send(SseEvent::Done);
        if ret.is_err() {
            if self.abort_signal.aborted() {
                return;
            }
            warn!("Failed to send SseEvent:Done");
        }
    }

    pub fn tool_call(&mut self, call: ToolCall) -> Result<()> {
        self.tool_calls.push(call);
        Ok(())
    }

    pub fn abort(&self) -> AbortSignal {
        self.abort_signal.clone()
    }

    pub fn usage(&mut self, input_tokens: u64, cached_tokens: u64, output_tokens: u64) {
        self.usage = Some((input_tokens, cached_tokens, output_tokens));
    }

    pub fn cache_write(&mut self, extra: u64) {
        self.cache_write_extra = extra;
    }

    pub fn cut(&mut self) {
        self.is_cut = true;
    }

    pub fn into_output(self) -> ChatCompletionsOutput {
        ChatCompletionsOutput {
            text: self.buffer,
            tool_calls: self.tool_calls,
            input_tokens: self.usage.map(|(input, _, _)| input),
            output_tokens: self.usage.map(|(_, _, output)| output),
            cached_tokens: self.usage.map(|(_, cached, _)| cached),
            cache_write_extra: self.cache_write_extra,
            is_cut: self.is_cut,
        }
    }
}

#[derive(Debug)]
pub enum SseEvent {
    Text(String),
    Thinking(String),
    Done,
}
