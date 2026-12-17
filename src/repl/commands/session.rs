//! Sessions: conversations kept across messages, and saved on demand.
use super::menu::{Choice, choose};
use super::{Flow, Invocation, show_data_window};
use crate::chat::{Conversation, Kind, TEMP_SESSION_NAME};
use crate::utils::abortable_run_with_spinner;
use crate::utils::ui::{self, say};

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

/// `:session <name>` opens or creates it. `:session` alone shows them.
pub fn session(call: &Invocation) -> Result<Flow> {
    let name = match call.args() {
        Some(name) => Some(name.to_string()),
        None => {
            let conversation = call.config.conversation.read();
            let current = conversation.session.as_ref().map(|v| v.name().to_string());
            let names = conversation.list_sessions();
            let saved: Vec<Choice> = names
                .iter()
                .filter(|v| *v != TEMP_SESSION_NAME)
                .map(|v| {
                    let desc = session_agent_hint(&conversation.session_file(v));
                    Choice::new(v, &desc, current.as_ref() == Some(v))
                })
                .collect();
            let mut choices = vec![Choice::new(
                TEMP_SESSION_NAME,
                "a new one, to name when you save it",
                false,
            )];
            choices.extend(saved);
            drop(conversation);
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

pub fn show(call: &Invocation) -> Result<Flow> {
    let conv = call.config.conversation.read();
    let title = conv
        .session
        .as_ref()
        .map(|s| format!("Session: {}", s.name()))
        .unwrap_or_else(|| "Session".to_string());
    let info = conv.session_info()?;
    drop(conv);
    Ok(show_data_window(&title, &info))
}

/// `:stats`: tokens, cache hit rate, cost, and rounds of the current mode.
pub fn stats(call: &Invocation) -> Result<Flow> {
    let output = call.config.conversation.read().usage_stats()?;
    Ok(show_data_window("Stats", &output))
}

pub fn edit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().edit_session()?;
    Ok(Flow::Continue)
}

/// `:session save [name]`, and `:w`.
pub fn save(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().save_session(call.args())?;
    Ok(Flow::Continue)
}

/// `:wq`: saves first, so a failed save keeps the REPL open. Leaving the REPL
/// exits the session.
pub fn save_and_exit(call: &Invocation) -> Result<Flow> {
    save(call)?;
    Ok(Flow::Exit)
}

pub fn leave(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_session()?;
    say!(Done, "Left session.");
    Ok(Flow::Continue)
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    Conversation::delete(&call.config, Kind::Session, call.args())?;
    Ok(Flow::Continue)
}
