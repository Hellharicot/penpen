use super::super::models;
use super::request::{
    Declaration, GenerationConfig, Params, Part, Request, SystemInstruction, Tools, build_contents,
    read_reasoning,
};
use super::response::Response;
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, Model, extract_system_message,
};
use crate::infra::client::providers::helpers::reject_network_images;
use crate::infra::client::providers::provider::{ApiKeyProvider, Auth};
use crate::infra::client::providers::stream_writer::{StreamWriter, with_thinking};
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::Result;

pub const GEMINI: ApiKeyProvider = ApiKeyProvider {
    default_api_base: Some("https://generativelanguage.googleapis.com/v1beta"),
    auth: Auth::Header("x-goog-api-key"),
    chat_path: "/models/{model}:generateContent",
    stream_path: Some("/models/{model}:streamGenerateContent?alt=sse"),
    models: Some(&models::MODELS),
    ..ApiKeyProvider::new("gemini", &GeminiFormat)
};

#[derive(Clone)]
pub struct GeminiFormat;

impl WireFormat for GeminiFormat {
    type Request = Request;
    type Response = Response;
    /// Every event of the stream is a partial reply.
    type Event = Response;
    type StreamState = ();
    type Params = Params;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        mut params: Params,
        model: &Model,
    ) -> Result<Request> {
        let mut messages = data.messages;
        reject_network_images(&messages)?;
        let system = extract_system_message(&mut messages);
        let functions = data.functions.filter(|v| !v.is_empty());
        Ok(Request {
            contents: messages.into_iter().flat_map(build_contents).collect(),
            system_instruction: system.map(|text| SystemInstruction {
                parts: vec![Part::text(text)],
            }),
            // About the functions of the request.
            tool_config: params.tool_config.take().filter(|_| functions.is_some()),
            tools: functions.map(|functions| {
                vec![Tools {
                    function_declarations: functions.into_iter().map(Declaration::from).collect(),
                }]
            }),
            safety_settings: params.safety_settings.take(),
            service_tier: params.service_tier.take(),
            store: params.store.take(),
            generation_config: GenerationConfig {
                max_output_tokens: model.max_tokens_param(),
                temperature: data.temperature,
                top_p: data.top_p,
                thinking_config: read_reasoning(model)?,
                params,
            },
        })
    }

    fn read_response(&self, mut response: Response) -> Result<ChatCompletionsOutput> {
        let is_cut = response.check()?;
        let (mut thinking, mut text) = (String::new(), String::new());
        let mut tool_calls = vec![];
        for part in response.take_parts() {
            match part.text {
                Some(v) if part.thought => thinking.push_str(&v),
                Some(v) => text.push_str(&v),
                None => {}
            }
            let call = part.function_call;
            tool_calls.extend(call.map(|v| v.into_tool_call(part.thought_signature)));
        }
        let usage = response.usage_metadata;
        Ok(ChatCompletionsOutput {
            text: with_thinking(Some(thinking.trim()).filter(|v| !v.is_empty()), &text),
            tool_calls,
            input_tokens: usage.prompt_token_count,
            output_tokens: usage.output_tokens(),
            cached_tokens: usage.cached_content_token_count,
            // The API does not tell what it wrote.
            cache_write_extra: 0,
            is_cut,
        })
    }

    fn on_event(&self, _state: &mut (), mut event: Response, out: &mut StreamWriter) -> Result<()> {
        // Every event carries the totals so far.
        let usage = &event.usage_metadata;
        if let Some(input_tokens) = usage.prompt_token_count {
            out.usage(
                input_tokens,
                usage.cached_content_token_count.unwrap_or_default(),
                usage.output_tokens().unwrap_or_default(),
            );
        }
        for part in event.take_parts() {
            match part.text {
                Some(v) if part.thought => out.thinking(&v)?,
                Some(v) => out.text(&v)?,
                None => {}
            }
            if let Some(call) = part.function_call {
                out.tool_call(call.into_tool_call(part.thought_signature))?;
            }
        }
        if event.check()? {
            out.cut();
        }
        Ok(())
    }
}
