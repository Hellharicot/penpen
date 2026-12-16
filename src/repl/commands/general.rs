//! Help, information, model and settings, and leaving the TUI.
use super::menu::choose_model;
use super::{Flow, Invocation, REPL_COMMANDS};
use crate::chat::Conversation;
use crate::config::settings::AutoMode;
use crate::utils::ui::{say, show};

use anyhow::{Result, bail};

pub fn unknown_command() -> Result<Flow> {
    bail!(r#"Unknown command. Type ":help" for additional help."#);
}

pub fn help(_call: &Invocation) -> Result<Flow> {
    say!(Dim, "command         shortcut  what it does");
    for command in REPL_COMMANDS.iter() {
        let name = match command.name.split_once(' ') {
            // The actions are under their thing: `:role`, then `edit`.
            Some((_, action)) => format!("    {action}"),
            // Nothing but a shortcut.
            None if command.name == command.shortcut => String::new(),
            None => command.name.to_string(),
        };
        let shortcut = command.shortcut;
        show!("{name:<15} {shortcut:<9} {}", command.description);
    }
    show!(
        r###"
:role, :session, :agent, :model and :phase alone show a list to choose from.

In the TUI:
  Shift+Tab        cycle auto-approval mode (configured via tui.auto_modes)
  Shift+Enter      insert a newline
  Ctrl+O           open the input buffer in $EDITOR
  Alt+1 / Alt+2    switch between Design and Build circuits (Alt+S for split)
  Alt+T / Ctrl+T   toggle reasoning blocks
  Alt+Z            fold / unfold tool call details
  Alt+A            answer a pending Build prompt
  Click & drag     select text directly and auto-copy to clipboard (Alt+M toggles mouse)
  Ctrl+C / Ctrl+D  cancel current turn or clear input / exit PenPen"###,
    );
    Ok(Flow::Continue)
}

/// What is used has its own: `:role show`.
pub fn info(call: &Invocation) -> Result<Flow> {
    let output = call.config.conversation.read().sysinfo()?;
    show!("{}", output.trim_end());
    Ok(Flow::Continue)
}

pub fn config(call: &Invocation) -> Result<Flow> {
    call.config.settings.tui.read().edit_config()?;
    Ok(Flow::Continue)
}

pub fn clients(call: &Invocation) -> Result<Flow> {
    call.config.settings.tui.read().edit_clients()?;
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
        say!(Done, "Model set to {name}.");
    }
    Ok(Flow::Continue)
}

/// `:set <key> <value>`, or `:set` alone for what can be set.
pub fn set(call: &Invocation) -> Result<Flow> {
    match call.args() {
        Some(args) => {
            Conversation::update(&call.config, args)?;
            if let Some((key, value)) = args.split_once(' ') {
                let value = value.trim();
                if value == "null" {
                    say!(Done, "Unset {key}.");
                } else {
                    say!(Done, "Set {key} = {value}.");
                }
            }
        }
        None => {
            for (key, value) in call.config.conversation.read().settable() {
                show!("{key:<24}{value}");
            }
        }
    }
    Ok(Flow::Continue)
}


/// `:auto [normal|test|yes_man|yolo|next]`: inspect or change session auto-approval mode.
pub fn auto(call: &Invocation) -> Result<Flow> {
    let settings = &call.config.settings;
    match call.args().map(str::trim).filter(|v| !v.is_empty()) {
        None => {
            let current = settings.auto_mode();
            let cycle = settings.tui.read().auto_modes.clone();
            let cycle_str = cycle
                .iter()
                .map(|m| m.name())
                .collect::<Vec<_>>()
                .join(" → ");
            show!("Auto-approval mode: {} ({})", current.badge(), current.description());
            show!();
            for mode in AutoMode::ALL {
                let marker = if mode == current { "*" } else { " " };
                let in_cycle = if cycle.contains(&mode) {
                    ""
                } else {
                    " [not in Shift+Tab]"
                };
                show!(
                    "  {marker} {:<10} {}{}",
                    mode.name(),
                    mode.description(),
                    in_cycle
                );
            }
            show!();
            say!(Dim, "Shift+Tab cycle: {cycle_str} (configure via `tui.auto_modes`).");
        }
        Some(arg) => {
            let mode = if arg.eq_ignore_ascii_case("next") || arg.eq_ignore_ascii_case("cycle") {
                settings.cycle_auto_mode()
            } else {
                let parsed = AutoMode::parse(arg)?;
                settings.set_auto_mode(parsed);
                parsed
            };
            if mode == AutoMode::Yolo {
                say!(
                    Warning,
                    "Auto-mode set to YOLO — {} (session only).",
                    mode.description()
                );
            } else {
                say!(
                    Done,
                    "Auto-mode set to {} — {} (session only).",
                    mode.badge(),
                    mode.description()
                );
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
