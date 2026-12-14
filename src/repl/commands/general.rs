//! Help, information, model and settings, and leaving the REPL.
use super::models::select_model;
use super::{Flow, Invocation, REPL_COMMANDS, agent, rag, role, session};
use crate::chat::Conversation;

use anyhow::{Result, bail};

pub fn unknown_command() -> Result<Flow> {
    bail!(r#"Unknown command. Type ":help" for additional help."#);
}

pub fn help(_call: &Invocation) -> Result<Flow> {
    let head = REPL_COMMANDS
        .iter()
        .map(|cmd| format!("{:<24} {}", cmd.name, cmd.description))
        .collect::<Vec<String>>()
        .join("\n");
    println!(
        r###"{head}

Type ::: to start multi-line editing, type ::: to finish it.
Press Ctrl+O to open an editor for editing the input buffer.
Press Ctrl+C to cancel the response, Ctrl+D to exit the REPL."###,
    );
    Ok(Flow::Continue)
}

/// Information on the role, session, RAG or agent has its own subcommand.
pub fn info(call: &Invocation) -> Result<Flow> {
    if call.args().is_some() {
        return unknown_command();
    }
    let output = call.config.conversation.read().sysinfo()?;
    print!("{output}");
    Ok(Flow::Continue)
}

pub fn edit_config(call: &Invocation) -> Result<Flow> {
    call.config.settings.repl.read().edit_config()?;
    Ok(Flow::Continue)
}

/// `:model <name>`, or `:model` alone to choose from the list.
pub fn model(call: &Invocation) -> Result<Flow> {
    let name = match call.args() {
        Some(name) => Some(name.to_string()),
        None => {
            let choices = call.config.conversation.read().model_choices();
            select_model(choices)?
        }
    };
    if let Some(name) = name {
        call.config.conversation.write().set_model(&name)?;
    }
    Ok(Flow::Continue)
}

pub fn prompt(call: &Invocation) -> Result<Flow> {
    match call.args() {
        Some(text) => call.config.conversation.write().use_prompt(text)?,
        None => println!("Usage: :prompt <text>..."),
    }
    Ok(Flow::Continue)
}

pub fn set(call: &Invocation) -> Result<Flow> {
    match call.args() {
        Some(args) => Conversation::update(&call.config, args)?,
        None => println!("Usage: :set <key> <value>..."),
    }
    Ok(Flow::Continue)
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    match call.args() {
        Some(args) => Conversation::delete(&call.config, args)?,
        None => println!("Usage: :delete <role|session|rag|agent>"),
    }
    Ok(Flow::Continue)
}

/// `:exit` and `:q`. `:q role` and the like work as `:exit role`.
pub fn exit(call: &Invocation) -> Result<Flow> {
    match call.args() {
        None => Ok(Flow::Exit),
        Some("role") => role::exit(call),
        Some("session") => session::exit(call),
        Some("rag") => rag::exit(call),
        Some("agent") => agent::exit(call),
        Some(_) => unknown_command(),
    }
}
