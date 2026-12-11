//! Asking the model, and what to do with its last reply.
use super::{Flow, Invocation};
use crate::chat::{
    AppContext, Conversation, Input, LastMessage, call_chat_completions,
    call_chat_completions_streaming,
};
use crate::repl::parse::split_args_text;
use crate::utils::{AbortSignal, set_text};

use anyhow::{Context, Result, bail};
use futures_util::future::LocalBoxFuture;

/// Sends the input, then the results of the tools it called until there are none.
#[async_recursion::async_recursion]
pub async fn ask(
    config: &AppContext,
    abort_signal: AbortSignal,
    mut input: Input,
    with_embeddings: bool,
) -> Result<()> {
    if input.is_empty() {
        return Ok(());
    }
    if with_embeddings {
        input.use_embeddings(abort_signal.clone()).await?;
    }
    while config.conversation.read().is_compressing_session() {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let client = input.create_client()?;
    config.conversation.write().before_chat_completion(&input)?;
    let (output, tool_results) = if input.stream() {
        call_chat_completions_streaming(&input, client.as_ref(), abort_signal.clone()).await?
    } else {
        call_chat_completions(&input, true, false, client.as_ref(), abort_signal.clone()).await?
    };
    config
        .conversation
        .write()
        .after_chat_completion(&input, &output, &tool_results)?;
    if !tool_results.is_empty() {
        ask(
            config,
            abort_signal,
            input.merge_tool_results(output, tool_results),
            false,
        )
        .await
    } else {
        Conversation::maybe_autoname_session(config.clone());
        Conversation::maybe_compress_session(config.clone());
        Ok(())
    }
}

pub fn file(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        let Some(args) = call.args() else {
            println!(
                r#"Usage: :file <file|dir|url|cmd|loader:resource|%%>... [-- <text>...]

:file /tmp/file.txt
:file src/ Cargo.toml -- analyze
:file https://example.com/file.txt -- summarize
:file https://example.com/image.png -- recognize text
:file `git diff` -- Generate git commit message
:file jina:https://example.com
:file %% -- translate last reply to english"#
            );
            return Ok(Flow::Continue);
        };
        let (files, text) = split_args_text(args, cfg!(windows));
        let abort_signal = call.abort_signal.clone();
        let input =
            Input::from_files_with_spinner(config, text, files, None, abort_signal.clone()).await?;
        ask(config, abort_signal, input, true).await?;
        Ok(Flow::Continue)
    })
}

pub fn continue_response(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let last = last_message(&call.config, |v| v.continuous && !v.output.is_empty());
        let Some(LastMessage {
            mut input, output, ..
        }) = last
        else {
            bail!("Unable to continue the response");
        };
        input.set_continue_output(&output);
        ask(&call.config, call.abort_signal.clone(), input, true).await?;
        Ok(Flow::Continue)
    })
}

pub fn regenerate(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let Some(LastMessage { mut input, .. }) = last_message(&call.config, |v| v.continuous)
        else {
            bail!("Unable to regenerate the response");
        };
        input.set_regenerate();
        ask(&call.config, call.abort_signal.clone(), input, true).await?;
        Ok(Flow::Continue)
    })
}

pub fn copy(call: &Invocation) -> Result<Flow> {
    let Some(last) = last_message(&call.config, |v| !v.output.is_empty()) else {
        bail!("No chat response to copy");
    };
    set_text(&last.output).context("Failed to copy the last chat response")?;
    Ok(Flow::Continue)
}

fn last_message(config: &AppContext, keep: impl Fn(&LastMessage) -> bool) -> Option<LastMessage> {
    let conversation = config.conversation.read();
    conversation
        .last_message
        .as_ref()
        .filter(|v| keep(v))
        .cloned()
}
