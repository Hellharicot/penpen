//! Shared types for REPL command handlers and the command table.
use super::harness_port::CommandHarness;
use crate::base::AbortSignal;
use crate::domain::commands::catalog::CommandSpec;
use crate::domain::conversation::state_flags::StateFlags;
use crate::domain::session::state::QuitKind;
use crate::domain::ui_port::show;
use crate::infra::chat::AppContext;

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

use std::sync::Arc;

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
    if crate::domain::ui_port::show_window(title, &lines) {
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
    pub harness: Arc<dyn CommandHarness>,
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
    pub spec: &'static CommandSpec,
    pub handler: Handler,
}

impl ReplCommand {
    pub(super) fn new(spec: &'static CommandSpec, handler: Handler) -> Self {
        Self { spec, handler }
    }

    pub fn is_valid(&self, flags: StateFlags) -> bool {
        self.spec.is_valid(flags)
    }
}
