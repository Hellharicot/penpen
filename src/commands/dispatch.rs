use super::types::{Flow, Handler, Invocation, ReplCommand, show_data_window};
use super::{agent, dev, general, reply, send, session};
use crate::base::AbortSignal;
use crate::domain::commands::parse::{MULTILINE_RE, parse_command, split_first_arg};
use crate::domain::conversation::state_flags::AssertState;
use crate::domain::ui_port::show;
use crate::infra::chat::AppContext;

use anyhow::{Result, bail};

use std::sync::LazyLock;

use self::Handler::{Async, Plain};
use crate::domain::conversation::state_flags::AssertState::{False, True, TrueFalse};
use crate::domain::conversation::state_flags::StateFlags as S;

fn help(_call: &Invocation) -> Result<Flow> {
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

pub static REPL_COMMANDS: LazyLock<Vec<ReplCommand>> = LazyLock::new(commands);

/// One line per command, in the order `:help` shows them.
#[rustfmt::skip]
fn commands() -> Vec<ReplCommand> {
    let always = AssertState::pass();
    let session = S::SESSION_EMPTY | S::SESSION;
    let c = ReplCommand::new;
    vec![
        c(":help", "Show this help", always, Plain(help)).shortcut(":h"),
        c(":info", "Show the settings and where things are", always, Plain(general::info)),
        c(":config", "Edit config.yaml: how PenPen behaves", always, Plain(general::config)),
        c(":clients", "Edit clients.yaml: your providers and models", always, Plain(general::clients)),
        c(":set", "Show or change the settings, until you leave", always, Plain(general::set)),
        c(":auto", "Show or switch auto-approval mode (Shift+Tab)", always, Plain(general::auto)),
        c(":model", "Choose the model, or switch to one", always, Plain(general::model)).shortcut(":m"),
        c(":sync", "Ask the providers for their models, and update clients.yaml", always, Async(general::sync)),
        c(":stats", "Show the tokens, cache hits, cost and rounds", always, Plain(session::stats)),
        // Messages
        c(":files", "Show attached files, or attach files, dirs, URLs or `commands`", always, Async(send::file)).shortcut(":f"),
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
            send::send_message(config, abort_signal, line).await?;
            Flow::Continue
        }
    };
    if flow == Flow::Continue {
        show!();
    }
    Ok(flow)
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
    use crate::base::create_abort_signal;
    use crate::domain::conversation::state_flags::StateFlags;
    use crate::domain::session::state::QuitKind;
    use crate::infra::chat::AppContext;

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
            let mut session = conversation.new_session(Some("wq-dirty-named-session"));
            // Changing this policy marks the session dirty without writing it.
            session.set_save_session(Some(!session.save_session().unwrap_or(false)));
            session
                .messages_mut()
                .push(crate::domain::client::Message::new(
                    crate::domain::client::MessageRole::User,
                    crate::domain::client::MessageContent::Text("unsaved changes".into()),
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
            conversation.working_mode = crate::domain::config::WorkingMode::Dev;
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
