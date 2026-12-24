use super::super::models;
use super::request::{Params, Request, SystemBlock, Tool, build_messages, read_reasoning};
use super::response::{Event, Response, StreamState, finish};
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, Model, extract_system_message,
};
use crate::infra::client::providers::provider::{ApiKeyProvider, Auth};
use crate::infra::client::providers::stream_writer::{StreamWriter, with_thinking};
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::{Result, bail};
use serde_json::{Value, json};

pub const CLAUDE: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.anthropic.com/v1"),
    other_key_variable: Some("ANTHROPIC_API_KEY"),
    auth: Auth::Header("x-api-key"),
    headers: &[
        ("anthropic-version", "2026-10-21"),
        // For `block_binding`.
        ("anthropic-beta", "thinking-binding-controls-2026-08-01"),
    ],
    models: Some(&models::MODELS),
    chat_path: "/messages",
    ..ApiKeyProvider::new("claude", &ClaudeFormat)
};

/// The API requires a limit. All the models still served can write this much.
const DEFAULT_MAX_TOKENS: isize = 64_000;

#[derive(Clone)]
pub struct ClaudeFormat;

impl WireFormat for ClaudeFormat {
    type Request = Request;
    type Response = Response;
    type Event = Event;
    type StreamState = StreamState;
    type Params = Params;

    /// The temperature and `top_p` are left out: the API refuses them.
    fn build_request(
        &self,
        data: ChatCompletionsData,
        mut params: Params,
        model: &Model,
    ) -> Result<Request> {
        let mut messages = data.messages;
        let system = extract_system_message(&mut messages).filter(|v| !v.is_empty());
        let tools = data.functions.filter(|v| !v.is_empty());
        if tools.is_none() {
            // About the tools of the request.
            params.tool_choice = None;
        }
        let (thinking, effort) = read_reasoning(model)?;
        if let Some(effort) = effort {
            let config = params.output_config.get_or_insert_default();
            config.insert("effort".into(), effort.into());
        }
        // Claude caches nothing unless asked: here, all that is sent. The end moves at each
        // request, so the start has its own mark, for what begins with the same instructions.
        let cache_control = params.cache_control.take().unwrap_or_else(|| {
            let default = [("type".to_string(), json!("ephemeral"))];
            default.into_iter().collect()
        });
        let mut generated_ids = 0;
        let messages = messages.into_iter();
        let messages = messages.flat_map(|v| build_messages(v, &mut generated_ids));
        Ok(Request {
            model: model.real_name().to_string(),
            max_tokens: model.max_output_tokens().unwrap_or(DEFAULT_MAX_TOKENS),
            system: system.map(|text| {
                vec![SystemBlock {
                    kind: "text",
                    text,
                    cache_control: cache_control.clone(),
                }]
            }),
            messages: messages.collect(),
            cache_control,
            thinking,
            params,
            stream: data.stream.then_some(true),
            tools: tools.map(|v| v.into_iter().map(Tool::from).collect()),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let is_cut = response.stop.is_cut()?;
        let texts = |kind: &str, field: &str| -> Vec<&str> {
            let blocks = response.content.iter().filter(|v| v["type"] == kind);
            let texts = blocks.filter_map(|v| v[field].as_str());
            texts.filter(|v| !v.is_empty()).collect()
        };
        let thinking = texts("thinking", "thinking").join("\n\n");
        let text = texts("text", "text").concat();
        let usage = response.usage;
        Ok(ChatCompletionsOutput {
            text: with_thinking(Some(thinking.as_str()).filter(|v| !v.is_empty()), &text),
            tool_calls: finish(response.content, is_cut)?,
            input_tokens: Some(usage.all_input_tokens()),
            output_tokens: Some(usage.output_tokens),
            cached_tokens: Some(usage.cache_read_input_tokens),
            cache_write_extra: usage.cache_write_extra(),
            is_cut,
        })
    }

    fn on_event(
        &self,
        state: &mut StreamState,
        event: Event,
        out: &mut StreamWriter,
    ) -> Result<()> {
        match event {
            Event::MessageStart { message } => state.usage = message.usage,
            Event::ContentBlockStart { content_block } => {
                let is_thinking = |v: &Value| v["type"] == "thinking";
                if is_thinking(&content_block) && state.content.last().is_some_and(is_thinking) {
                    state.needs_blank_line = true;
                }
                state.content.push(content_block);
            }
            Event::ContentBlockDelta { delta } => state.on_delta(delta, out)?,
            Event::ContentBlockStop => state.on_block_end()?,
            Event::MessageDelta { delta, usage } => {
                out.usage(
                    state.usage.all_input_tokens(),
                    state.usage.cache_read_input_tokens,
                    usage.output_tokens,
                );
                out.cache_write(state.usage.cache_write_extra());
                if delta.is_cut()? {
                    state.is_cut = true;
                    out.cut();
                }
            }
            Event::Error { error } => {
                // As when the request is refused at once, so that it is tried again.
                let status = match error.kind.as_str() {
                    "overloaded_error" => " (status: 529)",
                    "api_error" => " (status: 500)",
                    _ => "",
                };
                bail!("{} (type: {}){status}", error.message, error.kind);
            }
            Event::Other => {}
        }
        Ok(())
    }

    fn on_end(&self, state: &mut StreamState, out: &mut StreamWriter) -> Result<()> {
        for call in finish(std::mem::take(&mut state.content), state.is_cut)? {
            out.tool_call(call)?;
        }
        Ok(())
    }
}
