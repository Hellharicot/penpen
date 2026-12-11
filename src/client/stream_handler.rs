//! What callers get from a streamed reply: its events, and what it adds up to.
use super::ToolCall;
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
}

impl SseHandler {
    pub fn new(sender: UnboundedSender<SseEvent>, abort_signal: AbortSignal) -> Self {
        Self {
            sender,
            abort_signal,
            buffer: String::new(),
            tool_calls: Vec::new(),
            usage: None,
        }
    }

    pub fn text(&mut self, text: &str) -> Result<()> {
        // debug!("HandleText: {}", text);
        if text.is_empty() {
            return Ok(());
        }
        self.buffer.push_str(text);
        let ret = self
            .sender
            .send(SseEvent::Text(text.to_string()))
            .with_context(|| "Failed to send SseEvent:Text");
        if let Err(err) = ret {
            if self.abort_signal.aborted() {
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    pub fn done(&mut self) {
        // debug!("HandleDone");
        let ret = self.sender.send(SseEvent::Done);
        if ret.is_err() {
            if self.abort_signal.aborted() {
                return;
            }
            warn!("Failed to send SseEvent:Done");
        }
    }

    pub fn tool_call(&mut self, call: ToolCall) -> Result<()> {
        // debug!("HandleCall: {:?}", call);
        self.tool_calls.push(call);
        Ok(())
    }

    pub fn abort(&self) -> AbortSignal {
        self.abort_signal.clone()
    }

    pub fn tool_calls(&self) -> &[ToolCall] {
        &self.tool_calls
    }

    pub fn usage(&mut self, input_tokens: u64, cached_tokens: u64, output_tokens: u64) {
        self.usage = Some((input_tokens, cached_tokens, output_tokens));
    }

    pub fn take_with_usage(self) -> (String, Vec<ToolCall>, Option<(u64, u64, u64)>) {
        let Self {
            buffer,
            tool_calls,
            usage,
            ..
        } = self;
        (buffer, tool_calls, usage)
    }
}

#[derive(Debug)]
pub enum SseEvent {
    Text(String),
    Done,
}
