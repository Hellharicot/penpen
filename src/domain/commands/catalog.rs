//! Pure metadata catalog for REPL commands: names, shortcuts, descriptions, state flags,
//! canonical alias resolution, and concurrent-plain classification.
use super::parse::{parse_command, split_first_arg};
use crate::domain::conversation::state_flags::AssertState::{False, True, TrueFalse};
use crate::domain::conversation::state_flags::{AssertState, StateFlags as S};

use std::sync::LazyLock;

/// Pure metadata describing one REPL command (without its executable handler).
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub name: &'static str,
    /// Another way to type it. Empty when there is none.
    pub shortcut: &'static str,
    pub description: &'static str,
    pub state: AssertState,
    /// True when the command can run concurrently while an LLM turn is streaming.
    pub concurrent_plain: bool,
}

impl CommandSpec {
    fn new(
        name: &'static str,
        description: &'static str,
        state: AssertState,
        concurrent_plain: bool,
    ) -> Self {
        Self {
            name,
            shortcut: "",
            description,
            state,
            concurrent_plain,
        }
    }

    fn shortcut(self, shortcut: &'static str) -> Self {
        Self { shortcut, ..self }
    }

    pub fn is_valid(&self, flags: S) -> bool {
        self.state.assert(flags)
    }
}

pub static COMMAND_SPECS: LazyLock<Vec<CommandSpec>> = LazyLock::new(command_specs);

/// One line per command, in the order `:help` shows them.
#[rustfmt::skip]
fn command_specs() -> Vec<CommandSpec> {
    let always = AssertState::pass();
    let session = S::SESSION_EMPTY | S::SESSION;
    let c = CommandSpec::new;
    vec![
        c(":help", "Show this help", always, true).shortcut(":h"),
        c(":info", "Show the settings and where things are", always, true),
        c(":config", "Edit config.toml, or another: tui, tools, code", always, true),
        c(":clients", "Edit clients.toml: your providers and models", always, true),
        c(":set", "Show or change the settings, until you leave", always, true),
        c(":auto", "Show or switch auto-approval mode (Shift+Tab)", always, true),
        c(":model", "Choose the model, or switch to one", always, true).shortcut(":m"),
        c(":sync", "Ask the providers for their models, and update clients.toml", always, false),
        c(":stats", "Show the tokens, cache hits, cost and rounds", always, true),
        // Messages
        c(":files", "Show attached files, or attach files, dirs, URLs or `commands`", always, false).shortcut(":f"),
        c(":retry", "Ask for the last reply again", False(S::DEV), false),
        c(":copy", "Copy the last reply", always, true).shortcut(":y"),
        // Agents
        c(":agent", "Choose an agent, switch to one, or ask it once", False(S::DEV), false).shortcut(":a"),
        c(":agent show", "Show the current agent", True(S::AGENT), true),
        c(":agent edit", "Edit the current agent", TrueFalse(S::AGENT, S::SESSION | S::DEV), false),
        c(":agent save", "Save it, under another name if given", TrueFalse(S::AGENT, S::DEV), false),
        c(":agent leave", "Go on without it", TrueFalse(S::AGENT, S::SESSION | S::DEV), false),
        c(":agent delete", "Delete agents", False(S::DEV), true),
        // Sessions
        c(":session", "Choose or switch to a saved session", False(S::DEV), false).shortcut(":s"),
        c(":new", "Start a fresh unnamed session", False(S::DEV), false).shortcut(":n"),
        c(":save", "Save the current session, under another name if given", TrueFalse(session, S::DEV), false).shortcut(":w"),
        c(":clear", "Clear messages of the current session", TrueFalse(S::SESSION, S::DEV), false),
        c(":compress", "Summarize older messages of the current session", TrueFalse(S::SESSION, S::DEV), false),
        c(":session delete", "Delete saved sessions", False(S::DEV), true),
        c(":tab", "Open a new chat tab, or open a session in one", False(S::DEV), true).shortcut(":t"),
        c(":tab new", "Open a fresh unnamed chat tab", False(S::DEV), true).shortcut(":to"),
        c(":tab close", "Close the current chat tab", False(S::DEV), true).shortcut(":tc"),
        c(":tab next", "Switch to the next chat tab", False(S::DEV), true).shortcut(":tn"),
        c(":tab prev", "Switch to the previous chat tab", False(S::DEV), true).shortcut(":tp"),
        // CODE mode: the orchestration harness
        c(":code", "Go to CODE mode", False(S::DEV), false),
        c(":chat", "Go back to CHAT mode", True(S::DEV), false),
        c(":plan", "Lock specs and send them to the Plan lane", True(S::DEV), false),
        c(":plan skip-audit", "Lock specs and plan directly without auditing", True(S::DEV), false),
        c(":finish", "Finish or merge the reviewed feature", True(S::DEV), false),
        c(":open", "Open a blackboard file in $EDITOR", True(S::DEV), true).shortcut(":o"),
        c(":answer", "Answer what the plan or build lane asks", True(S::DEV), false),
        c(":stop", "Stop background lanes (plan and/or build)", True(S::DEV), true),
        c(":stop plan", "Stop the plan lane (audit/planner)", True(S::DEV), true),
        c(":stop build", "Stop the build lane", True(S::DEV), true),
        c(":resume", "Resume paused background lanes (plan and/or build)", True(S::DEV), true),
        c(":resume plan", "Resume the plan lane (audit/planner)", True(S::DEV), true),
        c(":resume build", "Resume the build lane", True(S::DEV), true),
        c(":archive delete", "Delete archived runs of this project", always, true),
        c(":exit", "Leave PenPen", always, true).shortcut(":q"),
        c(":wq", "Save the session, then leave PenPen", TrueFalse(session, S::DEV), false).shortcut(":wq"),
    ]
}

/// Resolves a command shortcut (or backward-compatible alias like `:file`) to its canonical
/// command name (e.g. `:s` -> `:session`, `:a` -> `:agent`, `:tc` -> `:tab close`).
/// Returns `cmd` unchanged if it is already canonical or unknown.
pub fn canonical_command(cmd: &str) -> &str {
    if cmd == ":file" {
        return ":files";
    }
    if let Some(command) = COMMAND_SPECS
        .iter()
        .find(|v| !v.shortcut.is_empty() && v.shortcut == cmd)
    {
        return command.name;
    }
    cmd
}

/// Finds the command spec matching `cmd` and optional `args` (resolving subcommands and aliases).
pub fn find_command_spec<'a>(
    cmd: &str,
    args: Option<&'a str>,
) -> Option<(&'static CommandSpec, Option<&'a str>)> {
    let cmd = canonical_command(cmd);
    if let Some((subcommand, rest)) = split_first_arg(args) {
        let full_name = format!("{cmd} {subcommand}");
        if let Some(command) = COMMAND_SPECS.iter().find(|v| v.name == full_name) {
            return Some((command, rest));
        }
        // Backward-compatible aliases for promoted session subcommands.
        let alias = match full_name.as_str() {
            ":session save" => Some(":save"),
            ":session clear" => Some(":clear"),
            ":session compress" => Some(":compress"),
            _ => None,
        };
        if let Some(target) = alias
            && let Some(command) = COMMAND_SPECS.iter().find(|v| v.name == target)
        {
            return Some((command, rest));
        }
    }
    let command = COMMAND_SPECS.iter().find(|v| v.name == cmd)?;
    Some((command, args))
}

/// Returns true when `line` is a `:command` that can safely run in parallel while an LLM
/// turn is streaming (UI/inspection/config/control commands, `:exit`, or unknown commands
/// which only report an error). Commands that mutate the active session or launch a new LLM
/// turn return `false`.
pub fn is_concurrent_plain_command(line: &str) -> bool {
    let Some((cmd, args)) = parse_command(line) else {
        return false;
    };
    let Some((spec, _)) = find_command_spec(cmd, args) else {
        return true;
    };
    spec.concurrent_plain
}
