mod activity_log;
mod attach;
mod compress;
mod context;
mod conversation;
mod delegate;
mod delete;
mod input;
mod run;
mod set_command;
mod tools;
mod turn;

#[cfg(test)]
mod tests;

pub use self::attach::{attach, load_attachments};
#[cfg(test)]
pub use self::compress::compress_session;
pub(crate) use self::compress::{CompressCallStats, compress_code_session};
pub use self::compress::{compress_session_with_stats, maybe_compress_session};
#[cfg(test)]
pub use self::context::drain_stream;
pub use self::context::{AppContext, NativeToolkit, NativeTools, ParallelGroup, ReplyRenderer};
pub(crate) use self::conversation::ConversationQuitPlan;
pub use self::conversation::{Conversation, ConversationPorts, Kind, LastMessage};
#[cfg(test)]
pub(crate) use self::conversation::{test_session_store, with_test_sessions_dir};
pub use self::delete::delete_item;
pub use self::input::Input;
pub use self::run::run_turn;
pub use self::set_command::update_setting;
#[cfg(test)]
pub use self::tools::eval_input_calls;
pub use self::tools::{check_invalid_streak, eval_tool_calls};
pub use self::turn::{
    ANSWER_CUT, call_chat_completions, call_chat_completions_streaming, chat_completions,
    sse_handler,
};
