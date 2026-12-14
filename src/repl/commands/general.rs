//! Help, information, model and settings, and leaving the REPL.
use super::menu::choose_model;
use super::{Flow, Invocation, REPL_COMMANDS};
use crate::chat::Conversation;
use crate::utils::dimmed_text;

use anyhow::{Result, bail};

pub fn unknown_command() -> Result<Flow> {
    bail!(r#"Unknown command. Type ":help" for additional help."#);
}

pub fn help(_call: &Invocation) -> Result<Flow> {
    println!("{}", dimmed_text("command         shortcut  what it does"));
    for command in REPL_COMMANDS.iter() {
        let name = match command.name.split_once(' ') {
            // The actions are under their thing: `:role`, then `edit`.
            Some((_, action)) => format!("    {action}"),
            // Nothing but a shortcut.
            None if command.name == command.shortcut => String::new(),
            None => command.name.to_string(),
        };
        let shortcut = command.shortcut;
        println!("{name:<15} {shortcut:<9} {}", command.description);
    }
    println!(
        r###"
:role, :session, :agent, :rag, :model and :phase alone show a list to choose from.

Type ::: to start multi-line editing, type ::: to finish it.
Press Ctrl+O to open an editor for editing the input buffer.
Press Ctrl+C to cancel the response, Ctrl+D to exit the REPL."###,
    );
    Ok(Flow::Continue)
}

/// What is used has its own: `:role show`.
pub fn info(call: &Invocation) -> Result<Flow> {
    let output = call.config.conversation.read().sysinfo()?;
    print!("{output}");
    Ok(Flow::Continue)
}

pub fn config(call: &Invocation) -> Result<Flow> {
    call.config.settings.repl.read().edit_config()?;
    Ok(Flow::Continue)
}

pub fn clients(call: &Invocation) -> Result<Flow> {
    call.config.settings.repl.read().edit_clients()?;
    Ok(Flow::Continue)
}

/// `:model <name>`, or `:model` alone to choose from the list.
pub fn model(call: &Invocation) -> Result<Flow> {
    let name = match call.args() {
        Some(name) => Some(name.to_string()),
        None => {
            let choices = call.config.conversation.read().model_choices();
            choose_model(choices)?
        }
    };
    if let Some(name) = name {
        call.config.conversation.write().set_model(&name)?;
    }
    Ok(Flow::Continue)
}

/// `:set <key> <value>`, or `:set` alone for what can be set.
pub fn set(call: &Invocation) -> Result<Flow> {
    match call.args() {
        Some(args) => Conversation::update(&call.config, args)?,
        None => {
            for (key, value) in call.config.conversation.read().settable() {
                println!("{key:<24}{value}");
            }
        }
    }
    Ok(Flow::Continue)
}

/// `:exit` and `:q`.
pub fn exit(call: &Invocation) -> Result<Flow> {
    match call.args() {
        None => Ok(Flow::Exit),
        Some(thing) => bail!("`:exit` leaves PenPen. Did you mean `:{thing} leave`?"),
    }
}
