use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueHint};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use std::ffi::OsStr;
use std::io::IsTerminal;
use std::io::{Read, stdin};
use std::sync::OnceLock;

type CompleterFn = fn(&OsStr) -> Vec<CompletionCandidate>;

pub struct Completers {
    pub models: CompleterFn,
    pub sessions: CompleterFn,
    pub agents: CompleterFn,
}

static COMPLETERS: OnceLock<Completers> = OnceLock::new();

pub fn set_completers(completers: Completers) {
    let _ = COMPLETERS.set(completers);
}

fn complete_models(typed: &OsStr) -> Vec<CompletionCandidate> {
    COMPLETERS
        .get()
        .map_or_else(Vec::new, |c| (c.models)(typed))
}

fn complete_sessions(typed: &OsStr) -> Vec<CompletionCandidate> {
    COMPLETERS
        .get()
        .map_or_else(Vec::new, |c| (c.sessions)(typed))
}

fn complete_agents(typed: &OsStr) -> Vec<CompletionCandidate> {
    COMPLETERS
        .get()
        .map_or_else(Vec::new, |c| (c.agents)(typed))
}

/// Opens the TUI, set up by the options. Only the options that show or update
/// something, such as `--info`, print it and exit instead.
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
// Without `help`, which starts many questions: `penpen help me with...`
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent clap CLI boolean flags"
)]
#[command(args_conflicts_with_subcommands = true, disable_help_subcommand = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
    /// Select a LLM model
    #[clap(short, long, add = ArgValueCompleter::new(complete_models))]
    pub model: Option<String>,
    /// Use a system prompt, as an agent without a name
    #[clap(long, conflicts_with = "agent", value_hint = ValueHint::Other)]
    pub prompt: Option<String>,
    /// Start or join a session; a temporary one without a name
    #[clap(short = 's', long, add = ArgValueCompleter::new(complete_sessions))]
    pub session: Option<Option<String>>,
    /// Use an agent, such as coder
    #[clap(short = 'a', long, add = ArgValueCompleter::new(complete_agents))]
    pub agent: Option<String>,
    /// Start in CODE mode
    #[clap(
        short = 'c',
        long,
        conflicts_with_all = ["prompt", "session", "agent"]
    )]
    pub code: bool,
    /// Attach files, directories, URLs or `commands` to the first message
    #[clap(short = 'f', long, value_name = "FILE", value_hint = ValueHint::AnyPath)]
    pub file: Vec<String>,
    /// Turn off stream mode
    #[clap(short = 'S', long)]
    pub no_stream: bool,
    /// Show each request as it is sent to the provider
    #[clap(long)]
    pub debug: bool,
    /// Display information
    #[clap(long)]
    pub info: bool,
    /// Ask your providers for their models, and choose the active ones
    #[clap(long)]
    pub sync_models: bool,
    /// List the active chat models
    #[clap(long)]
    pub list_models: bool,
    /// List all sessions
    #[clap(long)]
    pub list_sessions: bool,
    /// List all agents
    #[clap(long)]
    pub list_agents: bool,
    /// First message to send, with what is piped to PenPen
    #[clap(trailing_var_arg = true, value_hint = ValueHint::Other)]
    text: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Serve editors with the Agent Client Protocol, on stdin and stdout
    Acp,
}

impl Cli {
    /// Whether to print something and exit, without opening the TUI.
    pub fn is_query(&self) -> bool {
        self.info || self.sync_models || self.list_models || self.list_sessions || self.list_agents
    }

    /// The first message: the text, then what is piped.
    pub fn first_message(&self) -> Result<Option<String>> {
        let mut piped = String::new();
        if !stdin().is_terminal() {
            stdin()
                .read_to_string(&mut piped)
                .context("Invalid stdin pipe")?;
        }
        let parts = [self.text.join(" "), piped];
        let parts: Vec<_> = parts.into_iter().filter(|v| !v.trim().is_empty()).collect();
        Ok((!parts.is_empty()).then(|| parts.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::Cli;

    use clap::{CommandFactory, Parser};

    #[test]
    fn only_acp_alone_is_the_subcommand() {
        for (args, is_acp) in [
            ("acp", true),
            ("-- acp", false),
            ("explain acp", false),
            ("-a coder acp", false),
            ("help me with this", false),
        ] {
            let cli = Cli::try_parse_from(std::iter::once("penpen").chain(args.split(' ')));
            assert_eq!(cli.unwrap().command.is_some(), is_acp, "{args}");
        }
    }

    #[test]
    fn options_that_cannot_work_together_are_refused() {
        Cli::command().debug_assert();
        let is_valid = |args: &str| {
            let args = args.split_whitespace();
            Cli::try_parse_from(std::iter::once("penpen").chain(args)).is_ok()
        };
        for args in [
            "",
            "-a coder hello there",
            "--prompt terse hello",
            "-s -f src explain",
            "-a dev -s work",
            "-c build a parser",
            "-c -f src",
            "acp",
        ] {
            assert!(is_valid(args), "{args}");
        }
        for args in [
            "-r short",
            "--list-roles",
            "--rag docs",
            "--prompt hi -a coder",
            "-a dev --agent-variable lang rust",
            "-c -a dev",
            "--dry-run hello",
            "--empty-session",
            "--save-session",
            "acp explain",
        ] {
            assert!(!is_valid(args), "{args}");
        }
    }
}
