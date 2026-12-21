//! Sessions: conversations kept across messages, and saved on demand.
use super::menu::{Choice, choose};
use super::{Flow, Invocation, show_data_window};
use crate::chat::session::QuitKind;
use crate::chat::{Conversation, Kind};
use crate::utils::abortable_run_with_spinner;
use crate::utils::ui::{self, say};

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

/// `:session <name>` switches to or creates it. `:session` alone lists saved sessions.
pub fn session(call: &Invocation) -> Result<Flow> {
    let name = match call.args() {
        Some(name) => Some(name.to_string()),
        None => {
            let conversation = call.config.conversation.read();
            let current = conversation
                .session
                .as_ref()
                .and_then(|v| v.name().map(str::to_string));
            let names = conversation.list_sessions();
            let choices: Vec<Choice> = names
                .iter()
                .map(|v| {
                    let desc = session_agent_hint(&conversation.session_file(v));
                    Choice::new(v, &desc, current.as_ref() == Some(v))
                })
                .collect();
            drop(conversation);
            if choices.is_empty() {
                say!(
                    Dim,
                    "No saved sessions yet. Use `:save <name>` to save this one."
                );
                return Ok(Flow::Continue);
            }
            choose("Session:", choices)?
        }
    };
    if let Some(name) = name {
        call.config.conversation.write().use_session(Some(&name))?;
        ui::clear_history();
        say!(Done, "Session: {name}.");
        let conv = call.config.conversation.read();
        if let Some(session) = &conv.session {
            session.replay_history();
        }
    }
    Ok(Flow::Continue)
}

/// `:new`: exits the current session (offering to save if it has unsaved messages)
/// and starts a fresh unnamed session.
pub fn new_session(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().use_session(None)?;
    ui::clear_history();
    say!(Done, "New session.");
    Ok(Flow::Continue)
}

/// Peeks at the `agent:` metadata line of a saved session YAML without parsing full messages.
fn session_agent_hint(path: &std::path::Path) -> String {
    let Ok(content) = std::fs::read_to_string(path) else {
        return String::new();
    };
    for line in content.lines().take(20) {
        if line.starts_with("messages:") || line.starts_with("compressed_messages:") {
            break;
        }
        if let Some(val) = line
            .strip_prefix("agent:")
            .or_else(|| line.strip_prefix("role_name:"))
        {
            let agent = val.trim().trim_matches('"').trim_matches('\'');
            if !agent.is_empty() {
                return format!("agent: {agent}");
            }
        }
    }
    String::new()
}

pub fn clear(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().empty_session()?;
    ui::clear_history();
    say!(Done, "Session cleared.");
    Ok(Flow::Continue)
}

pub fn compress(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let compress = Conversation::compress_session(&call.config);
        abortable_run_with_spinner(compress, "Compressing", call.abort_signal.clone()).await?;
        say!(Done, "Successfully compressed the session.");
        Ok(Flow::Continue)
    })
}

/// `:stats`: tokens, cache hit rate, cost, and rounds of the current session or CODE mode.
pub fn stats(call: &Invocation) -> Result<Flow> {
    let output = call.config.conversation.read().usage_stats()?;
    Ok(show_data_window("Stats", &output))
}

/// `:save [name]`, and `:w`.
pub fn save(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().save_session(call.args())?;
    Ok(Flow::Continue)
}

/// `:wq`: requests saving and quitting; the committed quit transaction does the save.
pub fn save_and_exit(_call: &Invocation) -> Result<Flow> {
    Ok(Flow::Quit(QuitKind::SaveAndQuit))
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    Conversation::delete(&call.config, Kind::Session, call.args())?;
    Ok(Flow::Continue)
}

/// `:tab [new|close|next|prev|<session>]`: handled directly by the TUI tab manager.
pub fn tab(_call: &Invocation) -> Result<Flow> {
    say!(Dim, "Chat tabs are only available in the interactive TUI.");
    Ok(Flow::Continue)
}
