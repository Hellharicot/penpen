//! Every REPL command, in one table: its name, its help, when it is available, and
//! the function that runs it. The functions are grouped by theme in the files of
//! this folder.
//!
//! Adding a command: add a line to `REPL_COMMANDS` in `dispatch.rs`, and its function to the
//! file of its theme. An action on something, such as `:role edit`, has its own line. Things
//! have names of their own after their command, `:role short`: those of the actions win.

mod agent;
mod completer;
pub(crate) mod dev;
mod dispatch;
mod files;
mod general;
mod menu;
mod parse;
mod reply;
mod send;
mod session;
mod types;

pub use self::completer::{
    CompletionCandidate, active_at_token, complete_at_mention, complete_inline_path, complete_line,
};
pub use self::dispatch::{
    REPL_COMMANDS, canonical_command, is_concurrent_plain_command, run_plain_command,
    run_repl_command_flow,
};
pub use self::files::extract_at_mention_paths;
pub use self::parse::parse_command;
pub use self::reply::manage_attachments;
pub use self::send::send_message;
pub use self::types::Flow;
