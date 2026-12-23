//! One exchange with the model: send the input, show the answer, record usage and
//! evaluate the tools it asks for.
use super::tools::{DelegateFn, eval_input_calls_with_delegate};
use crate::base::{AbortSignal, wait_abort_signal};
use crate::domain::client::{
    ChatCompletionsOutput, Client, SplitThinking, SseEvent, StreamCollector, StreamSink, ToolResult,
};
use crate::domain::conversation::editor::{Editor, Shown};
use crate::domain::conversation::role::RoleLike;
use crate::domain::conversation::usage::Request;
use crate::domain::ui_port::{render_error, say, show};
use crate::infra::chat::{AppContext, Input, check_invalid_streak};

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use std::time::Duration;

/// Builds a `StreamCollector` that forwards reply events over `sender`, warning on
/// a closed receiver for `SseEvent::Done` unless the turn was aborted.
pub fn sse_handler(
    sender: UnboundedSender<SseEvent>,
    abort_signal: AbortSignal,
) -> StreamCollector<impl FnMut(SseEvent) -> Result<()> + Send> {
    let signal = abort_signal.clone();
    StreamCollector::new(
        move |event| {
            let is_done = matches!(event, SseEvent::Done);
            sender
                .send(event)
                .inspect_err(|_| {
                    if is_done && !signal.aborted() {
                        log::warn!("Failed to send SseEvent:Done");
                    }
                })
                .with_context(|| "Failed to send a piece of the reply")
        },
        abort_signal,
    )
}

/// A model does not always say that it had more to tell.
pub const ANSWER_CUT: &str = "The answer is incomplete: the model reached its limit";

pub async fn chat_completions(client: &dyn Client, input: &Input) -> Result<ChatCompletionsOutput> {
    #[cfg(test)]
    if input.context().settings.run.read().echo {
        let content = serde_yaml_ng::to_string(&input.build_messages()?)?;
        return Ok(ChatCompletionsOutput::new(&content));
    }
    let data = input.prepare_completion_data(client.model(), false)?;
    client
        .chat_completions(data)
        .await
        .with_context(|| "Failed to call chat-completions api")
}

async fn chat_completions_streaming(
    client: &dyn Client,
    input: &Input,
    handler: &mut dyn StreamSink,
) -> Result<()> {
    let abort_signal = handler.abort();
    tokio::select! {
        ret = async {
            let data = input.prepare_completion_data(client.model(), true)?;
            client.chat_completions_streaming(handler, data).await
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
    client: &dyn Client,
    abort_signal: AbortSignal,
) -> Result<(String, Vec<ToolResult>)> {
    call_chat_completions_with(input, print, client, abort_signal, None).await
}

async fn call_chat_completions_with(
    input: &Input,
    print: bool,
    client: &dyn Client,
    abort_signal: AbortSignal,
    delegate_fn: Option<DelegateFn>,
) -> Result<(String, Vec<ToolResult>)> {
    let ret = input
        .context()
        .run_with_spinner(
            chat_completions(client, input),
            "Generating",
            abort_signal.clone(),
        )
        .await;

    let output = ret?;
    record_usage(input, &output);
    if print && !output.text.is_empty() {
        match &input.context().editor {
            Some(editor) => {
                let mut split = SplitThinking::default();
                for event in [SseEvent::Text(output.text.clone()), SseEvent::Done] {
                    show_split(editor.as_ref(), &mut split, event);
                }
            }
            None => input.context().print_markdown(&output.text)?,
        }
    }
    evaluate(input, output, abort_signal, delegate_fn).await
}

fn record_usage(input: &Input, output: &ChatCompletionsOutput) {
    let model = input.role().model();
    let spent = input
        .context()
        .conversation
        .write()
        .record_request(Request::Reply, model, output);
    if let Some(spent) = spent {
        let round = input.earlier_results().count();
        let cache_pct = if spent.input_tokens == 0 {
            0.0
        } else {
            spent.cached_tokens as f64 / spent.input_tokens as f64 * 100.0
        };
        let mut detail = format!("round {round}, cache {cache_pct:.0}%");
        if spent.has_unknown_cost {
            detail.push_str(crate::base::activity::WITHOUT_PRICE);
        }
        crate::infra::chat::activity_log::log_event(
            input.context(),
            "llm_round",
            "",
            &detail,
            &model.id(),
            spent.input_tokens,
            spent.cached_tokens,
            spent.output_tokens,
            spent.cost_usd,
        );
    }
}

async fn evaluate(
    input: &Input,
    output: ChatCompletionsOutput,
    abort_signal: AbortSignal,
    delegate_fn: Option<DelegateFn>,
) -> Result<(String, Vec<ToolResult>)> {
    if output.is_cut {
        match &input.context().editor {
            Some(editor) => editor.show(Shown::Cut),
            None => say!(Warning, "{ANSWER_CUT}"),
        }
    }
    let results =
        eval_input_calls_with_delegate(input, output.tool_calls, abort_signal, delegate_fn).await?;
    check_invalid_streak(input.earlier_results(), &results)?;
    Ok((output.text, results))
}

pub async fn call_chat_completions_streaming(
    input: &Input,
    client: &dyn Client,
    abort_signal: AbortSignal,
) -> Result<(String, Vec<ToolResult>)> {
    call_chat_completions_streaming_with(input, client, abort_signal, None).await
}

async fn call_chat_completions_streaming_with(
    input: &Input,
    client: &dyn Client,
    abort_signal: AbortSignal,
    delegate_fn: Option<DelegateFn>,
) -> Result<(String, Vec<ToolResult>)> {
    let (tx, rx) = unbounded_channel();
    let mut handler = sse_handler(tx, abort_signal.clone());

    let show = async {
        match &input.context().editor {
            Some(editor) => {
                show_stream(rx, editor.as_ref()).await;
                Ok(())
            }
            None => {
                input
                    .context()
                    .render_stream(rx, abort_signal.clone())
                    .await
            }
        }
    };
    let (send_ret, render_ret) = tokio::join!(
        chat_completions_streaming(client, input, &mut handler),
        show,
    );

    let is_aborted = handler.abort().aborted();
    let output = handler.into_output();
    // First, as it is paid however the request ends.
    record_usage(input, &output);
    if is_aborted {
        bail!("Aborted.");
    }

    render_ret?;

    if let Err(err) = send_ret {
        if !output.text.is_empty() {
            show!();
        }
        return Err(err);
    }
    if !output.text.is_empty() && !output.text.ends_with('\n') {
        show!();
    }
    evaluate(input, output, abort_signal, delegate_fn).await
}

async fn show_stream(mut rx: UnboundedReceiver<SseEvent>, editor: &dyn Editor) {
    let mut split = SplitThinking::default();
    while let Some(event) = rx.recv().await {
        let is_done = matches!(event, SseEvent::Done);
        show_split(editor, &mut split, event);
        if is_done {
            break;
        }
    }
}

fn show_split(editor: &dyn Editor, split: &mut SplitThinking, event: SseEvent) {
    for event in split.split(event) {
        match event {
            SseEvent::Text(text) => editor.show(Shown::Text(&text)),
            SseEvent::Thinking(text) => editor.show(Shown::Thought(&text)),
            SseEvent::Done => {}
        }
    }
}

/// Returns `true` when the turn finished normally (so the caller may start compression).
pub(super) async fn run_turn_with(
    config: &AppContext,
    abort_signal: AbortSignal,
    input: Input,
    delegate_fn: Option<DelegateFn>,
) -> Result<bool> {
    if input.is_empty() {
        return Ok(false);
    }
    while config.conversation.read().is_compressing_session() {
        if abort_signal.aborted() {
            bail!("Aborted.");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    crate::infra::chat::activity_log::log_rss_event(config, "turn_start");
    crate::infra::chat::activity_log::log_event(
        config,
        "turn_start",
        "",
        "turn started",
        "",
        0,
        0,
        0,
        0.0,
    );
    let client = match input.create_client() {
        Ok(client) => client,
        Err(err) => {
            crate::infra::chat::activity_log::log_event(
                config,
                "turn_end",
                "",
                &format!("error: {err:#}"),
                "",
                0,
                0,
                0,
                0.0,
            );
            return Err(err);
        }
    };
    let mut input = input;
    loop {
        config
            .conversation
            .write()
            .before_chat_completion(input.data())?;
        let reply = if abort_signal.aborted() {
            // Such as during its tools: nothing more is sent.
            Err(anyhow::anyhow!("Aborted."))
        } else if input.stream() {
            call_chat_completions_streaming_with(
                &input,
                client.as_ref(),
                abort_signal.clone(),
                delegate_fn,
            )
            .await
        } else {
            call_chat_completions_with(
                &input,
                true,
                client.as_ref(),
                abort_signal.clone(),
                delegate_fn,
            )
            .await
        };
        let (output, tool_results) = match reply {
            Ok(reply) => reply,
            Err(err) => {
                if let Err(error) = config.conversation.write().keep_failed_turn(input.data()) {
                    render_error(error.context("Failed to keep what the tools did"));
                }
                if abort_signal.aborted() {
                    crate::infra::chat::activity_log::log_event(
                        config,
                        "interrupted",
                        "",
                        "aborted",
                        "",
                        0,
                        0,
                        0,
                        0.0,
                    );
                } else {
                    crate::infra::chat::activity_log::log_event(
                        config,
                        "turn_end",
                        "",
                        &format!("error: {err:#}"),
                        "",
                        0,
                        0,
                        0,
                        0.0,
                    );
                }
                return Err(err);
            }
        };
        config
            .conversation
            .write()
            .after_chat_completion(input.data(), &output, &tool_results)?;
        if tool_results.is_empty() {
            crate::infra::chat::activity_log::log_rss_event(config, "turn_end");
            crate::infra::chat::activity_log::log_event(
                config, "turn_end", "", "ok", "", 0, 0, 0, 0.0,
            );
            return Ok(true);
        }
        input = input.with_tool_round(output, tool_results);
    }
}

#[cfg(test)]
mod tests {
    use super::{call_chat_completions, call_chat_completions_streaming};
    use crate::base::create_abort_signal;
    use crate::domain::client::{
        ChatCompletionsData, ChatCompletionsOutput, Client, Model, StreamSink, ToolCall,
    };
    use crate::domain::config::WorkingMode;
    use crate::domain::conversation::dev_mode::FakeDevMode;
    use crate::infra::chat::{AppContext, Input};

    use anyhow::{Result, bail};

    use serde_json::json;

    /// Replays a fixed reply; fails if a provider call is not expected.
    struct ScriptedClient {
        model: Model,
        reply: Option<ChatCompletionsOutput>,
    }

    #[async_trait::async_trait]
    impl Client for ScriptedClient {
        fn model(&self) -> &Model {
            &self.model
        }
        async fn chat_completions(
            &self,
            _data: ChatCompletionsData,
        ) -> Result<ChatCompletionsOutput> {
            match &self.reply {
                Some(reply) => Ok(reply.clone()),
                None => bail!("unexpected provider call"),
            }
        }
        async fn chat_completions_streaming(
            &self,
            handler: &mut dyn StreamSink,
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
            call_chat_completions(&input, false, &client, create_abort_signal())
                .await
                .unwrap();
        assert_eq!(text, "answer");
        assert!(tool_results.is_empty());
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
        config.conversation.write().dev = Some(Box::new(FakeDevMode::default()));
        call_chat_completions(&input, false, &client, create_abort_signal())
            .await
            .unwrap();
        let usage = config.conversation.read().dev.as_ref().unwrap().usage();
        assert_eq!((usage.input_tokens, usage.output_tokens), (10, 5));
    }

    #[tokio::test]
    #[expect(unsafe_code, reason = "clears TAVILY_API_KEY for isolated unit test")]
    async fn plain_call_evaluates_requested_tools() {
        unsafe { std::env::remove_var("TAVILY_API_KEY") };
        let reply = ChatCompletionsOutput {
            tool_calls: vec![web_search_call()],
            ..ChatCompletionsOutput::new("")
        };
        let (_config, client, input) = fixture(Some(reply));
        let (_, tool_results) =
            call_chat_completions(&input, false, &client, create_abort_signal())
                .await
                .unwrap();
        assert_eq!(tool_results.len(), 1);
        assert_eq!(tool_results[0].call.name, "web_search");
    }

    #[tokio::test]
    #[expect(unsafe_code, reason = "clears TAVILY_API_KEY for isolated unit test")]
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
        config.conversation.write().dev = Some(Box::new(FakeDevMode::default()));
        let (text, tool_results) =
            call_chat_completions_streaming(&input, &client, create_abort_signal())
                .await
                .unwrap();
        assert_eq!(text, "streamed");
        assert_eq!(tool_results.len(), 1);
        let usage = config.conversation.read().dev.as_ref().unwrap().usage();
        assert_eq!((usage.input_tokens, usage.output_tokens), (7, 3));
    }

    #[test]
    fn sse_handler_preserves_send_error_cause_until_aborted() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        let signal = create_abort_signal();
        let mut handler = super::sse_handler(tx, signal.clone());

        let err = handler.text("chunk").unwrap_err();
        assert_eq!(err.to_string(), "Failed to send a piece of the reply");
        assert!(
            err.source()
                .is_some_and(|src| src.to_string().contains("channel closed")),
            "expected SendError source, got: {err:?}"
        );

        signal.set_ctrlc();
        assert!(handler.text("after abort").is_ok());
        handler.done();
        assert_eq!(handler.into_output().text, "chunkafter abort");
    }
}
