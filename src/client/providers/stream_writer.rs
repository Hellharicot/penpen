//! Assembles the pieces of a streamed reply: reasoning, text, tool calls and usage.
use crate::client::{SseHandler, ToolCall};

use anyhow::{Context, Result};
use serde_json::{Value, json};

#[derive(Debug, Default)]
struct PartialCall {
    id: Option<String>,
    name: String,
    arguments: String,
}

pub struct StreamWriter<'a> {
    handler: &'a mut SseHandler,
    thinking: ThinkingBlock,
    calls: Vec<PartialCall>,
}

impl<'a> StreamWriter<'a> {
    pub fn new(handler: &'a mut SseHandler) -> Self {
        Self {
            handler,
            thinking: Default::default(),
            calls: vec![],
        }
    }

    pub fn text(&mut self, text: &str) -> Result<()> {
        self.thinking.text(text, &mut |v| self.handler.text(v))
    }

    pub fn thinking(&mut self, text: &str) -> Result<()> {
        self.thinking.thinking(text, &mut |v| self.handler.text(v))
    }

    pub fn close_thinking(&mut self) -> Result<()> {
        self.thinking.close(&mut |v| self.handler.text(v))
    }

    /// A tool call that arrives whole.
    pub fn tool_call(&mut self, call: ToolCall) -> Result<()> {
        self.close_thinking()?;
        self.handler.tool_call(call)
    }

    pub fn start_tool_call(&mut self, id: &str, name: &str) -> Result<()> {
        self.close_thinking()?;
        self.calls.push(PartialCall {
            id: Some(id.to_string()),
            name: name.to_string(),
            ..Default::default()
        });
        Ok(())
    }

    /// More arguments for the last tool call started.
    pub fn tool_arguments(&mut self, arguments: &str) {
        if let Some(call) = self.calls.last_mut() {
            call.arguments.push_str(arguments);
        }
    }

    pub fn usage(&mut self, input_tokens: u64, cached_tokens: u64, output_tokens: u64) {
        self.handler
            .usage(input_tokens, cached_tokens, output_tokens);
    }

    /// The answer stopped at a limit.
    pub fn cut(&mut self) {
        self.handler.cut();
    }

    pub fn finish(mut self) -> Result<()> {
        self.close_thinking()?;
        for call in self.calls {
            if !call.name.is_empty() {
                let arguments = parse_arguments(&call.name, &call.arguments)?;
                self.handler
                    .tool_call(ToolCall::new(call.name, arguments, call.id))?;
            }
        }
        Ok(())
    }
}

pub fn parse_arguments(name: &str, arguments: &str) -> Result<Value> {
    if arguments.trim().is_empty() {
        return Ok(json!({}));
    }
    arguments
        .parse()
        .with_context(|| format!("Tool call '{name}' have non-JSON arguments '{arguments}'"))
}

// ---- Reasoning ------------------------------------------------------------------

const OPEN: &str = "<think>\n";
const CLOSE: &str = "\n</think>\n\n";

type Sink<'a> = &'a mut dyn FnMut(&str) -> Result<()>;

/// Opens and closes the block as reasoning and answer text arrive in pieces.
#[derive(Debug, Default)]
struct ThinkingBlock {
    is_open: bool,
}

impl ThinkingBlock {
    fn thinking(&mut self, text: &str, out: Sink) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if !self.is_open {
            out(OPEN)?;
            self.is_open = true;
        }
        out(text)
    }

    fn text(&mut self, text: &str, out: Sink) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.close(out)?;
        out(text)
    }

    fn close(&mut self, out: Sink) -> Result<()> {
        if self.is_open {
            out(CLOSE)?;
            self.is_open = false;
        }
        Ok(())
    }
}

pub fn with_thinking(thinking: Option<&str>, text: &str) -> String {
    match thinking {
        Some(thinking) => format!("{OPEN}{thinking}{CLOSE}{text}"),
        None => text.to_string(),
    }
}

/// The reasoning a text starts with, and the rest.
pub fn split_thinking(text: &str) -> (Option<&str>, &str) {
    let block = text.trim_start().strip_prefix(OPEN.trim_end());
    match block.and_then(|v| v.split_once(CLOSE.trim())) {
        Some((thinking, rest)) => {
            let thinking = Some(thinking.trim()).filter(|v| !v.is_empty());
            (thinking, rest.trim_start())
        }
        None => (None, text),
    }
}

#[cfg(test)]
mod tests {
    use super::{split_thinking, with_thinking};

    #[test]
    fn reasoning_is_told_from_the_answer() {
        let text = with_thinking(Some("hm"), "Use <think> tags.");
        assert_eq!(split_thinking(&text), (Some("hm"), "Use <think> tags."));
        assert_eq!(
            split_thinking("No <think>a</think>"),
            (None, "No <think>a</think>")
        );
        assert_eq!(split_thinking("<think>\n</think>\n\nHi"), (None, "Hi"));
        assert_eq!(
            split_thinking("<think>\nnever closed"),
            (None, "<think>\nnever closed")
        );
    }
}
