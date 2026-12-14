//! Every REPL command, in one table: its name, its help, when it is available, and
//! the function that runs it. The functions are grouped by theme in the files of
//! this folder.
//!
//! Adding a command: add a line to `REPL_COMMANDS`, and its function to the file of
//! its theme. An action on something, such as `:role edit`, has its own line. Things have
//! names of their own after their command, `:role short`: those of the actions win.

mod agent;
mod dev;
mod general;
mod menu;
mod rag;
mod reply;
mod role;
mod session;

use super::parse::{MULTILINE_RE, parse_command, split_first_arg};
use crate::chat::{AppContext, AssertState, Input, StateFlags};
use crate::utils::AbortSignal;

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

use std::sync::LazyLock;

/// What happens to the REPL after a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Exit,
}

/// One use of a command: what it was typed with, and what it acts on.
pub struct Invocation {
    pub config: AppContext,
    pub abort_signal: AbortSignal,
    /// Such as `:phase exec`, for functions that serve several commands.
    pub name: String,
    /// What follows the command, or its subcommand.
    pub args: Option<String>,
}

impl Invocation {
    pub fn args(&self) -> Option<&str> {
        self.args.as_deref()
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Handler {
    Plain(fn(&Invocation) -> Result<Flow>),
    Async(fn(Invocation) -> LocalBoxFuture<'static, Result<Flow>>),
}

#[derive(Debug, Clone)]
pub struct ReplCommand {
    pub name: &'static str,
    /// Another way to type it. Empty when there is none.
    pub shortcut: &'static str,
    pub description: &'static str,
    pub state: AssertState,
    pub handler: Handler,
}

impl ReplCommand {
    fn new(
        name: &'static str,
        description: &'static str,
        state: AssertState,
        handler: Handler,
    ) -> Self {
        Self {
            name,
            shortcut: "",
            description,
            state,
            handler,
        }
    }

    fn shortcut(self, shortcut: &'static str) -> Self {
        Self { shortcut, ..self }
    }

    pub fn is_valid(&self, flags: StateFlags) -> bool {
        self.state.assert(flags)
    }
}

use self::Handler::{Async, Plain};
use crate::chat::AssertState::{False, True, TrueFalse};
use crate::chat::StateFlags as S;

pub static REPL_COMMANDS: LazyLock<Vec<ReplCommand>> = LazyLock::new(commands);

/// One line per command, in the order `:help` shows them.
#[rustfmt::skip]
fn commands() -> Vec<ReplCommand> {
    let always = AssertState::pass();
    let session = S::SESSION_EMPTY | S::SESSION;
    let c = ReplCommand::new;
    vec![
        c(":help", "Show this help", always, Plain(general::help)),
        c(":info", "Show the settings and where things are", always, Plain(general::info)),
        c(":config", "Edit config.yaml: how PenPen behaves", always, Plain(general::config)),
        c(":clients", "Edit clients.yaml: your providers and models", always, Plain(general::clients)),
        c(":set", "Show or change the settings, until you leave", always, Plain(general::set)),
        c(":model", "Choose the model, or switch to one", always, Plain(general::model)),
        c(":stats", "Show the tokens, cache hits, cost and rounds", always, Plain(session::stats)),
        // Messages
        c(":file", "Attach files, directories, URLs or `commands`", always, Async(reply::file)),
        c(":retry", "Ask for the last reply again", False(S::DEV), Async(reply::retry)),
        c(":copy", "Copy the last reply", always, Plain(reply::copy)),
        // Roles
        c(":role", "Choose a role, switch to one or create it", False(S::SESSION | S::AGENT | S::DEV), Async(role::role)),
        c(":role show", "Show the current role", True(S::ROLE), Plain(role::show)),
        c(":role edit", "Edit the current role", TrueFalse(S::ROLE, S::SESSION), Plain(role::edit)),
        c(":role save", "Save it, under another name if given", TrueFalse(S::ROLE, session), Plain(role::save)),
        c(":role leave", "Go on without it", TrueFalse(S::ROLE, S::SESSION), Plain(role::leave)),
        c(":role delete", "Delete roles", False(S::DEV), Plain(role::delete)),
        // Sessions
        c(":session", "Choose a session, open one or create it", False(S::DEV), Plain(session::session)),
        c(":session show", "Show the messages", True(session), Plain(session::show)),
        c(":session edit", "Edit the file of the session", True(session), Plain(session::edit)),
        c(":session save", "Save it, under another name if given", TrueFalse(session, S::DEV), Plain(session::save)).shortcut(":w"),
        c(":session clear", "Remove its messages", True(S::SESSION), Plain(session::clear)),
        c(":session compress", "Summarize its older messages", True(S::SESSION), Async(session::compress)),
        c(":session leave", "Go on without it", True(session), Plain(session::leave)),
        c(":session delete", "Delete sessions", False(S::DEV), Plain(session::delete)),
        // Agents
        c(":agent", "Choose an agent, or switch to one", False(S::DEV), Async(agent::agent)).shortcut(":@name"),
        c(":agent show", "Show the current agent", True(S::AGENT), Plain(agent::show)),
        c(":agent edit", "Edit its config", True(S::AGENT), Plain(agent::edit)),
        c(":agent leave", "Go on without it", True(S::AGENT), Plain(agent::leave)),
        c(":agent delete", "Delete agents", False(S::DEV), Plain(agent::delete)),
        // RAG
        c(":rag", "Choose a RAG, open one or create it", False(S::AGENT), Async(rag::rag)),
        c(":rag show", "Show the current RAG", True(S::RAG), Plain(rag::show)),
        c(":rag docs", "Add or remove its documents", TrueFalse(S::RAG, S::AGENT), Async(rag::docs)),
        c(":rag rebuild", "Read its documents again", True(S::RAG), Async(rag::rebuild)),
        c(":rag sources", "Show what the last answer used", True(S::RAG), Plain(rag::sources)),
        c(":rag leave", "Go on without it", TrueFalse(S::RAG, S::AGENT), Plain(rag::leave)),
        c(":rag delete", "Delete RAGs", False(S::DEV), Plain(rag::delete)),
        // CODE mode: the orchestration harness
        c(":code", "Go to CODE mode", False(S::DEV), Async(dev::dev)),
        c(":chat", "Go back to CHAT mode", True(S::DEV), Plain(dev::chat)),
        c(":next", "Go to the next phase, when this one is finished", True(S::DEV), Async(dev::next)),
        c(":phase", "Choose the phase to start or resume", True(S::DEV), Async(dev::choose_phase)),
        c(":phase specs", "1. Write the specs", True(S::DEV), Async(dev::phase)),
        c(":phase audit", "2. Lock the specs, and audit them", True(S::DEV), Async(dev::phase)),
        c(":phase plan", "3. Plan the tasks", True(S::DEV), Async(dev::phase)),
        c(":phase exec", "4. Do the tasks, or go on with them", True(S::DEV), Async(dev::phase)),
        c(":phase review", "5. Review the work", True(S::DEV), Async(dev::phase)),
        c(":reload", "Go back to an archived run", always, Async(dev::reload)),
        c(":exit", "Leave PenPen", always, Plain(general::exit)).shortcut(":q"),
        c(":wq", "Save the session, then leave PenPen", TrueFalse(session, S::DEV), Plain(session::save_and_exit)).shortcut(":wq"),
    ]
}

/// Runs one line typed in the REPL. Returns whether to exit.
pub async fn run_repl_command(
    config: &AppContext,
    abort_signal: AbortSignal,
    mut line: &str,
) -> Result<bool> {
    if let Ok(Some(captures)) = MULTILINE_RE.captures(line)
        && let Some(text_match) = captures.get(1)
    {
        line = text_match.as_str();
    }
    let flow = match parse_command(line) {
        Some((cmd, args)) => run_command(config, abort_signal, cmd, args).await?,
        None => {
            send_message(config, abort_signal, line).await?;
            Flow::Continue
        }
    };
    if flow == Flow::Exit {
        return Ok(true);
    }
    println!();
    Ok(false)
}

/// Sends what is no command, to the model or to the pilot of CODE mode.
pub async fn send_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    text: &str,
) -> Result<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    if config.conversation.read().working_mode.is_dev() {
        let attachments = config.conversation.read().attachments.clone();
        let message = match attachments {
            Some(attachments) => attachments.text_message(text)?,
            None => text.to_string(),
        };
        config.conversation.write().attachments = None;
        dev::free_message(config, abort_signal, &message).await;
        return Ok(());
    }
    let attachments = config.conversation.write().attachments.take();
    let input = match attachments {
        Some(attachments) => Input::with_attachments(config, text, attachments),
        None => Input::from_str(config, text, None),
    };
    reply::ask(config, abort_signal, input, true).await
}

async fn run_command(
    config: &AppContext,
    abort_signal: AbortSignal,
    cmd: &str,
    args: Option<&str>,
) -> Result<Flow> {
    // `:@name` uses the agent `name`: a shortcut, not a command of the table.
    if let Some(agent_name) = cmd.strip_prefix(":@") {
        agent::use_agent(config, abort_signal, agent_name, args).await?;
        return Ok(Flow::Continue);
    }
    let Some((command, args)) = find_command(cmd, args) else {
        return general::unknown_command();
    };
    let state = config.conversation.read().state();
    if !command.is_valid(state) {
        bail!("{}", why_not(command, state));
    }
    let invocation = Invocation {
        config: config.clone(),
        abort_signal,
        name: command.name.to_string(),
        args: args.map(|v| v.to_string()),
    };
    match command.handler {
        Plain(run) => run(&invocation),
        Async(run) => run(invocation).await,
    }
}

/// The command typed, with what follows it: `:save role x` is `:save role` with `x`,
/// `:save x` would be `:save` with `x`.
fn find_command<'a>(
    cmd: &str,
    args: Option<&'a str>,
) -> Option<(&'static ReplCommand, Option<&'a str>)> {
    if let Some((subcommand, rest)) = split_first_arg(args) {
        let full_name = format!("{cmd} {subcommand}");
        if let Some(command) = REPL_COMMANDS.iter().find(|v| v.name == full_name) {
            return Some((command, rest));
        }
    }
    let mut commands = REPL_COMMANDS.iter();
    let command = commands.find(|v| v.name == cmd || v.shortcut == cmd)?;
    Some((command, args))
}

/// Why a command is not possible now.
fn why_not(command: &ReplCommand, state: S) -> String {
    let name = command.name;
    let thing = name.split(' ').next().unwrap_or(name);
    let (needed, refused) = match command.state {
        True(needed) => (needed, S::empty()),
        False(refused) => (S::empty(), refused),
        TrueFalse(needed, refused) => (needed, refused),
    };
    let blocking = [
        (S::DEV, "in CODE mode"),
        (S::AGENT, "with an agent: `:agent leave` first"),
        (S::SESSION, "in a session that has messages"),
        (S::SESSION_EMPTY, "in a session: `:session leave` first"),
    ];
    let is_on = |flag: S| flag & state != S::empty();
    let blocking = blocking.iter().find(|v| is_on(v.0 & refused));
    match blocking {
        Some((_, place)) => format!("`{name}` is not possible {place}"),
        None if needed == S::DEV => format!("`{name}` is for CODE mode: `:code` first"),
        None if needed == S::SESSION && is_on(S::SESSION_EMPTY) => "The session is empty".into(),
        None if matches!(name, ":session save" | ":wq") => "There is no session to save".into(),
        None => format!("Nothing to act on: `{thing}` chooses one"),
    }
}

#[cfg(test)]
mod tests {
    use super::{REPL_COMMANDS, find_command, why_not};
    use crate::chat::StateFlags;

    use std::collections::HashSet;

    fn find(name: &str) -> &'static super::ReplCommand {
        REPL_COMMANDS.iter().find(|c| c.name == name).unwrap()
    }

    #[test]
    fn command_names_are_unique() {
        let mut names = HashSet::new();
        for command in REPL_COMMANDS.iter() {
            assert!(command.name.starts_with(':'), "{}", command.name);
            assert!(
                names.insert(command.name),
                "{} is listed twice",
                command.name
            );
        }
    }

    #[test]
    fn actions_are_found_before_names() {
        let found = |cmd: &str, args: Option<&'static str>| {
            find_command(cmd, args).map(|(command, args)| (command.name, args))
        };
        assert_eq!(
            found(":role", Some("save x")),
            Some((":role save", Some("x")))
        );
        assert_eq!(found(":role", Some("edit")), Some((":role edit", None)));
        assert_eq!(found(":role", None), Some((":role", None)));
        assert_eq!(
            found(":role", Some("coder hello")),
            Some((":role", Some("coder hello")))
        );
        for old in [
            ":edit", ":save", ":delete", ":history", ":specs", ":prompt", ":dev",
        ] {
            assert_eq!(found(old, Some("role")), None, "{old}");
        }
    }

    #[test]
    fn things_have_the_same_actions() {
        for thing in [":role", ":session", ":agent", ":rag"] {
            for action in ["show", "leave", "delete"] {
                find(&format!("{thing} {action}"));
            }
        }
        let count = REPL_COMMANDS
            .iter()
            .filter(|v| !v.name.contains(' '))
            .count();
        assert_eq!(count, 21, "few enough to know them all");
    }

    #[test]
    fn shortcuts_run_like_their_command() {
        let found = |cmd| find_command(cmd, Some("x")).map(|(command, args)| (command.name, args));
        assert_eq!(found(":w"), Some((":session save", Some("x"))));
        assert_eq!(found(":q"), Some((":exit", Some("x"))));
        assert_eq!(found(":wq"), Some((":wq", Some("x"))));
        let shortcuts = REPL_COMMANDS.iter().map(|v| v.shortcut);
        let mut shortcuts: Vec<_> = shortcuts.filter(|v| !v.is_empty()).collect();
        let count = shortcuts.len();
        shortcuts.sort_unstable();
        shortcuts.dedup();
        assert_eq!(shortcuts.len(), count);
    }

    #[test]
    fn code_mode_has_its_own_commands() {
        let is_valid = |name: &str, state| find(name).is_valid(state);
        let (code, chat) = (StateFlags::DEV, StateFlags::empty());
        for name in [
            ":role",
            ":session",
            ":agent",
            ":retry",
            ":code",
            ":session delete",
        ] {
            assert!(!is_valid(name, code) && is_valid(name, chat), "{name}");
        }
        for name in [":chat", ":next", ":phase", ":phase exec"] {
            assert!(is_valid(name, code) && !is_valid(name, chat), "{name}");
        }
        for name in [
            ":help", ":info", ":config", ":model", ":stats", ":file", ":set", ":exit",
        ] {
            assert!(is_valid(name, code) && is_valid(name, chat), "{name}");
        }
        for name in [":wq", ":session save"] {
            for session in [StateFlags::SESSION, StateFlags::SESSION_EMPTY] {
                assert!(is_valid(name, session), "{name}");
                assert!(!is_valid(name, session | code), "{name}");
            }
        }
        assert!(is_valid(":config", StateFlags::AGENT));
    }

    #[test]
    fn refusals_say_what_to_do() {
        let why = |name: &str, state| {
            let command = find(name);
            assert!(!command.is_valid(state), "{name}");
            why_not(command, state)
        };
        let none = StateFlags::empty();
        assert!(why(":role edit", none).contains("`:role` chooses one"));
        assert!(why(":phase exec", none).contains("`:code`"));
        assert!(why(":wq", none).contains("no session"));
        assert!(why(":role", StateFlags::AGENT).contains("`:agent leave`"));
        assert!(why(":role", StateFlags::SESSION).contains("has messages"));
        assert!(why(":retry", StateFlags::DEV).contains("CODE mode"));
        assert!(why(":session clear", StateFlags::SESSION_EMPTY).contains("empty"));
    }
}
