use super::super::models;
use super::request::{Params, Request, Tool, build_messages, cache_key, read_reasoning};
use super::response::{PartialCall, Piece, Response, StreamState, is_cut, read_content};
use crate::domain::client::{ChatCompletionsData, ChatCompletionsOutput, Model};
use crate::infra::client::providers::provider::ApiKeyProvider;
use crate::infra::client::providers::stream_writer::{StreamWriter, with_thinking};
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::{Result, bail};

pub const MISTRAL: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://api.mistral.ai/v1"),
    endpoints: &[("eu", "https://api.eu.mistral.ai/v1")],
    models: Some(&models::MODELS),
    chat_path: "/chat/completions",
    ..ApiKeyProvider::new("mistral", &MistralFormat)
};

#[derive(Clone)]
pub struct MistralFormat;

impl WireFormat for MistralFormat {
    type Request = Request;
    type Response = Response;
    /// Every event of the stream is a partial reply.
    type Event = Response;
    type StreamState = StreamState;
    type Params = Params;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        mut params: Params,
        model: &Model,
    ) -> Result<Request> {
        let messages = build_messages(data.messages, model.can_reason());
        let tools = data.functions.filter(|v| !v.is_empty());
        if tools.is_none() {
            // About the tools of the request: refused without any.
            params.tool_choice = None;
            params.parallel_tool_calls = None;
        }
        Ok(Request {
            model: model.real_name().to_string(),
            prompt_cache_key: cache_key(&messages)?,
            messages,
            max_tokens: model.max_tokens_param(),
            temperature: data.temperature,
            top_p: data.top_p,
            reasoning: read_reasoning(model)?,
            params,
            tools: tools.map(|v| v.into_iter().map(Tool::new).collect()),
            stream: data.stream.then_some(true),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let Some(choice) = response.choices.into_iter().next() else {
            bail!("No answer in the reply");
        };
        let is_cut = is_cut(choice.finish_reason)?;
        let (mut thinking, mut text) = (String::new(), String::new());
        for piece in read_content(choice.message.content) {
            match piece {
                Piece::Thinking(v) => thinking.push_str(&v),
                Piece::Text(v) => text.push_str(&v),
            }
        }
        let calls = choice.message.tool_calls.into_iter().map(PartialCall::new);
        let usage = response.usage.unwrap_or_default();
        Ok(ChatCompletionsOutput {
            text: with_thinking(Some(thinking.trim()).filter(|v| !v.is_empty()), &text),
            tool_calls: calls.map(|v| v.finish(is_cut)).collect::<Result<_>>()?,
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
            cached_tokens: usage.prompt_tokens_details.cached_tokens,
            cache_write_extra: 0,
            is_cut,
        })
    }

    fn on_event(
        &self,
        state: &mut StreamState,
        event: Response,
        out: &mut StreamWriter,
    ) -> Result<()> {
        if let Some(usage) = event.usage {
            out.usage(
                usage.prompt_tokens.unwrap_or_default(),
                usage
                    .prompt_tokens_details
                    .cached_tokens
                    .unwrap_or_default(),
                usage.completion_tokens.unwrap_or_default(),
            );
        }
        let Some(choice) = event.choices.into_iter().next() else {
            return Ok(());
        };
        for piece in read_content(choice.message.content) {
            match piece {
                Piece::Thinking(v) => out.thinking(&v)?,
                Piece::Text(v) => out.text(&v)?,
            }
        }
        for piece in choice.message.tool_calls {
            state.push(piece);
        }
        if is_cut(choice.finish_reason)? {
            state.is_cut = true;
            out.cut();
        }
        Ok(())
    }

    fn on_end(&self, state: &mut StreamState, out: &mut StreamWriter) -> Result<()> {
        for call in std::mem::take(&mut state.calls) {
            out.tool_call(call.finish(state.is_cut)?)?;
        }
        Ok(())
    }
}
