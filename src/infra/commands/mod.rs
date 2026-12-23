//! Every REPL command, in one table: its name, its help, when it is available, and
//! the function that runs it. The functions are grouped by theme in the files of
//! this folder.
//!
//! Adding a command: add a line to `COMMAND_SPECS` in `domain/commands/catalog.rs`,
//! and its handler to `dispatch.rs` and the file of its theme. An action on something, such as
//! `:role edit`, has its own line. Things have names of their own after their command, `:role short`:
//! those of the actions win.

mod agent;
mod completer;
pub(crate) mod dev;
mod dispatch;
mod general;
mod harness_port;
mod reply;
mod send;
mod session;
mod types;

pub use self::completer::{complete_at_mention, complete_inline_path, complete_line};
pub use self::dispatch::{run_plain_command, run_repl_command_flow};
pub use self::harness_port::{ArchiveEntry, CommandHarness};
pub use self::reply::manage_attachments;
pub use self::send::send_message;
pub use self::types::Flow;
