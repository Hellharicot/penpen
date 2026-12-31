use super::super::chat::ChatFormat;
use super::super::models;
use super::request::{Params, Request, Tool, build_items, read_reasoning};
use super::response::{Event, Response, StreamEnd, StreamState, answer, finish, texts};
use crate::domain::client::{
    ChatCompletionsData, ChatCompletionsOutput, Model, StreamInterruptedError,
};
use crate::infra::client::providers::provider::{
    API_KEY_PROMPT, ApiKeyProvider, Auth, SetupPrompt,
};
use crate::infra::client::providers::stream_writer::{StreamWriter, with_thinking};
use crate::infra::client::providers::wire_format::WireFormat;

use anyhow::Result;

pub const OPENAI: ApiKeyProvider = ApiKeyProvider {
    // Global first: the EU one only takes the keys of a project created in Europe, which OpenAI
    // grants on request.
    endpoints: &[
        ("global", "https://api.openai.com/v1"),
        ("eu", "https://eu.api.openai.com/v1"),
    ],
    models: Some(&models::MODELS),
    setting_headers: &[("OpenAI-Organization", "organization_id")],
    chat_path: "/responses",
    elsewhere: Some((&ChatFormat, "/chat/completions")),
    ..ApiKeyProvider::new("openai", &ResponsesFormat)
};

pub const AZURE_OPENAI: ApiKeyProvider = ApiKeyProvider {
    auth: Auth::Header("api-key"),
    chat_path: "/openai/v1/responses",
    setup_prompts: &[
        SetupPrompt {
            key: "api_base",
            label: "API Base",
            help: Some("e.g. https://{RESOURCE}.openai.azure.com"),
        },
        API_KEY_PROMPT,
    ],
    ..ApiKeyProvider::new("azure-openai", &ResponsesFormat)
};

#[derive(Clone)]
pub struct ResponsesFormat;

impl WireFormat for ResponsesFormat {
    type Request = Request;
    type Response = Response;
    type Event = Event;
    type StreamState = StreamState;
    type Params = Params;

    fn build_request(
        &self,
        data: ChatCompletionsData,
        mut params: Params,
        model: &Model,
    ) -> Result<Request> {
        let tools = data.functions.filter(|v| !v.is_empty());
        if tools.is_none() {
            // About the tools of the request.
            params.tool_choice = None;
            params.parallel_tool_calls = None;
        }
        let reasoning = read_reasoning(model)?;
        let effort = reasoning.as_ref().and_then(|v| v["effort"].as_str());
        let reasons = match effort {
            Some(effort) => effort != "none",
            None => reasoning.is_some() || model.data().supports_reasoning,
        };
        // Not for the models that reason.
        let sampling = |value: Option<f64>| value.filter(|_| !reasons);
        let mut generated_ids = 0;
        let messages = data.messages.into_iter();
        Ok(Request {
            model: model.real_name().to_string(),
            input: messages
                .flat_map(|v| build_items(v, &mut generated_ids))
                .collect(),
            // OpenAI keeps nothing: PenPen sends the conversation each time, with the reasoning,
            // which is then encrypted.
            store: false,
            include: ["reasoning.encrypted_content"],
            max_output_tokens: model.max_tokens_param(),
            temperature: sampling(data.temperature),
            top_p: sampling(data.top_p),
            reasoning,
            params,
            tools: tools.map(|v| v.into_iter().map(Tool::from).collect()),
            stream: data.stream.then_some(true),
        })
    }

    fn read_response(&self, response: Response) -> Result<ChatCompletionsOutput> {
        let is_cut = response.is_cut()?;
        let summaries = response.output.iter().filter(|v| v["type"] == "reasoning");
        let summaries = summaries.flat_map(|v| texts(&v["summary"]));
        let thinking = summaries.collect::<Vec<_>>().join("\n\n");
        let text = answer(&response.output);
        let usage = response.usage;
        Ok(ChatCompletionsOutput {
            text: with_thinking(Some(thinking.as_str()).filter(|v| !v.is_empty()), &text),
            tool_calls: finish(response.output, is_cut)?,
            input_tokens: Some(usage.input_tokens),
            output_tokens: Some(usage.output_tokens),
            cached_tokens: Some(usage.input_tokens_details.cached_tokens),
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
            Event::Text {
                delta,
                output_index,
            } => {
                // A reply can have several messages.
                if state
                    .message
                    .replace(output_index)
                    .is_some_and(|v| v != output_index)
                {
                    out.text("\n\n")?;
                }
                out.text(&delta)?;
            }
            Event::SummaryPart if std::mem::replace(&mut state.has_summary, true) => {
                state.needs_blank_line = true;
            }
            Event::SummaryPart | Event::Other => {}
            Event::Summary { delta } => {
                if !delta.is_empty() && std::mem::take(&mut state.needs_blank_line) {
                    out.thinking("\n\n")?;
                }
                out.thinking(&delta)?;
            }
            Event::ItemDone { item } => state.output.push(item),
            Event::End { response } => {
                let usage = &response.usage;
                out.usage(
                    usage.input_tokens,
                    usage.input_tokens_details.cached_tokens,
                    usage.output_tokens,
                );
                out.cache_write(usage.cache_write_extra());
                if response.is_cut()? {
                    state.end = StreamEnd::Cut;
                    out.cut();
                } else {
                    state.end = StreamEnd::Complete;
                }
            }
            Event::Error(error) => return Err(error.describe()),
        }
        Ok(())
    }

    fn on_end(&self, state: &mut StreamState, out: &mut StreamWriter) -> Result<()> {
        let is_cut = match state.end {
            StreamEnd::Open => {
                return Err(StreamInterruptedError(
                    "OpenAI stopped in the middle of its reply".into(),
                )
                .into());
            }
            StreamEnd::Complete => false,
            StreamEnd::Cut => true,
        };
        for call in finish(std::mem::take(&mut state.output), is_cut)? {
            out.tool_call(call)?;
        }
        Ok(())
    }
}
