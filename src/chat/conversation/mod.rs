mod agents;
mod completion;
mod delete;
mod history;
mod info;
mod model;
mod prompt;

mod sessions;
mod set_command;
mod setup;
mod start;
mod state;
mod tools;
mod usage;

pub use self::delete::Kind;
pub use self::history::LastMessage;
#[cfg(test)]
pub(in crate::chat) use self::history::STOPPED;
pub use self::model::{ModelChoice, ModelStatus};
pub(crate) use self::sessions::{ConversationQuitPlan, compress_code_session};
#[cfg(test)]
pub(crate) use self::sessions::with_test_sessions_dir;
pub(in crate::chat) use self::sessions::{
    SESSION_STATE_CLOSE_TAG, SESSION_STATE_OPEN_TAG, extract_session_state_block,
};
pub use self::state::Conversation;
#[cfg(test)]
pub use self::usage::cache_hit_rate;
pub use self::usage::{ContextSize, Request, TokenUsage, format_cost};
