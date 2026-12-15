//! Asking the model, and what to do with its last reply.
use super::{Flow, Invocation, send_message};
use crate::chat::{
    AppContext, Attachments, Conversation, Input, LastMessage, call_chat_completions,
    call_chat_completions_streaming,
};
use crate::render::render_error;
use crate::repl::parse::split_args_text;
use crate::utils::ui::show;
use crate::utils::{AbortSignal, confirm, set_text};

use anyhow::{Context, Result, bail};
use futures_util::future::LocalBoxFuture;

/// Sends the input, then the results of the tools it called until there are none.
#[async_recursion::async_recursion]
pub async fn ask(config: &AppContext, abort_signal: AbortSignal, input: Input) -> Result<()> {
    if input.is_empty() {
        return Ok(());
    }
    while config.conversation.read().is_compressing_session() {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let client = input.create_client()?;
    config.conversation.write().before_chat_completion(&input)?;
    let reply = if input.stream() {
        call_chat_completions_streaming(&input, client.as_ref(), abort_signal.clone()).await
    } else {
        call_chat_completions(&input, true, client.as_ref(), abort_signal.clone()).await
    };
    let (output, tool_results) = match reply {
        Ok(reply) => reply,
        Err(err) => {
            if let Err(error) = config.conversation.write().keep_failed_turn(&input) {
                render_error(error.context("Failed to keep what the tools did"));
            }
            return Err(err);
        }
    };
    config
        .conversation
        .write()
        .after_chat_completion(&input, &output, &tool_results)?;
    if !tool_results.is_empty() {
        ask(
            config,
            abort_signal,
            input.with_tool_round(output, tool_results),
        )
        .await
    } else {
        Conversation::maybe_compress_session(config.clone());
        Ok(())
    }
}

/// `:file <files>` goes with the next message, `:file <files> -- <text>` with this one.
/// `:file` alone shows what is attached.
pub fn file(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let config = &call.config;
        let Some(args) = call.args() else {
            return show_attachments(config);
        };
        let (files, text) = split_args_text(args, cfg!(windows));
        Attachments::attach(config, files, call.abort_signal.clone()).await?;
        match text.trim() {
            "" => show!("It goes with your next message."),
            text => send_message(config, call.abort_signal.clone(), text).await?,
        }
        Ok(Flow::Continue)
    })
}

fn show_attachments(config: &AppContext) -> Result<Flow> {
    let Some(attachments) = config.conversation.read().attachments.clone() else {
        show!(
            r#"Usage: :file <file|dir|url|`command`|loader:resource|%%>... [-- <text>...]

:file src/ Cargo.toml                            Goes with your next message
:file src/ Cargo.toml -- explain                 Sends this at once
:file https://example.com/image.png -- what is it
:file `git diff` -- write the commit message
:file %% -- translate it                         With the last reply"#
        );
        return Ok(Flow::Continue);
    };
    show!("Goes with your next message:");
    for source in attachments.sources() {
        show!("  {source}");
    }
    if confirm("Detach it?", false) == Some(true) {
        config.conversation.write().attachments = None;
    }
    Ok(Flow::Continue)
}

pub fn retry(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let Some(last) = last_message(&call.config, |v| v.continuous) else {
            bail!("No reply to try again");
        };
        ask(&call.config, call.abort_signal.clone(), last.to_retry()).await?;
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
