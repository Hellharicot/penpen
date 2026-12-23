//! Sending messages (with inline `@path` attachments) and the `:files` command.
use super::harness_port::CommandHarness;
use super::types::{Flow, Invocation};
use super::{dev, reply};
use crate::base::AbortSignal;
use crate::domain::commands::parse::split_args_text;
use crate::domain::conversation::attachments::Attachments;
use crate::domain::ui_port::{confirm, show};
use crate::infra::chat::{AppContext, Input, attach, load_attachments};
use crate::infra::sys::files::extract_at_mention_paths;

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

/// Sends what is no command, to the model or to the pilot of CODE mode.
/// Inline `@path` mentions pointing to existing files are automatically attached.
pub async fn send_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    harness: &dyn CommandHarness,
    text: &str,
) -> Result<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    config.conversation.write().end_turn();
    let inline_paths = extract_at_mention_paths(text);
    let inline_attachments = if !inline_paths.is_empty() {
        Some(load_attachments(config, inline_paths).await?)
    } else {
        None
    };
    let merged = |existing: Option<Attachments>| match (existing, inline_attachments) {
        (Some(mut a), Some(b)) => {
            a.extend(b);
            Some(a)
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if config.conversation.read().working_mode.is_dev() {
        let existing = config.conversation.read().attachments.clone();
        let message = match merged(existing) {
            Some(attachments) => attachments.text_message(text)?,
            None => text.to_string(),
        };
        config.conversation.write().attachments = None;
        dev::free_message(config, abort_signal, harness, &message).await;
        return Ok(());
    }
    let existing = config.conversation.write().attachments.take();
    let input = match merged(existing) {
        Some(attachments) => Input::with_attachments(config, text, attachments),
        None => Input::from_str(config, text, None),
    };
    reply::ask(config, abort_signal, input).await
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
        attach(config, files, call.abort_signal.clone()).await?;
        match text.trim() {
            "" => show!("It goes with your next message."),
            text => {
                send_message(
                    config,
                    call.abort_signal.clone(),
                    call.harness.as_ref(),
                    text,
                )
                .await?
            }
        }
        Ok(Flow::Continue)
    })
}

fn show_attachments(config: &AppContext) -> Result<Flow> {
    let Some(attachments) = config.conversation.read().attachments.clone() else {
        show!(
            r#"No files attached. Tip: type `@` inline to fuzzy-pick files, or press Alt+F.

Usage: :files <file|dir|url|`command`|loader:resource|%%>... [-- <text>...]  (alias :f)

:files src/ Cargo.toml                            Goes with your next message
:files src/ Cargo.toml -- explain                 Sends this at once
:files https://example.com/image.png -- what is it
:files `git diff` -- write the commit message
:files %% -- translate it                         With the last reply"#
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
