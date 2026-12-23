//! Asking the model, and what to do with its last reply.
use super::types::{Flow, Invocation};
use crate::base::AbortSignal;
use crate::domain::ui_port::{self as ui, Pick, say};
use crate::infra::chat::{AppContext, Input, LastMessage, attach, run_turn};
use crate::infra::sys::files::list_workspace_files;
use crate::infra::sys::set_text;

use std::path::Path;

use anyhow::{Context, Result, bail};
use futures_util::future::LocalBoxFuture;

/// Sends the input, with the tools it calls.
pub async fn ask(config: &AppContext, abort_signal: AbortSignal, input: Input) -> Result<()> {
    run_turn(config, abort_signal, input).await
}

/// Interactive fuzzy file attachment picker/manager triggered by `Alt+F`.
pub async fn manage_attachments(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    let cwd = std::env::current_dir().ok();
    let rel = |p: &str| -> String {
        if let Some(cwd) = &cwd
            && let Ok(stripped) = Path::new(p).strip_prefix(cwd)
        {
            return stripped.display().to_string();
        }
        p.to_string()
    };

    let attached: Vec<String> = config
        .conversation
        .read()
        .attachments
        .as_ref()
        .map(|a| a.sources().to_vec())
        .unwrap_or_default();

    enum Action {
        DetachAll,
        Detach(String),
        Attach(String),
    }

    let mut actions: Vec<Action> = Vec::new();
    let mut items: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();

    if !attached.is_empty() {
        actions.push(Action::DetachAll);
        items.push("[detach all attached files]".to_string());
        names.push("detach all".to_string());
        for src in &attached {
            let short = rel(src);
            actions.push(Action::Detach(src.clone()));
            items.push(format!("✕ {short}  (attached — press Enter to detach)"));
            names.push(short);
        }
    }

    let attached_rels: Vec<String> = attached.iter().map(|s| rel(s)).collect();
    for file in list_workspace_files(Path::new(".")) {
        if attached_rels.contains(&file) || attached.contains(&file) {
            continue;
        }
        actions.push(Action::Attach(file.clone()));
        items.push(file.clone());
        names.push(file);
    }

    if actions.is_empty() {
        say!(Dim, "No files found in the current directory.");
        return Ok(());
    }

    let pick = Pick {
        title: format!(
            "Files ({} attached — type to filter, Enter to attach/detach):",
            attached.len()
        ),
        items,
        names,
        header: None,
        help: "Enter: attach or detach · Esc: cancel".to_string(),
        start: 0,
    };
    let Some(idx) = ui::pick(&pick) else {
        return Ok(());
    };
    match &actions[idx] {
        Action::DetachAll => {
            config.conversation.write().attachments = None;
            say!(Done, "Detached all files.");
        }
        Action::Detach(src) => {
            let mut conv = config.conversation.write();
            if let Some(att) = conv.attachments.as_mut() {
                let target_abs = std::path::absolute(src)
                    .ok()
                    .map(|p| p.display().to_string());
                att.detach(src, target_abs.as_deref());
                if att.is_empty() {
                    conv.attachments = None;
                }
            }
            drop(conv);
            say!(Done, "Detached {}.", rel(src));
        }
        Action::Attach(path) => {
            attach(config, vec![path.clone()], abort_signal).await?;
        }
    }
    Ok(())
}

pub fn retry(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let Some(last) = last_message(&call.config, |v| v.continuous) else {
            bail!("No reply to try again");
        };
        ask(
            &call.config,
            call.abort_signal.clone(),
            Input::from_data(&call.config, last.to_retry_data(), true),
        )
        .await?;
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
