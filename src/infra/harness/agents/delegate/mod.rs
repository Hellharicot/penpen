//! Delegation between agents: each `ask_*` or `dispatch_*` tool runs a sub-agent until
//! its final answer. A sub-agent has one session per phase and role, or per task for
//! those that work on one, kept in `pilot_sessions/<phase>/`.
//!
//! A sub-agent never gets a delegation tool, so there is no recursion.

mod compress;
mod eval;
mod prompt;
mod session;
mod stream;
#[cfg(test)]
mod tests;
mod waits;

pub(crate) use self::compress::compress_after_code_turn;
pub use self::eval::{eval_delegate_tool, outline_task, trace_ahead};
#[cfg(test)]
pub use self::prompt::build_delegate_user_message;
pub(crate) use self::prompt::{build_subagent_system_prompt, is_delegate_tool, note_interruption};
pub(crate) use self::session::{run_subagent_session_inner, run_subagent_session_with_abort};
