//! Every REPL command, in one table: its name, its help, when it is available, and
//! the function that runs it. The functions are grouped by theme in the files of
//! this folder.
//!
//! Adding a command: add a line to `REPL_COMMANDS`, and its function to the file of
//! its theme. A command with subcommands, such as `:edit role`, has one line per
//! subcommand; typing the verb alone shows their list.

mod agent;
mod dev;
mod general;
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
    /// As typed, e.g. `:specs`, for functions that serve several commands.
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
            description,
            state,
            handler,
        }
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
        c(":help", "Show this help guide", always, Plain(general::help)),
        c(":info", "Show system info", always, Plain(general::info)),
        c(":edit config", "Modify configuration file", False(S::AGENT), Plain(general::edit_config)),
        c(":model", "Switch LLM model", always, Plain(general::model)),
        c(":prompt", "Set a temporary role using a prompt", False(S::SESSION | S::AGENT), Plain(general::prompt)),
        // Roles
        c(":role", "Create or switch to a role", False(S::SESSION | S::AGENT | S::DEV), Async(role::role)),
        c(":info role", "Show role info", True(S::ROLE), Plain(role::info)),
        c(":edit role", "Modify current role", TrueFalse(S::ROLE, S::SESSION), Plain(role::edit)),
        c(":save role", "Save current role to file", TrueFalse(S::ROLE, session), Plain(role::save)),
        c(":exit role", "Exit active role", TrueFalse(S::ROLE, S::SESSION), Plain(role::exit)),
        // Sessions
        c(":session", "Start or switch to a session", False(S::DEV), Plain(session::session)),
        c(":empty session", "Clear session messages", True(S::SESSION), Plain(session::empty)),
        c(":compress session", "Compress session messages", True(S::SESSION), Async(session::compress)),
        c(":info session", "Show session info", True(session), Plain(session::info)),
        c(":edit session", "Modify current session", True(session), Plain(session::edit)),
        c(":save session", "Save current session to file", TrueFalse(session, S::DEV), Plain(session::save)),
        c(":w", "Save current session to file (shortcut for :save session)", TrueFalse(session, S::DEV), Plain(session::save)),
        c(":wq", "Save current session then exit REPL (shortcut for :save session then :exit)", TrueFalse(session, S::DEV), Plain(session::save_and_exit)),
        c(":exit session", "Exit active session", True(session), Plain(session::exit)),
        // Agents
        c(":agent", "Use an agent", False(S::DEV), Async(agent::agent)),
        c(":starter", "Use a conversation starter", True(S::AGENT), Async(agent::starter)),
        c(":edit agent-config", "Modify agent configuration file", True(S::AGENT), Plain(agent::edit_config)),
        c(":info agent", "Show agent info", True(S::AGENT), Plain(agent::info)),
        c(":exit agent", "Leave agent", True(S::AGENT), Plain(agent::exit)),
        // RAG
        c(":rag", "Initialize or access RAG", False(S::AGENT), Async(rag::rag)),
        c(":edit rag-docs", "Add or remove documents from an existing RAG", TrueFalse(S::RAG, S::AGENT), Async(rag::edit_docs)),
        c(":rebuild rag", "Rebuild RAG for document changes", True(S::RAG), Async(rag::rebuild)),
        c(":sources rag", "Show citation sources used in last query", True(S::RAG), Plain(rag::sources)),
        c(":info rag", "Show RAG info", True(S::RAG), Plain(rag::info)),
        c(":exit rag", "Leave RAG", TrueFalse(S::RAG, S::AGENT), Plain(rag::exit)),
        // Replies
        c(":file", "Include files, directories, URLs or commands", always, Async(reply::file)),
        c(":continue", "Continue previous response", always, Async(reply::continue_response)),
        c(":regenerate", "Regenerate last response", always, Async(reply::regenerate)),
        c(":copy", "Copy last response", always, Plain(reply::copy)),
        // Settings and exit
        c(":set", "Modify runtime settings", always, Plain(general::set)),
        c(":delete", "Delete roles, sessions, RAGs, or agents", always, Plain(general::delete)),
        c(":exit", "Exit REPL", always, Plain(general::exit)),
        c(":q", "Exit REPL", always, Plain(general::exit)),
        // DEV mode: the orchestration harness
        c(":dev", "Switch to DEV mode (orchestration harness)", False(S::DEV), Async(dev::dev)),
        c(":chat", "Switch back to CHAT mode", True(S::DEV), Plain(dev::chat)),
        c(":specs", "Phase 1: (re)start Spec on the blackboard", True(S::DEV), Async(dev::phase)),
        c(":audit", "Phase 2: lock specs.md and start Audit", True(S::DEV), Async(dev::phase)),
        c(":plan", "Phase 3: start Plan on the blackboard", True(S::DEV), Async(dev::phase)),
        c(":exec", "Phase 4: approve backlog.yaml and start execution", True(S::DEV), Async(dev::phase)),
        c(":review", "Phase 5: start Review on the blackboard", True(S::DEV), Async(dev::phase)),
        c(":next", "Advance to the next phase (blocks if current phase not finished)", True(S::DEV), Async(dev::next)),
        c(":reload", "Reload the harness from an archive", always, Async(dev::reload)),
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
        None if config.conversation.read().working_mode.is_dev() => {
            dev::free_message(config, abort_signal, line).await
        }
        None => {
            let input = Input::from_str(config, line, None);
            reply::ask(config, abort_signal, input, true).await?;
            Flow::Continue
        }
    };
    if flow == Flow::Exit {
        return Ok(true);
    }
    println!();
    Ok(false)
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
        return match usage(cmd) {
            Some(usage) => {
                println!("{usage}");
                Ok(Flow::Continue)
            }
            None => general::unknown_command(),
        };
    };
    if !command.is_valid(config.conversation.read().state()) {
        if config.conversation.read().working_mode.is_dev() {
            bail!("Command '{cmd}' is not available in DEV mode");
        }
        bail!("Command '{cmd}' is not available in current mode");
    }
    let invocation = Invocation {
        config: config.clone(),
        abort_signal,
        name: cmd.to_string(),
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
    let command = REPL_COMMANDS.iter().find(|v| v.name == cmd)?;
    Some((command, args))
}

/// For a verb typed without a known subcommand: its subcommands.
fn usage(cmd: &str) -> Option<String> {
    let names = REPL_COMMANDS.iter().map(|v| v.name);
    let subcommands: Vec<&str> = names
        .filter_map(|v| v.strip_prefix(cmd)?.strip_prefix(' '))
        .collect();
    let subcommands = subcommands.join("|");
    (!subcommands.is_empty()).then(|| format!("Usage: {cmd} <{subcommands}>"))
}

#[cfg(test)]
mod tests {
    use super::{Flow, Handler, REPL_COMMANDS, find_command, usage};
    use crate::chat::{Conversation, StateFlags};
    use crate::config::WorkingMode;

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
    fn subcommands_are_found_before_their_verb() {
        let found = |cmd: &str, args: Option<&'static str>| {
            find_command(cmd, args).map(|(command, args)| (command.name, args))
        };
        assert_eq!(
            found(":save", Some("role x")),
            Some((":save role", Some("x")))
        );
        assert_eq!(found(":info", Some("role")), Some((":info role", None)));
        assert_eq!(found(":info", None), Some((":info", None)));
        // An argument that is no subcommand goes to the verb.
        assert_eq!(
            found(":role", Some("coder hello")),
            Some((":role", Some("coder hello")))
        );
        assert_eq!(found(":edit", Some("nope")), None);
        assert_eq!(found(":nope", None), None);
    }

    #[test]
    fn a_verb_alone_shows_its_subcommands() {
        assert_eq!(
            usage(":edit").as_deref(),
            Some("Usage: :edit <config|role|session|agent-config|rag-docs>")
        );
        assert_eq!(
            usage(":save").as_deref(),
            Some("Usage: :save <role|session>")
        );
        assert_eq!(usage(":nope"), None);
    }

    #[test]
    fn shortcuts_run_like_their_command() {
        let same_run = |a: &str, b: &str| match (find(a).handler, find(b).handler) {
            (Handler::Plain(x), Handler::Plain(y)) => std::ptr::fn_addr_eq(x, y),
            _ => false,
        };
        assert!(same_run(":w", ":save session"));
        assert!(same_run(":q", ":exit"));
        assert_ne!(Flow::Continue, Flow::Exit);
    }

    #[test]
    fn test_dev_mode_command_filtering() {
        let dev = StateFlags::DEV;
        let chat = StateFlags::empty();
        // Commandes retirées en mode DEV
        for name in [":agent", ":role"] {
            assert!(!find(name).is_valid(dev), "{name} doit être refusé en DEV");
            assert!(
                find(name).is_valid(chat),
                "{name} doit rester dispo en CHAT"
            );
        }
        // :session autorisé en CHAT (avec ou sans session active), interdit en DEV
        assert!(
            !find(":session").is_valid(dev),
            ":session doit être refusé en DEV"
        );
        for flags in [
            StateFlags::empty(),
            StateFlags::SESSION_EMPTY,
            StateFlags::SESSION,
        ] {
            assert!(
                find(":session").is_valid(flags),
                ":session doit être dispo en CHAT (flags={flags:?})"
            );
        }
        // :save session requiert une session active en CHAT, refusé en DEV
        assert!(!find(":save session").is_valid(dev));
        assert!(find(":save session").is_valid(StateFlags::SESSION));
        // Raccourcis :w / :wq — même AssertState que ":save session"
        for name in [":w", ":wq"] {
            assert!(!find(name).is_valid(dev), "{name} doit être refusé en DEV");
            assert!(
                find(name).is_valid(StateFlags::SESSION),
                "{name} doit être dispo avec session"
            );
            assert!(
                find(name).is_valid(StateFlags::SESSION_EMPTY),
                "{name} doit être dispo avec session empty"
            );
        }
        // Commandes conservées en mode DEV
        for name in [
            ":help",
            ":info",
            ":edit config",
            ":model",
            ":file",
            ":continue",
            ":regenerate",
            ":copy",
            ":set",
            ":delete",
            ":exit",
            ":q",
        ] {
            assert!(find(name).is_valid(dev), "{name} doit rester dispo en DEV");
            assert!(
                find(name).is_valid(chat),
                "{name} doit rester dispo en CHAT"
            );
        }
    }

    #[test]
    fn test_invalid_command_error_message_is_contextual() {
        // Étape 2 : le message d'erreur ne mentionne DEV que si le mode est DEV.
        let mut config = Conversation::default();
        config.working_mode = WorkingMode::Dev;
        assert!(!find(":session").is_valid(config.state()));
        assert!(config.working_mode.is_dev());

        config.working_mode = WorkingMode::Repl;
        assert!(find(":agent").is_valid(config.state()));
        assert!(!find(":agent").is_valid(StateFlags::DEV));
    }

    #[test]
    fn test_w_wq_registered_in_repl_commands() {
        // Le filtrage AssertState de :w / :wq est strictement identique à ":save session"
        for flags in [
            StateFlags::empty(),
            StateFlags::SESSION,
            StateFlags::SESSION_EMPTY,
            StateFlags::SESSION | StateFlags::SESSION_EMPTY,
            StateFlags::DEV,
            StateFlags::DEV | StateFlags::SESSION,
        ] {
            for name in [":w", ":wq"] {
                assert_eq!(
                    find(name).is_valid(flags),
                    find(":save session").is_valid(flags),
                    "{name} doit avoir le même AssertState que :save session (flags={flags:?})"
                );
            }
        }
    }

    #[test]
    fn test_mode_switch_commands_availability() {
        let dev = StateFlags::DEV;
        let chat = StateFlags::empty();
        // :dev disponible en CHAT, refusé en DEV ; :chat disponible en DEV, refusé en CHAT
        assert!(find(":dev").is_valid(chat), ":dev doit être dispo en CHAT");
        assert!(!find(":dev").is_valid(dev), ":dev doit être refusé en DEV");
        assert!(find(":chat").is_valid(dev), ":chat doit être dispo en DEV");
        assert!(
            !find(":chat").is_valid(chat),
            ":chat doit être refusé en CHAT"
        );
    }

    #[test]
    fn test_harness_phase_commands_require_dev() {
        let dev = StateFlags::DEV;
        let chat = StateFlags::empty();
        for name in [":specs", ":audit", ":plan", ":exec", ":review", ":next"] {
            assert!(find(name).is_valid(dev), "{name} doit être dispo en DEV");
            assert!(
                !find(name).is_valid(chat),
                "{name} doit être refusé en CHAT"
            );
        }
        // :reload disponible dans les deux modes (sélecteur d'archives).
        assert!(find(":reload").is_valid(dev));
        assert!(find(":reload").is_valid(chat));
    }
}
