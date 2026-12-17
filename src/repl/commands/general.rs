//! Help, information, model and settings, and leaving the TUI.
use super::menu::choose_model;
use super::{Flow, Invocation, REPL_COMMANDS, show_data_window};
use crate::chat::Conversation;
use crate::config::settings::AutoMode;
use crate::utils::ui::say;

use anyhow::{Result, bail};

pub fn unknown_command() -> Result<Flow> {
    bail!(r#"Unknown command. Type ":help" for additional help."#);
}

pub fn help(_call: &Invocation) -> Result<Flow> {
    let mut out = String::from("command         shortcut  what it does\n");
    for command in REPL_COMMANDS.iter() {
        let name = match command.name.split_once(' ') {
            // The actions are under their thing: `:session`, then `save`.
            Some((_, action)) => format!("    {action}"),
            // Nothing but a shortcut.
            None if command.name == command.shortcut => String::new(),
            None => command.name.to_string(),
        };
        let shortcut = command.shortcut;
        out.push_str(&format!("{name:<15} {shortcut:<9} {}\n", command.description));
    }
    out.push_str(
        r###"
:session, :agent, :model and :open alone show a list to choose from.

In the TUI:
  Shift+Tab        cycle auto-approval mode (configured via tui.auto_modes)
  Shift+Enter      insert a newline
  Ctrl+O           open the input buffer in $EDITOR
  Alt+1/2/3        switch between Design, Plan, and Build circuits in CODE mode (Alt+S for split)
  Alt+P            toggle synthetic Plan & Backlog sidebar (CODE mode)
  Alt+B            open full untruncated Plan & Backlog view (CODE mode, or click sidebar)
  Ctrl+←/→         move cursor by word · Ctrl+Backspace delete previous word
  Tab              complete :commands or filesystem paths
  Alt+R / Ctrl+T   toggle reasoning blocks
  Alt+T / Alt+Z    fold / unfold tool call details
  Alt+A            answer a pending Plan or Build prompt
  Click & drag     select text directly and auto-copy to clipboard (Alt+M toggles mouse)
  Ctrl+C / Ctrl+D  cancel current turn or clear input / exit PenPen"###,
    );
    Ok(show_data_window("Help", &out))
}

/// What is used has its own: `:agent show`, `:session show`.
pub fn info(call: &Invocation) -> Result<Flow> {
    let output = call.config.conversation.read().sysinfo()?;
    Ok(show_data_window("Info", &output))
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
            let mut out = String::new();
            for (key, value) in call.config.conversation.read().settable() {
                out.push_str(&format!("{key:<24}{value}\n"));
            }
            return Ok(show_data_window("Settings", &out));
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
            let mut out = format!(
                "Auto-approval mode: {} ({})\n\n",
                current.badge(),
                current.description()
            );
            for mode in AutoMode::ALL {
                let marker = if mode == current { "*" } else { " " };
                let in_cycle = if cycle.contains(&mode) {
                    ""
                } else {
                    " [not in Shift+Tab]"
                };
                out.push_str(&format!(
                    "  {marker} {:<10} {}{}\n",
                    mode.name(),
                    mode.description(),
                    in_cycle
                ));
            }
            out.push_str(&format!(
                "\nShift+Tab cycle: {cycle_str} (configure via `tui.auto_modes`)."
            ));
            return Ok(show_data_window("Auto-approval modes", &out));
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
