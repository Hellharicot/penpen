//! One exchange with the model: send the input, show the answer, record usage and
//! evaluate the tools it asks for.
use crate::chat::{Input, RoleLike, eval_tool_calls};
use crate::client::{ChatCompletionsOutput, Client, SseHandler, ToolResult};
use crate::render::{print_markdown, render_stream};
use crate::utils::{
    AbortSignal, abortable_run_with_spinner, extract_code_block, strip_think_tag, wait_abort_signal,
};

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc::unbounded_channel;

pub async fn chat_completions(client: &dyn Client, input: &Input) -> Result<ChatCompletionsOutput> {
    if client.context().dry_run() {
        let content = input.echo_messages();
        return Ok(ChatCompletionsOutput::new(&content));
    }
    let http = client.build_client()?;
    let data = input.prepare_completion_data(client.model(), false)?;
    client
        .chat_completions_inner(&http, data)
        .await
        .with_context(|| "Failed to call chat-completions api")
}

async fn chat_completions_streaming(
    client: &dyn Client,
    input: &Input,
    handler: &mut SseHandler,
) -> Result<()> {
    let abort_signal = handler.abort();
    tokio::select! {
        ret = async {
            if client.context().dry_run() {
                let content = input.echo_messages();
                handler.text(&content)?;
                return Ok(());
            }
            let http = client.build_client()?;
            let data = input.prepare_completion_data(client.model(), true)?;
            client.chat_completions_streaming_inner(&http, handler, data).await
        } => {
            handler.done();
            ret.with_context(|| "Failed to call chat-completions api")
        }
        _ = wait_abort_signal(&abort_signal) => {
            handler.done();
            Ok(())
        },
    }
}

pub async fn call_chat_completions(
    input: &Input,
    print: bool,
    extract_code: bool,
    client: &dyn Client,
    abort_signal: AbortSignal,
) -> Result<(String, Vec<ToolResult>)> {
    let ret = abortable_run_with_spinner(
        chat_completions(client, input),
        "Generating",
        abort_signal.clone(),
    )
    .await;

    match ret {
        Ok(ret) => {
            let ChatCompletionsOutput {
                mut text,
                tool_calls,
                input_tokens,
                output_tokens,
                cached_tokens,
                ..
            } = ret;
            if let (Some(in_tok), Some(out_tok)) = (input_tokens, output_tokens) {
                input.context().conversation.write().record_token_usage(
                    input.role().model(),
                    in_tok,
                    cached_tokens.unwrap_or(0),
                    out_tok,
                );
            }
            if !text.is_empty() {
                if extract_code {
                    text = extract_code_block(&strip_think_tag(&text)).to_string();
                }
                if print {
                    print_markdown(&input.context().settings.display.read(), &text)?;
                }
            }
            Ok((
                text,
                eval_tool_calls(input.context(), tool_calls, Some(abort_signal.clone())).await?,
            ))
        }
        Err(err) => Err(err),
    }
}

pub async fn call_chat_completions_streaming(
    input: &Input,
    client: &dyn Client,
    abort_signal: AbortSignal,
) -> Result<(String, Vec<ToolResult>)> {
    let (tx, rx) = unbounded_channel();
    let mut handler = SseHandler::new(tx, abort_signal.clone());

    let (send_ret, render_ret) = tokio::join!(
        chat_completions_streaming(client, input, &mut handler),
        render_stream(rx, &input.context().settings.display, abort_signal.clone()),
    );

    if handler.abort().aborted() {
        bail!("Aborted.");
    }

    render_ret?;

    let (text, tool_calls, usage) = handler.take_with_usage();
    match send_ret {
        Ok(_) => {
            if let Some((in_tok, cached_tok, out_tok)) = usage {
                input.context().conversation.write().record_token_usage(
                    input.role().model(),
                    in_tok,
                    cached_tok,
                    out_tok,
                );
            }
            if !text.is_empty() && !text.ends_with('\n') {
                println!();
            }
            Ok((
                text,
                eval_tool_calls(input.context(), tool_calls, Some(abort_signal.clone())).await?,
            ))
        }
        Err(err) => {
            if !text.is_empty() {
                println!();
            }
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{call_chat_completions, call_chat_completions_streaming};
    use crate::chat::AppContext;
    use crate::chat::Input;
    use crate::client::{
        ChatCompletionsData, ChatCompletionsOutput, Client, ExtraConfig, Model, RequestPatch,
        SseHandler, ToolCall,
    };
    use crate::config::ClientContext;
    use crate::config::WorkingMode;
    use crate::utils::create_abort_signal;

    use anyhow::{Result, bail};

    use reqwest::Client as ReqwestClient;
    use serde_json::json;

    /// Replays a fixed reply; fails if a provider call is not expected.
    struct ScriptedClient {
        context: ClientContext,
        model: Model,
        reply: Option<ChatCompletionsOutput>,
    }

    #[async_trait::async_trait]
    impl Client for ScriptedClient {
        fn context(&self) -> &ClientContext {
            &self.context
        }
        fn extra_config(&self) -> Option<&ExtraConfig> {
            None
        }
        fn patch_config(&self) -> Option<&RequestPatch> {
            None
        }
        fn name(&self) -> &str {
            "scripted"
        }
        fn model(&self) -> &Model {
            &self.model
        }
        fn model_mut(&mut self) -> &mut Model {
            &mut self.model
        }
        async fn chat_completions_inner(
            &self,
            _client: &ReqwestClient,
            _data: ChatCompletionsData,
        ) -> Result<ChatCompletionsOutput> {
            match &self.reply {
                Some(reply) => Ok(reply.clone()),
                None => bail!("unexpected provider call"),
            }
        }
        async fn chat_completions_streaming_inner(
            &self,
            _client: &ReqwestClient,
            handler: &mut SseHandler,
            _data: ChatCompletionsData,
        ) -> Result<()> {
            let Some(reply) = &self.reply else {
                bail!("unexpected provider call");
            };
            handler.text(&reply.text)?;
            for call in &reply.tool_calls {
                handler.tool_call(call.clone())?;
            }
            if let (Some(input), Some(output)) = (reply.input_tokens, reply.output_tokens) {
                handler.usage(input, reply.cached_tokens.unwrap_or(0), output);
            }
            Ok(())
        }
    }

    fn fixture(reply: Option<ChatCompletionsOutput>) -> (AppContext, ScriptedClient, Input) {
        let config = AppContext::default();
        config.settings.run.write().stream = false;
        let client = ScriptedClient {
            context: config.settings.client_context(),
            model: Model::new("scripted", "scripted-model"),
            reply,
        };
        let input = Input::from_str(&config, "hello", None);
        (config, client, input)
    }

    fn web_search_call() -> ToolCall {
        ToolCall::new("web_search".to_string(), json!({"query": "rust"}), None)
    }

    #[tokio::test]
    async fn plain_call_returns_text_without_tool_results() {
        let (_config, client, input) = fixture(Some(ChatCompletionsOutput::new("answer")));
        let (text, tool_results) =
            call_chat_completions(&input, false, false, &client, create_abort_signal())
                .await
                .unwrap();
        assert_eq!(text, "answer");
        assert!(tool_results.is_empty());
    }

    #[tokio::test]
    async fn plain_call_extracts_the_code_block_on_request() {
        let reply = ChatCompletionsOutput::new("Here:\n```sh\nls -la\n```\n");
        let (_config, client, input) = fixture(Some(reply));
        let (text, _) = call_chat_completions(&input, false, true, &client, create_abort_signal())
            .await
            .unwrap();
        assert_eq!(text, "ls -la");
    }

    #[tokio::test]
    async fn plain_call_records_token_usage() {
        let reply = ChatCompletionsOutput {
            input_tokens: Some(10),
            cached_tokens: Some(2),
            output_tokens: Some(5),
            ..ChatCompletionsOutput::new("answer")
        };
        let (config, client, input) = fixture(Some(reply));
        config.conversation.write().working_mode = WorkingMode::Dev;
        call_chat_completions(&input, false, false, &client, create_abort_signal())
            .await
            .unwrap();
        let usage = config.conversation.read().dev.usage.clone();
        assert_eq!((usage.input_tokens, usage.output_tokens), (10, 5));
    }

    #[tokio::test]
    async fn plain_call_evaluates_requested_tools() {
        unsafe { std::env::remove_var("TAVILY_API_KEY") };
        let reply = ChatCompletionsOutput {
            tool_calls: vec![web_search_call()],
            ..ChatCompletionsOutput::new("")
        };
        let (_config, client, input) = fixture(Some(reply));
        let (_, tool_results) =
            call_chat_completions(&input, false, false, &client, create_abort_signal())
                .await
                .unwrap();
        assert_eq!(tool_results.len(), 1);
        assert_eq!(tool_results[0].call.name, "web_search");
    }

    #[tokio::test]
    async fn streaming_call_returns_text_records_usage_and_evaluates_tools() {
        unsafe { std::env::remove_var("TAVILY_API_KEY") };
        let reply = ChatCompletionsOutput {
            tool_calls: vec![web_search_call()],
            input_tokens: Some(7),
            output_tokens: Some(3),
            ..ChatCompletionsOutput::new("streamed")
        };
        let (config, client, input) = fixture(Some(reply));
        config.conversation.write().working_mode = WorkingMode::Dev;
        let (text, tool_results) =
            call_chat_completions_streaming(&input, &client, create_abort_signal())
                .await
                .unwrap();
        assert_eq!(text, "streamed");
        assert_eq!(tool_results.len(), 1);
        let usage = config.conversation.read().dev.usage.clone();
        assert_eq!((usage.input_tokens, usage.output_tokens), (7, 3));
    }

    #[tokio::test]
    async fn dry_run_never_reaches_the_provider() {
        let (config, client, input) = fixture(None);
        config.settings.run.write().dry_run = true;
        let (text, _) = call_chat_completions(&input, false, false, &client, create_abort_signal())
            .await
            .unwrap();
        assert!(text.contains("hello"), "text: {text}");
        let (text, _) = call_chat_completions_streaming(&input, &client, create_abort_signal())
            .await
            .unwrap();
        assert!(text.contains("hello"), "text: {text}");
    }
}
