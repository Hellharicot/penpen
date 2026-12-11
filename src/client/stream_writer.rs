//! Assembles the pieces of a streamed reply: reasoning, text, tool calls and usage.
use super::thinking::ThinkingBlock;
use super::{SseHandler, ToolCall};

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

    /// Text whose reasoning block the caller renders itself.
    pub fn raw_text(&mut self, text: &str) -> Result<()> {
        self.handler.text(text)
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
