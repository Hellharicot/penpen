//! Help, information, model and settings, and leaving the TUI.
use super::menu::choose_model;
use super::{Flow, Invocation, REPL_COMMANDS, show_data_window};
use crate::chat::session::QuitKind;
use crate::chat::{AppContext, Conversation};
use crate::config::paths;
use crate::config::settings::AutoMode;
use crate::config::ui_state::UiState;
use crate::utils::ui::say;

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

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
        out.push_str(&format!(
            "{name:<15} {shortcut:<9} {}\n",
            command.description
        ));
    }
    out.push_str(
        r###"
:session, :agent, :model and :open alone show a list to choose from.

In the TUI:
  Shift+Tab        cycle auto-approval mode (configured via tui.auto_modes)
  Alt+Enter        insert a newline
  Ctrl+O           open the input buffer in $EDITOR
  Alt+N / Alt+W    open a new chat tab / close the current chat tab (CHAT mode)
  Alt+1..9         switch chat tabs (CHAT mode) or Design/Plan/Build circuits (CODE mode, Alt+S split)
  Alt+Tab / Alt+[] cycle next / previous chat tab (CHAT mode) or circuits (CODE mode)
  Alt+P            open full untruncated Plan & Backlog view (CODE mode, or click sidebar)
  Alt+B            toggle synthetic Plan & Backlog sidebar (CODE mode)
  Ctrl+←/→         move cursor by word · Ctrl+Backspace delete previous word
  Tab              complete :commands, @files or filesystem paths
  Alt+F            fuzzy-pick or manage attached files
  Alt+R            toggle reasoning blocks
  Alt+T            fold / unfold tool call details
  Alt+A            answer a pending Plan or Build prompt
  Click & drag     select text directly and auto-copy to clipboard (Alt+M toggles mouse)
  Ctrl+C / Ctrl+D  cancel current turn or clear input / exit PenPen"###,
    );
    Ok(show_data_window("Help", &out))
}

/// Shows settings and paths; `:agent show` shows the active agent.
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

/// `:sync`: like `--sync-models`, from inside PenPen — asks the providers for their models,
/// then lets you choose the active ones and writes them in `clients.yaml`.
pub fn sync(_call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        crate::model_picker::choose_models().await?;
        Ok(Flow::Continue)
    })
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

fn format_auto_overview(config: &AppContext) -> String {
    let settings = &config.settings;
    let current = settings.auto_mode();
    let (cycle, defaults) = {
        let tui = settings.tui.read();
        (tui.auto_modes.clone(), tui.default_auto_mode)
    };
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
        "\nDefaults for new sessions:\n  CHAT       {}\n  CODE       {}\n",
        defaults.chat.badge(),
        defaults.code.badge()
    ));
    out.push_str(&format!(
        "\nShift+Tab cycle: {cycle_str} (configure via `tui.auto_modes`).\n\
         Set defaults: `:auto default [chat|code|all] <mode|reset>` or `tui.default_auto_mode` in config.yaml."
    ));
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoDefaultScope {
    Chat,
    Code,
    All,
}

/// Applies `:auto default ...` arguments and persists the choice in `ui_state_path`.
/// Returns a human-readable confirmation message, or `None` if no arguments were given.
fn apply_auto_default(
    config: &AppContext,
    rest: &str,
    ui_state_path: &std::path::Path,
) -> Result<Option<(bool, String)>> {
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.is_empty() {
        return Ok(None);
    }
    let is_dev = config.conversation.read().working_mode.is_dev();
    let (scope, mode_arg) = match parts.as_slice() {
        [single] => {
            let scope = if is_dev {
                AutoDefaultScope::Code
            } else {
                AutoDefaultScope::Chat
            };
            (scope, *single)
        }
        [target, value] => {
            let scope = match target.to_ascii_lowercase().as_str() {
                "chat" => AutoDefaultScope::Chat,
                "code" | "dev" => AutoDefaultScope::Code,
                "all" | "both" => AutoDefaultScope::All,
                other => bail!(
                    "Unknown mode target `{other}`: use `chat`, `code`, or `all` (e.g. `:auto default code test`)"
                ),
            };
            (scope, *value)
        }
        _ => bail!("Usage: `:auto default [chat|code|all] <normal|test|yes_man|yolo|reset>`"),
    };

    let settings = &config.settings;
    let is_reset = matches!(
        mode_arg.to_ascii_lowercase().as_str(),
        "reset" | "default" | "null"
    );
    if is_reset {
        UiState::update_file(ui_state_path, |state| match scope {
            AutoDefaultScope::Chat => state.default_auto_mode.chat = None,
            AutoDefaultScope::Code => state.default_auto_mode.code = None,
            AutoDefaultScope::All => {
                state.default_auto_mode.chat = None;
                state.default_auto_mode.code = None;
            }
        })?;
        let restored = {
            let mut tui = settings.tui.write();
            let cfg = tui.config_default_auto_mode;
            match scope {
                AutoDefaultScope::Chat => tui.default_auto_mode.chat = cfg.chat,
                AutoDefaultScope::Code => tui.default_auto_mode.code = cfg.code,
                AutoDefaultScope::All => tui.default_auto_mode = cfg,
            }
            tui.default_auto_mode
        };
        let applies_now = match scope {
            AutoDefaultScope::Chat => !is_dev,
            AutoDefaultScope::Code => is_dev,
            AutoDefaultScope::All => true,
        };
        if applies_now {
            let active = if is_dev { restored.code } else { restored.chat };
            settings.set_auto_mode(active);
        }
        let msg = match scope {
            AutoDefaultScope::Chat => {
                format!("Default CHAT auto-mode reset to {}.", restored.chat.badge())
            }
            AutoDefaultScope::Code => {
                format!("Default CODE auto-mode reset to {}.", restored.code.badge())
            }
            AutoDefaultScope::All => format!(
                "Default auto-modes reset (CHAT: {}, CODE: {}).",
                restored.chat.badge(),
                restored.code.badge()
            ),
        };
        return Ok(Some((false, msg)));
    }

    let parsed = AutoMode::parse(mode_arg)?;
    UiState::update_file(ui_state_path, |state| match scope {
        AutoDefaultScope::Chat => state.default_auto_mode.chat = Some(parsed),
        AutoDefaultScope::Code => state.default_auto_mode.code = Some(parsed),
        AutoDefaultScope::All => {
            state.default_auto_mode.chat = Some(parsed);
            state.default_auto_mode.code = Some(parsed);
        }
    })?;
    {
        let mut tui = settings.tui.write();
        match scope {
            AutoDefaultScope::Chat => tui.default_auto_mode.chat = parsed,
            AutoDefaultScope::Code => tui.default_auto_mode.code = parsed,
            AutoDefaultScope::All => {
                tui.default_auto_mode.chat = parsed;
                tui.default_auto_mode.code = parsed;
            }
        }
    }
    let applies_now = match scope {
        AutoDefaultScope::Chat => !is_dev,
        AutoDefaultScope::Code => is_dev,
        AutoDefaultScope::All => true,
    };
    if applies_now {
        settings.set_auto_mode(parsed);
    }
    let scope_label = match scope {
        AutoDefaultScope::Chat => "CHAT",
        AutoDefaultScope::Code => "CODE",
        AutoDefaultScope::All => "CHAT & CODE",
    };
    let active_note = if applies_now { " (active now)" } else { "" };
    let msg = format!(
        "Default {scope_label} auto-mode set to {} — {}{active_note}.",
        parsed.badge(),
        parsed.description()
    );
    Ok(Some((parsed == AutoMode::Yolo, msg)))
}

/// `:auto [normal|test|yes_man|yolo|next|default ...]`: inspect or change auto-approval mode.
pub fn auto(call: &Invocation) -> Result<Flow> {
    let settings = &call.config.settings;
    match call.args().map(str::trim).filter(|v| !v.is_empty()) {
        None => {
            let out = format_auto_overview(&call.config);
            return Ok(show_data_window("Auto-approval modes", &out));
        }
        Some(arg) => {
            if let Some(rest) = arg
                .strip_prefix("default")
                .filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))
            {
                match apply_auto_default(&call.config, rest.trim(), &paths::ui_state_file())? {
                    None => {
                        let out = format_auto_overview(&call.config);
                        return Ok(show_data_window("Auto-approval modes", &out));
                    }
                    Some((warn, msg)) => {
                        if warn {
                            say!(Warning, "{msg}");
                        } else {
                            say!(Done, "{msg}");
                        }
                        return Ok(Flow::Continue);
                    }
                }
            }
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
        None => Ok(Flow::Quit(QuitKind::Ask)),
        Some(thing) => bail!("`:exit` leaves PenPen. Did you mean `:{thing} leave`?"),
    }
}

#[cfg(test)]
mod tests {
    use super::apply_auto_default;
    use crate::chat::AppContext;
    use crate::config::WorkingMode;
    use crate::config::settings::{AutoMode, DefaultAutoMode};
    use crate::config::ui_state::UiState;

    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_state_path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "penpen-auto-default-test-{}-{}.yaml",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn auto_default_sets_persists_and_resets_chat_and_code_independently() {
        let path = temp_state_path();
        let ctx = AppContext::default();
        assert_eq!(ctx.settings.auto_mode(), AutoMode::Normal);

        // From CHAT mode, set CODE default to YES TEST without changing active CHAT auto-mode.
        let (warn, msg) = apply_auto_default(&ctx, "code test", &path)
            .unwrap()
            .unwrap();
        assert!(!warn);
        assert!(msg.contains("CODE") && msg.contains("YES TEST"), "{msg}");
        assert_eq!(ctx.settings.auto_mode(), AutoMode::Normal);
        assert_eq!(
            ctx.settings.tui.read().default_auto_mode,
            DefaultAutoMode {
                chat: AutoMode::Normal,
                code: AutoMode::Test,
            }
        );
        let saved = UiState::load(&path);
        assert_eq!(saved.default_auto_mode.chat, None);
        assert_eq!(saved.default_auto_mode.code, Some(AutoMode::Test));

        // Switching to CODE mode picks up YES TEST automatically.
        ctx.conversation
            .write()
            .set_working_mode(WorkingMode::Dev)
            .unwrap();
        assert_eq!(ctx.settings.auto_mode(), AutoMode::Test);

        // Returning to CHAT mode picks up NORMAL automatically.
        ctx.conversation
            .write()
            .set_working_mode(WorkingMode::Repl)
            .unwrap();
        assert_eq!(ctx.settings.auto_mode(), AutoMode::Normal);

        // Setting default without target applies to the current mode (CHAT) and activates immediately.
        let (_, msg) = apply_auto_default(&ctx, "yes_man", &path).unwrap().unwrap();
        assert!(msg.contains("CHAT") && msg.contains("active now"), "{msg}");
        assert_eq!(ctx.settings.auto_mode(), AutoMode::YesMan);
        assert_eq!(
            ctx.settings.default_auto_mode(WorkingMode::Repl),
            AutoMode::YesMan
        );

        // Resetting restores config.yaml defaults (Normal).
        apply_auto_default(&ctx, "all reset", &path).unwrap();
        assert_eq!(
            ctx.settings.default_auto_mode(WorkingMode::Repl),
            AutoMode::Normal
        );
        assert_eq!(
            ctx.settings.default_auto_mode(WorkingMode::Dev),
            AutoMode::Normal
        );
        assert_eq!(ctx.settings.auto_mode(), AutoMode::Normal);
        assert!(UiState::load(&path).default_auto_mode.is_empty());

        let _ = std::fs::remove_file(&path);
    }
}
