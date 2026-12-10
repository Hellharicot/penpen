//! Assembles the pieces of a streamed reply: reasoning, text, tool calls and usage.
use super::thinking::ThinkingBlock;
use super::{SseHandler, ToolCall};

use anyhow::{Context, Result};
use serde_json::{Value, json};

#[derive(Debug, Default)]
struct PartialCall {
    index: u64,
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

    /// A piece of an OpenAI-style `tool_calls` item. It continues the last call with
    /// the same index, unless it brings a different id: some servers send every call
    /// with index 0.
    pub fn tool_call_delta(&mut self, item: &Value) -> Result<()> {
        self.close_thinking()?;
        let index = item["index"].as_u64().unwrap_or_default();
        let id = item["id"].as_str().filter(|v| !v.is_empty());
        let position = self.calls.iter().rposition(|call| {
            call.index == index && (id.is_none() || call.id.is_none() || call.id.as_deref() == id)
        });
        let position = position.unwrap_or_else(|| {
            self.calls.push(PartialCall {
                index,
                ..Default::default()
            });
            self.calls.len() - 1
        });
        let call = &mut self.calls[position];
        if let Some(id) = id {
            call.id = Some(id.to_string());
        }
        if let Some(name) = item["function"]["name"].as_str() {
            // Some servers repeat the name, possibly growing, instead of sending the rest.
            if !name.is_empty() && name.starts_with(&call.name) {
                call.name = name.to_string();
            } else {
                call.name.push_str(name);
            }
        }
        match &item["function"]["arguments"] {
            Value::Null => {}
            Value::String(arguments) => call.arguments.push_str(arguments),
            arguments => call.arguments.push_str(&arguments.to_string()),
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::StreamWriter;
    use crate::client::SseHandler;
    use crate::utils::create_abort_signal;

    use serde_json::{Value, json};
    use tokio::sync::mpsc::unbounded_channel;

    fn assemble(items: &[Value]) -> Value {
        let (tx, _rx) = unbounded_channel();
        let mut handler = SseHandler::new(tx, create_abort_signal());
        let mut writer = StreamWriter::new(&mut handler);
        for item in items {
            writer.tool_call_delta(item).unwrap();
        }
        writer.finish().unwrap();
        let calls = handler.tool_calls().iter();
        calls.map(|v| json!([v.id, v.name, v.arguments])).collect()
    }

    fn item(index: u64, id: Option<&str>, name: Option<&str>, arguments: &str) -> Value {
        json!({"index": index, "id": id, "function": {"name": name, "arguments": arguments}})
    }

    #[test]
    fn interleaved_calls_are_separated_by_index() {
        let calls = assemble(&[
            item(0, Some("a"), Some("one"), "{\"x\""),
            item(1, Some("b"), Some("two"), "{\"y\""),
            item(0, None, None, ":1}"),
            item(1, None, None, ":2}"),
        ]);
        assert_eq!(
            calls,
            json!([["a", "one", {"x": 1}], ["b", "two", {"y": 2}]])
        );
    }

    #[test]
    fn calls_that_all_use_index_zero_are_separated_by_id() {
        let calls = assemble(&[
            item(0, Some("a"), Some("one"), "{\"x\":"),
            item(0, Some("a"), None, "1}"),
            item(0, Some("b"), Some("two"), ""),
        ]);
        assert_eq!(calls, json!([["a", "one", {"x": 1}], ["b", "two", {}]]));
    }

    #[test]
    fn repeated_and_split_names_are_merged() {
        let calls = assemble(&[
            item(0, None, Some("get_"), ""),
            item(0, None, Some("get_time"), ""),
            item(1, None, Some("get_"), ""),
            item(1, None, Some("date"), ""),
        ]);
        assert_eq!(
            calls,
            json!([[null, "get_time", {}], [null, "get_date", {}]])
        );
    }
}
