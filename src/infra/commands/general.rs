//! Help, information, model and settings, and leaving the TUI.
use super::types::{Flow, Invocation, show_data_window};
use crate::domain::commands::menu::choose_model;
use crate::domain::config::settings::AutoMode;
use crate::domain::config::store::{AutoDefaultScope, ConfigPart};
use crate::domain::session::state::QuitKind;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;

use anyhow::{Result, anyhow, bail};
use futures_util::future::LocalBoxFuture;

pub fn unknown_command() -> Result<Flow> {
    bail!(r#"Unknown command. Type ":help" for additional help."#);
}

/// Shows settings and paths; `:agent show` shows the active agent.
pub fn info(call: &Invocation) -> Result<Flow> {
    let output = call.config.conversation.read().sysinfo()?;
    Ok(show_data_window("Info", &output))
}

/// `:config <file>`, or `:config` alone for `config.toml`.
pub fn config(call: &Invocation) -> Result<Flow> {
    let part = match call.args().map(str::trim).filter(|v| !v.is_empty()) {
        None => ConfigPart::Config,
        Some(name) => ConfigPart::parse(name).ok_or_else(|| {
            let names = ConfigPart::ALL.map(|v| v.name()).join(", ");
            anyhow!("Unknown file `{name}`: expected one of {names}")
        })?,
    };
    edit_config(call, part)
}

pub fn clients(call: &Invocation) -> Result<Flow> {
    edit_config(call, ConfigPart::Clients)
}

fn edit_config(call: &Invocation, part: ConfigPart) -> Result<Flow> {
    crate::infra::sys::editor::edit_config(&call.config.settings.tui.read(), part)?;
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
        call.config.set_model(&name)?;
        say!(Done, "Model set to {name}.");
    }
    Ok(Flow::Continue)
}

/// `:sync`: like `--sync-models`, from inside PenPen — asks the providers for their models,
/// then lets you choose the active ones and writes them in `clients.toml`.
pub fn sync(_call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        crate::infra::sys::model_picker::choose_models().await?;
        Ok(Flow::Continue)
    })
}

/// `:set <key> <value>`, or `:set` alone for what can be set.
pub fn set(call: &Invocation) -> Result<Flow> {
    match call.args() {
        Some(args) => {
            crate::infra::chat::update_setting(&call.config, args)?;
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
         Set defaults: `:auto default [chat|code|all] <mode|reset>` or `default_auto_mode` in tui.toml."
    ));
    out
}

/// Applies `:auto default ...` arguments and persists the choice via the injected `ConfigStore`.
/// Returns a human-readable confirmation message, or `None` if no arguments were given.
fn apply_auto_default(config: &AppContext, rest: &str) -> Result<Option<(bool, String)>> {
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.is_empty() {
        return Ok(None);
    }
    let (is_dev, config_store) = {
        let conv = config.conversation.read();
        (conv.working_mode.is_dev(), conv.config_store.clone())
    };
    let (scope, mode_arg) = parse_auto_default_args(&parts, is_dev)?;
    let is_reset = matches!(
        mode_arg.to_ascii_lowercase().as_str(),
        "reset" | "default" | "null"
    );
    if is_reset {
        let msg = reset_auto_default(config, config_store.as_ref(), scope, is_dev)?;
        return Ok(Some((false, msg)));
    }
    let parsed = AutoMode::parse(mode_arg)?;
    let msg = set_auto_default(config, config_store.as_ref(), scope, is_dev, parsed)?;
    Ok(Some((parsed == AutoMode::Yolo, msg)))
}

fn parse_auto_default_args<'a>(
    parts: &[&'a str],
    is_dev: bool,
) -> Result<(AutoDefaultScope, &'a str)> {
    match parts {
        [single] => {
            let scope = if is_dev {
                AutoDefaultScope::Code
            } else {
                AutoDefaultScope::Chat
            };
            Ok((scope, *single))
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
            Ok((scope, *value))
        }
        _ => bail!("Usage: `:auto default [chat|code|all] <normal|test|yes_man|yolo|reset>`"),
    }
}

fn auto_default_applies_now(scope: AutoDefaultScope, is_dev: bool) -> bool {
    match scope {
        AutoDefaultScope::Chat => !is_dev,
        AutoDefaultScope::Code => is_dev,
        AutoDefaultScope::All => true,
    }
}

fn reset_auto_default(
    config: &AppContext,
    config_store: &dyn crate::domain::config::store::ConfigStore,
    scope: AutoDefaultScope,
    is_dev: bool,
) -> Result<String> {
    let settings = &config.settings;
    config_store.set_default_auto_mode(scope, None)?;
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
    if auto_default_applies_now(scope, is_dev) {
        let active = if is_dev { restored.code } else { restored.chat };
        settings.set_auto_mode(active);
    }
    Ok(match scope {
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
    })
}

fn set_auto_default(
    config: &AppContext,
    config_store: &dyn crate::domain::config::store::ConfigStore,
    scope: AutoDefaultScope,
    is_dev: bool,
    parsed: AutoMode,
) -> Result<String> {
    let settings = &config.settings;
    config_store.set_default_auto_mode(scope, Some(parsed))?;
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
    let applies_now = auto_default_applies_now(scope, is_dev);
    if applies_now {
        settings.set_auto_mode(parsed);
    }
    let scope_label = match scope {
        AutoDefaultScope::Chat => "CHAT",
        AutoDefaultScope::Code => "CODE",
        AutoDefaultScope::All => "CHAT & CODE",
    };
    let active_note = if applies_now { " (active now)" } else { "" };
    Ok(format!(
        "Default {scope_label} auto-mode set to {} — {}{active_note}.",
        parsed.badge(),
        parsed.description()
    ))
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
                match apply_auto_default(&call.config, rest.trim())? {
                    None => {
                        let out = format_auto_overview(&call.config);
                        return Ok(show_data_window("Auto-approval modes", &out));
                    }
                    Some((warn, msg)) if warn => {
                        say!(Warning, "{msg}");
                        return Ok(Flow::Continue);
                    }
                    Some((_, msg)) => {
                        say!(Done, "{msg}");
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
    use crate::domain::config::WorkingMode;
    use crate::domain::config::settings::{AutoMode, DefaultAutoMode, ModelDefaults, Settings};
    use crate::domain::config::store::{AutoDefaultScope, ConfigStore, StoragePaths};
    use crate::infra::chat::AppContext;

    use anyhow::Result;

    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct RecordingConfigStore {
        saved: Mutex<(Option<AutoMode>, Option<AutoMode>)>,
    }

    impl RecordingConfigStore {
        fn snapshot(&self) -> (Option<AutoMode>, Option<AutoMode>) {
            *self.saved.lock().unwrap()
        }
    }

    impl ConfigStore for RecordingConfigStore {
        fn load_settings(&self) -> Result<(Settings, ModelDefaults)> {
            Ok((Settings::default(), ModelDefaults::default()))
        }

        fn apply_ui_state(&self, _settings: &Settings) {}

        fn set_default_auto_mode(
            &self,
            scope: AutoDefaultScope,
            mode: Option<AutoMode>,
        ) -> Result<()> {
            let mut guard = self.saved.lock().unwrap();
            match scope {
                AutoDefaultScope::Chat => guard.0 = mode,
                AutoDefaultScope::Code => guard.1 = mode,
                AutoDefaultScope::All => *guard = (mode, mode),
            }
            Ok(())
        }

        fn paths(&self) -> StoragePaths {
            StoragePaths::default()
        }
    }

    #[test]
    fn auto_default_sets_persists_and_resets_chat_and_code_independently() {
        let store = Arc::new(RecordingConfigStore::default());
        let ctx = AppContext::default();
        ctx.conversation.write().config_store = store.clone();
        assert_eq!(ctx.settings.auto_mode(), AutoMode::Normal);

        // From CHAT mode, set CODE default to YES TEST without changing active CHAT auto-mode.
        let (warn, msg) = apply_auto_default(&ctx, "code test").unwrap().unwrap();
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
        assert_eq!(store.snapshot(), (None, Some(AutoMode::Test)));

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
        let (_, msg) = apply_auto_default(&ctx, "yes_man").unwrap().unwrap();
        assert!(msg.contains("CHAT") && msg.contains("active now"), "{msg}");
        assert_eq!(ctx.settings.auto_mode(), AutoMode::YesMan);
        assert_eq!(
            ctx.settings.default_auto_mode(WorkingMode::Repl),
            AutoMode::YesMan
        );

        // Resetting restores tui.toml defaults (Normal).
        apply_auto_default(&ctx, "all reset").unwrap();
        assert_eq!(
            ctx.settings.default_auto_mode(WorkingMode::Repl),
            AutoMode::Normal
        );
        assert_eq!(
            ctx.settings.default_auto_mode(WorkingMode::Dev),
            AutoMode::Normal
        );
        assert_eq!(ctx.settings.auto_mode(), AutoMode::Normal);
        assert_eq!(store.snapshot(), (None, None));
    }
}
