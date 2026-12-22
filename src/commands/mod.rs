//! Every REPL command, in one table: its name, its help, when it is available, and
//! the function that runs it. The functions are grouped by theme in the files of
//! this folder.
//!
//! Adding a command: add a line to `REPL_COMMANDS`, and its function to the file of
//! its theme. An action on something, such as `:role edit`, has its own line. Things have
//! names of their own after their command, `:role short`: those of the actions win.

mod agent;
mod completer;
pub(crate) mod dev;
mod general;
mod menu;
mod parse;
mod reply;
mod session;

pub use self::completer::{
    CompletionCandidate, active_at_token, complete_at_mention, complete_inline_path, complete_line,
    extract_at_mention_paths,
};
pub use self::parse::parse_command;
pub use self::reply::manage_attachments;
pub(crate) use crate::chat::session::QuitKind;

use self::parse::{MULTILINE_RE, split_first_arg};
use crate::chat::Attachments;
use crate::chat::{AppContext, AssertState, Input, StateFlags};
use crate::utils::AbortSignal;
use crate::utils::ui::show;

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

use std::sync::LazyLock;

/// What happens to the REPL after a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    /// Displayed in a floating viewer window or external editor: omit trailing blank line in chat.
    Silent,
    Quit(QuitKind),
}

/// Displays read-only command output in a floating scrollable window in TUI mode (returning
/// `Flow::Silent` so the conversation stays clean), or prints inline in plain mode.
pub(super) fn show_data_window(title: &str, text: &str) -> Flow {
    let trimmed = text.trim_end_matches('\n');
    let lines: Vec<String> = trimmed.lines().map(ToString::to_string).collect();
    if crate::utils::ui::show_window(title, &lines) {
        Flow::Silent
    } else {
        show!("{trimmed}");
        Flow::Continue
    }
}

/// One use of a command: what it was typed with, and what it acts on.
pub struct Invocation {
    pub config: AppContext,
    pub abort_signal: AbortSignal,
    /// Such as `:plan skip-audit`, for functions that serve several commands.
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
        c(":help", "Show this help", always, Plain(general::help)).shortcut(":h"),
        c(":info", "Show the settings and where things are", always, Plain(general::info)),
        c(":config", "Edit config.yaml: how PenPen behaves", always, Plain(general::config)),
        c(":clients", "Edit clients.yaml: your providers and models", always, Plain(general::clients)),
        c(":set", "Show or change the settings, until you leave", always, Plain(general::set)),
        c(":auto", "Show or switch auto-approval mode (Shift+Tab)", always, Plain(general::auto)),
        c(":model", "Choose the model, or switch to one", always, Plain(general::model)).shortcut(":m"),
        c(":sync", "Ask the providers for their models, and update clients.yaml", always, Async(general::sync)),
        c(":stats", "Show the tokens, cache hits, cost and rounds", always, Plain(session::stats)),
        // Messages
        c(":files", "Show attached files, or attach files, dirs, URLs or `commands`", always, Async(reply::file)).shortcut(":f"),
        c(":retry", "Ask for the last reply again", False(S::DEV), Async(reply::retry)),
        c(":copy", "Copy the last reply", always, Plain(reply::copy)).shortcut(":y"),
        // Agents
        c(":agent", "Choose an agent, switch to one, or ask it once", False(S::DEV), Async(agent::agent)).shortcut(":a"),
        c(":agent show", "Show the current agent", True(S::AGENT), Plain(agent::show)),
        c(":agent edit", "Edit the current agent", TrueFalse(S::AGENT, S::SESSION | S::DEV), Plain(agent::edit)),
        c(":agent save", "Save it, under another name if given", TrueFalse(S::AGENT, S::DEV), Plain(agent::save)),
        c(":agent leave", "Go on without it", TrueFalse(S::AGENT, S::SESSION | S::DEV), Plain(agent::leave)),
        c(":agent delete", "Delete agents", False(S::DEV), Plain(agent::delete)),
        // Sessions
        c(":session", "Choose or switch to a saved session", False(S::DEV), Plain(session::session)).shortcut(":s"),
        c(":new", "Start a fresh unnamed session", False(S::DEV), Plain(session::new_session)).shortcut(":n"),
        c(":save", "Save the current session, under another name if given", TrueFalse(session, S::DEV), Plain(session::save)).shortcut(":w"),
        c(":clear", "Clear messages of the current session", TrueFalse(S::SESSION, S::DEV), Plain(session::clear)),
        c(":compress", "Summarize older messages of the current session", TrueFalse(S::SESSION, S::DEV), Async(session::compress)),
        c(":session delete", "Delete saved sessions", False(S::DEV), Plain(session::delete)),
        c(":tab", "Open a new chat tab, or open a session in one", False(S::DEV), Plain(session::tab)).shortcut(":t"),
        c(":tab new", "Open a fresh unnamed chat tab", False(S::DEV), Plain(session::tab)).shortcut(":to"),
        c(":tab close", "Close the current chat tab", False(S::DEV), Plain(session::tab)).shortcut(":tc"),
        c(":tab next", "Switch to the next chat tab", False(S::DEV), Plain(session::tab)).shortcut(":tn"),
        c(":tab prev", "Switch to the previous chat tab", False(S::DEV), Plain(session::tab)).shortcut(":tp"),
        // CODE mode: the orchestration harness
        c(":code", "Go to CODE mode", False(S::DEV), Async(dev::dev)),
        c(":chat", "Go back to CHAT mode", True(S::DEV), Plain(dev::chat)),
        c(":plan", "Lock specs and send them to the Plan lane", True(S::DEV), Async(dev::plan)),
        c(":plan skip-audit", "Lock specs and plan directly without auditing", True(S::DEV), Async(dev::plan)),
        c(":finish", "Finish or merge the reviewed feature", True(S::DEV), Async(dev::finish)),
        c(":open", "Open a blackboard file in $EDITOR", True(S::DEV), Plain(dev::open)).shortcut(":o"),
        c(":answer", "Answer what the plan or build lane asks", True(S::DEV), Async(dev::answer)),
        c(":stop", "Stop background lanes (plan and/or build)", True(S::DEV), Plain(dev::stop)),
        c(":stop plan", "Stop the plan lane (audit/planner)", True(S::DEV), Plain(dev::stop)),
        c(":stop build", "Stop the build lane", True(S::DEV), Plain(dev::stop)),
        c(":resume", "Resume paused background lanes (plan and/or build)", True(S::DEV), Plain(dev::resume)),
        c(":resume plan", "Resume the plan lane (audit/planner)", True(S::DEV), Plain(dev::resume)),
        c(":resume build", "Resume the build lane", True(S::DEV), Plain(dev::resume)),
        c(":archive delete", "Delete archived runs of this project", always, Plain(dev::delete_archives)),
        c(":exit", "Leave PenPen", always, Plain(general::exit)).shortcut(":q"),
        c(":wq", "Save the session, then leave PenPen", TrueFalse(session, S::DEV), Plain(session::save_and_exit)).shortcut(":wq"),
    ]
}

/// Runs one line typed in the REPL and returns its explicit flow.
///
/// This is the flow-returning entry point for workers and the TUI. The handler
/// supplies the flow directly; `:wq` returns the explicit save-and-quit intent.
pub async fn run_repl_command_flow(
    config: &AppContext,
    abort_signal: AbortSignal,
    mut line: &str,
) -> Result<Flow> {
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
    if flow == Flow::Continue {
        show!();
    }
    Ok(flow)
}

/// Sends what is no command, to the model or to the pilot of CODE mode.
/// Inline `@path` mentions pointing to existing files are automatically attached.
pub async fn send_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    text: &str,
) -> Result<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    config.conversation.write().end_turn();
    let inline_paths = extract_at_mention_paths(text);
    let inline_attachments = if !inline_paths.is_empty() {
        Some(Attachments::load(config, inline_paths).await?)
    } else {
        None
    };
    let merged = |existing: Option<Attachments>| match (existing, inline_attachments) {
        (Some(mut a), Some(b)) => {
            a.extend(b);
            Some(a)
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if config.conversation.read().working_mode.is_dev() {
        let existing = config.conversation.read().attachments.clone();
        let message = match merged(existing) {
            Some(attachments) => attachments.text_message(text)?,
            None => text.to_string(),
        };
        config.conversation.write().attachments = None;
        dev::free_message(config, abort_signal, &message).await;
        return Ok(());
    }
    let existing = config.conversation.write().attachments.take();
    let input = match merged(existing) {
        Some(attachments) => Input::with_attachments(config, text, attachments),
        None => Input::from_str(config, text, None),
    };
    reply::ask(config, abort_signal, input).await
}

/// Returns true when `line` is a `:command` that can safely run in parallel while an LLM
/// turn is streaming (UI/inspection/config/control commands, `:exit`, or unknown commands
/// which only report an error). Commands that mutate the active session or launch a new LLM
/// turn return `false`.
pub fn is_concurrent_plain_command(line: &str) -> bool {
    let Some((cmd, args)) = parse_command(line) else {
        return false;
    };
    let Some((command, _)) = find_command(cmd, args) else {
        return true;
    };
    if !matches!(command.handler, Plain(_)) {
        return false;
    }
    !matches!(
        command.name,
        ":new"
            | ":clear"
            | ":save"
            | ":wq"
            | ":session"
            | ":agent edit"
            | ":agent save"
            | ":agent leave"
            | ":chat"
    )
}

/// Synchronously runs a `Handler::Plain` `:command` (or reports an unknown/invalid command)
/// without needing an async turn runtime.
pub fn run_plain_command(
    config: &AppContext,
    abort_signal: AbortSignal,
    line: &str,
) -> Result<Flow> {
    let Some((cmd, args)) = parse_command(line) else {
        return general::unknown_command();
    };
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
        Async(_) => bail!("{} requires the active turn runner.", command.name),
    }
}

async fn run_command(
    config: &AppContext,
    abort_signal: AbortSignal,
    cmd: &str,
    args: Option<&str>,
) -> Result<Flow> {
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
        // The others cannot call a model, so `:stats` still shows the turn before it.
        Async(run) => {
            config.conversation.write().end_turn();
            run(invocation).await
        }
    }
}

/// Resolves a command shortcut (or backward-compatible alias like `:file`) to its canonical
/// command name (e.g. `:s` -> `:session`, `:a` -> `:agent`, `:tc` -> `:tab close`).
/// Returns `cmd` unchanged if it is already canonical or unknown.
pub fn canonical_command(cmd: &str) -> &str {
    if cmd == ":file" {
        return ":files";
    }
    if let Some(command) = REPL_COMMANDS
        .iter()
        .find(|v| !v.shortcut.is_empty() && v.shortcut == cmd)
    {
        return command.name;
    }
    cmd
}

/// The command typed, with what follows it: `:save role x` is `:save role` with `x`,
/// `:save x` would be `:save` with `x`.
fn find_command<'a>(
    cmd: &str,
    args: Option<&'a str>,
) -> Option<(&'static ReplCommand, Option<&'a str>)> {
    let cmd = canonical_command(cmd);
    if let Some((subcommand, rest)) = split_first_arg(args) {
        let full_name = format!("{cmd} {subcommand}");
        if let Some(command) = REPL_COMMANDS.iter().find(|v| v.name == full_name) {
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
            && let Some(command) = REPL_COMMANDS.iter().find(|v| v.name == target)
        {
            return Some((command, rest));
        }
    }
    let command = REPL_COMMANDS.iter().find(|v| v.name == cmd)?;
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
        (
            S::SESSION_EMPTY,
            "in a session: start a new one with `:new`",
        ),
    ];
    let is_on = |flag: S| flag & state != S::empty();
    let blocking = blocking.iter().find(|v| is_on(v.0 & refused));
    match blocking {
        Some((_, place)) => format!("`{name}` is not possible {place}"),
        None if needed == S::DEV => format!("`{name}` is for CODE mode: `:code` first"),
        None if needed == S::SESSION && is_on(S::SESSION_EMPTY) => "The session is empty".into(),
        None if matches!(name, ":save" | ":wq") => "There is no session to save".into(),
        None => format!("Nothing to act on: `{thing}` chooses one"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Flow, REPL_COMMANDS, find_command, run_plain_command, run_repl_command_flow, why_not,
    };
    use crate::chat::{AppContext, StateFlags};
    use crate::commands::QuitKind;
    use crate::utils::create_abort_signal;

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
            found(":agent", Some("save x")),
            Some((":agent save", Some("x")))
        );
        assert_eq!(found(":agent", Some("edit")), Some((":agent edit", None)));
        assert_eq!(found(":agent", None), Some((":agent", None)));
        assert_eq!(
            found(":agent", Some("coder hello")),
            Some((":agent", Some("coder hello")))
        );
        for old in [
            ":edit", ":delete", ":history", ":specs", ":prompt", ":dev", ":role", ":next", ":phase",
        ] {
            assert_eq!(found(old, Some("agent")), None, "{old}");
        }
        // Removed session subcommands.
        for removed in ["show", "edit", "leave"] {
            assert_eq!(
                found(":session", Some(removed)),
                Some((":session", Some(removed)))
            );
        }
        // Backward-compatible aliases.
        assert_eq!(found(":file", Some("a.rs")), Some((":files", Some("a.rs"))));
        assert_eq!(
            found(":session", Some("save x")),
            Some((":save", Some("x")))
        );
        assert_eq!(found(":session", Some("clear")), Some((":clear", None)));
        assert_eq!(
            found(":session", Some("compress")),
            Some((":compress", None))
        );
    }

    #[test]
    fn agent_has_its_actions_and_top_level_commands_stay_concise() {
        for action in ["show", "edit", "save", "leave", "delete"] {
            find(&format!(":agent {action}"));
        }
        find(":session delete");
        let count = REPL_COMMANDS
            .iter()
            .filter(|v| !v.name.contains(' '))
            .count();
        assert_eq!(count, 29, "few enough to know them all");
    }

    #[test]
    fn shortcuts_run_like_their_command() {
        let found = |cmd, args: Option<&'static str>| {
            find_command(cmd, args).map(|(command, args)| (command.name, args))
        };
        assert_eq!(found(":w", Some("x")), Some((":save", Some("x"))));
        assert_eq!(found(":q", Some("x")), Some((":exit", Some("x"))));
        assert_eq!(found(":wq", Some("x")), Some((":wq", Some("x"))));
        assert_eq!(found(":f", Some("x")), Some((":files", Some("x"))));
        assert_eq!(found(":a", Some("x")), Some((":agent", Some("x"))));
        assert_eq!(found(":m", Some("x")), Some((":model", Some("x"))));
        assert_eq!(found(":s", Some("x")), Some((":session", Some("x"))));
        assert_eq!(found(":n", None), Some((":new", None)));
        assert_eq!(found(":y", None), Some((":copy", None)));
        assert_eq!(
            found(":o", Some("plan.md")),
            Some((":open", Some("plan.md")))
        );
        assert_eq!(found(":t", Some("work")), Some((":tab", Some("work"))));
        assert_eq!(found(":to", None), Some((":tab new", None)));
        assert_eq!(found(":tc", None), Some((":tab close", None)));
        assert_eq!(found(":tn", None), Some((":tab next", None)));
        assert_eq!(found(":tp", None), Some((":tab prev", None)));
        // Subcommands resolve through command shortcuts too.
        assert_eq!(found(":a", Some("show")), Some((":agent show", None)));
        assert_eq!(
            found(":a", Some("save my-agent")),
            Some((":agent save", Some("my-agent")))
        );
        assert_eq!(
            found(":s", Some("delete old")),
            Some((":session delete", Some("old")))
        );
        assert_eq!(
            found(":s", Some("save snap")),
            Some((":save", Some("snap")))
        );
        assert_eq!(found(":t", Some("close")), Some((":tab close", None)));
        assert_eq!(found(":t", Some("next")), Some((":tab next", None)));
        assert_eq!(found(":h", None), Some((":help", None)));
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
            ":session",
            ":new",
            ":tab",
            ":tab close",
            ":agent",
            ":retry",
            ":code",
            ":session delete",
        ] {
            assert!(!is_valid(name, code) && is_valid(name, chat), "{name}");
        }
        for name in [
            ":chat",
            ":plan",
            ":plan skip-audit",
            ":finish",
            ":open",
            ":answer",
            ":stop",
            ":resume",
        ] {
            assert!(is_valid(name, code) && !is_valid(name, chat), "{name}");
        }
        for name in [
            ":help", ":info", ":config", ":model", ":sync", ":stats", ":files", ":set", ":auto",
            ":exit",
        ] {
            assert!(is_valid(name, code) && is_valid(name, chat), "{name}");
        }
        for name in [":wq", ":save"] {
            for session in [StateFlags::SESSION, StateFlags::SESSION_EMPTY] {
                assert!(is_valid(name, session), "{name}");
                assert!(!is_valid(name, session | code), "{name}");
            }
        }
        assert!(is_valid(
            ":agent save",
            StateFlags::AGENT | StateFlags::SESSION_EMPTY
        ));
        assert!(!is_valid(":agent save", StateFlags::AGENT | code));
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
        assert!(why(":agent edit", none).contains("`:agent` chooses one"));
        assert!(why(":plan", none).contains("`:code`"));
        assert!(why(":wq", none).contains("no session"));
        assert!(
            why(":agent leave", StateFlags::AGENT | StateFlags::SESSION).contains("has messages")
        );
        assert!(why(":retry", StateFlags::DEV).contains("CODE mode"));
        assert!(why(":clear", StateFlags::SESSION_EMPTY).contains("empty"));
        assert!(why(":compress", StateFlags::SESSION_EMPTY).contains("empty"));
    }

    async fn assert_wq_save_and_quit_flows(config: &AppContext) {
        let expected = Flow::Quit(QuitKind::SaveAndQuit);
        assert_eq!(
            run_repl_command_flow(config, create_abort_signal(), ":wq")
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            run_plain_command(config, create_abort_signal(), ":wq").unwrap(),
            expected
        );
    }

    #[tokio::test]
    async fn wq_existing_empty_chat_session_returns_save_and_quit_intent() {
        let config = AppContext::default();
        config.conversation.write().ensure_session();
        assert!(
            config
                .conversation
                .read()
                .state()
                .contains(StateFlags::SESSION_EMPTY)
        );

        assert_wq_save_and_quit_flows(&config).await;
    }

    #[tokio::test]
    async fn wq_dirty_named_session_returns_intent_without_saving() {
        let config = AppContext::default();
        {
            let mut conversation = config.conversation.write();
            let mut session =
                crate::chat::session::Session::new(&conversation, Some("wq-dirty-named-session"));
            // Changing this policy marks the session dirty without writing it.
            session.set_save_session(Some(!session.save_session().unwrap_or(false)));
            session.messages_mut().push(crate::client::Message::new(
                crate::client::MessageRole::User,
                crate::client::MessageContent::Text("unsaved changes".into()),
            ));
            conversation.session = Some(session);
        }

        assert_wq_save_and_quit_flows(&config).await;

        let conversation = config.conversation.read();
        let session = conversation.session.as_ref().unwrap();
        assert_eq!(session.name(), Some("wq-dirty-named-session"));
        assert!(session.dirty(), "intent-only handling must not save");
        assert!(!session.is_empty(), "intent-only handling must not clear");
        assert_eq!(session.messages().len(), 1);
    }

    #[tokio::test]
    async fn wq_missing_session_is_rejected_by_both_apis() {
        let config = AppContext::default();
        let flow_error = run_repl_command_flow(&config, create_abort_signal(), ":wq")
            .await
            .unwrap_err();
        assert_eq!(flow_error.to_string(), "There is no session to save");
        let plain_error = run_plain_command(&config, create_abort_signal(), ":wq").unwrap_err();
        assert_eq!(plain_error.to_string(), "There is no session to save");
    }

    #[tokio::test]
    async fn wq_dev_mode_with_session_is_rejected_by_both_apis() {
        let config = AppContext::default();
        {
            let mut conversation = config.conversation.write();
            conversation.ensure_session();
            conversation.working_mode = crate::config::WorkingMode::Dev;
        }

        let flow_error = run_repl_command_flow(&config, create_abort_signal(), ":wq")
            .await
            .unwrap_err();
        assert_eq!(flow_error.to_string(), "`:wq` is not possible in CODE mode");
        let plain_error = run_plain_command(&config, create_abort_signal(), ":wq").unwrap_err();
        assert_eq!(
            plain_error.to_string(),
            "`:wq` is not possible in CODE mode"
        );
    }

    #[tokio::test]
    async fn quit_commands_return_ask_flow_through_flow_and_plain_apis() {
        let config = AppContext::default();
        for command in [":exit", ":q"] {
            let flow = run_repl_command_flow(&config, create_abort_signal(), command)
                .await
                .unwrap();
            assert_eq!(flow, Flow::Quit(QuitKind::Ask));
            assert_eq!(
                run_plain_command(&config, create_abort_signal(), command).unwrap(),
                Flow::Quit(QuitKind::Ask)
            );
        }
    }
}
