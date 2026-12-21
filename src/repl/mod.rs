//! Interactive commands and completion used by the terminal UI and plain mode.

mod commands;
mod completer;
mod parse;

pub use self::commands::{
    Flow, REPL_COMMANDS, canonical_command, is_concurrent_plain_command, manage_attachments,
    run_plain_command, run_repl_command_flow, send_message,
};
pub use self::completer::{
    CompletionCandidate, active_at_token, complete_at_mention, complete_inline_path, complete_line,
    extract_at_mention_paths,
};
pub use self::parse::parse_command;
pub(crate) use crate::chat::session::QuitKind;
