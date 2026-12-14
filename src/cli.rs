use crate::completion;

use anyhow::{Context, Result};
use clap::{Parser, ValueHint};
use clap_complete::engine::ArgValueCompleter;
use std::io::IsTerminal;
use std::io::{Read, stdin};

/// Opens the REPL, set up by the options. Only the options that show or update
/// something, such as `--info`, print it and exit instead.
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
pub struct Cli {
    /// Select a LLM model
    #[clap(short, long, add = ArgValueCompleter::new(completion::models))]
    pub model: Option<String>,
    /// Use a system prompt, as a temporary role
    #[clap(long, conflicts_with = "role", value_hint = ValueHint::Other)]
    pub prompt: Option<String>,
    /// Select a role
    #[clap(short, long, add = ArgValueCompleter::new(completion::roles))]
    pub role: Option<String>,
    /// Start or join a session; a temporary one without a name
    #[clap(short = 's', long, add = ArgValueCompleter::new(completion::sessions))]
    pub session: Option<Option<String>>,
    /// Use an agent
    #[clap(
        short = 'a',
        long,
        conflicts_with_all = ["prompt", "role", "rag"],
        add = ArgValueCompleter::new(completion::agents)
    )]
    pub agent: Option<String>,
    /// Set a variable of the agent
    #[clap(long, value_names = ["NAME", "VALUE"], num_args = 2, requires = "agent")]
    pub agent_variable: Vec<String>,
    /// Use a RAG
    #[clap(long, add = ArgValueCompleter::new(completion::rags))]
    pub rag: Option<String>,
    /// Update the RAG with the changes of its documents
    #[clap(long)]
    pub rebuild_rag: bool,
    /// Start in CODE mode
    #[clap(
        short = 'c',
        long,
        conflicts_with_all = ["prompt", "role", "session", "agent", "rag", "rebuild_rag", "file"]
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
    /// Update the list of models from the APIs of your providers
    #[clap(long)]
    pub sync_models: bool,
    /// List all available chat models
    #[clap(long)]
    pub list_models: bool,
    /// List all roles
    #[clap(long)]
    pub list_roles: bool,
    /// List all sessions
    #[clap(long)]
    pub list_sessions: bool,
    /// List all agents
    #[clap(long)]
    pub list_agents: bool,
    /// List all RAGs
    #[clap(long)]
    pub list_rags: bool,
    /// First message to send, with what is piped to PenPen
    #[clap(trailing_var_arg = true, value_hint = ValueHint::Other)]
    text: Vec<String>,
}

impl Cli {
    /// Whether to print something and exit, without opening the REPL.
    pub fn is_query(&self) -> bool {
        self.info
            || self.sync_models
            || self.list_models
            || self.list_roles
            || self.list_sessions
            || self.list_agents
            || self.list_rags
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
    fn options_that_cannot_work_together_are_refused() {
        Cli::command().debug_assert();
        let is_valid = |args: &str| {
            let args = args.split_whitespace();
            Cli::try_parse_from(std::iter::once("penpen").chain(args)).is_ok()
        };
        for args in [
            "",
            "-r short hello there",
            "-s -f src explain",
            "-a dev -s work --agent-variable lang rust",
            "-c build a parser",
            "--rag docs --rebuild-rag",
        ] {
            assert!(is_valid(args), "{args}");
        }
        for args in [
            "-a dev -r short",
            "-a dev --rag docs",
            "--prompt hi -r short",
            "--agent-variable lang rust",
            "-c -a dev",
            "-c -f src",
            "--dry-run hello",
            "--empty-session",
            "--save-session",
        ] {
            assert!(!is_valid(args), "{args}");
        }
    }
}
