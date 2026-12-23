mod activity_log;
mod attach;
mod compress;
mod context;
mod conversation;
mod delegate;
mod delegate_spec;
mod delete;
mod input;
mod role;
mod run;
pub(crate) mod session;
mod set_command;
mod tools;
mod turn;

#[cfg(test)]
mod tests;

pub use self::attach::{attach, load_attachments};
pub(crate) use self::compress::compress_code_session;
pub use self::compress::{compress_session, maybe_compress_session};
#[cfg(test)]
pub use self::context::drain_stream;
pub use self::context::{
    AppContext, NativeToolkit, NativeTools, ReplyRenderer, abortable_run_with_spinner,
};
pub(crate) use self::conversation::ConversationQuitPlan;
#[cfg(test)]
pub(crate) use self::conversation::with_test_sessions_dir;
pub use self::conversation::{Conversation, Kind, LastMessage, ModelChoice, ModelStatus};
pub use self::delete::delete_item;
pub use self::input::Input;
pub use self::role::{Role, RoleLike};
pub use self::run::run_turn;
pub use self::set_command::update_setting;
#[cfg(test)]
pub use self::tools::eval_input_calls;
pub use self::tools::{check_invalid_streak, eval_tool_calls};
pub use self::turn::{
    ANSWER_CUT, call_chat_completions, call_chat_completions_streaming, chat_completions,
};
pub use crate::domain::conversation::dev_mode::DevMode;
#[cfg(test)]
pub use crate::domain::conversation::dev_mode::FakeDevMode;
pub use crate::domain::conversation::editor::{Delegated, Editor, Proposal, Shown, ask_editor};
pub use crate::domain::conversation::state_flags::{AssertState, StateFlags};
pub use crate::domain::conversation::system_prompt::patch_messages;
pub(crate) use crate::domain::conversation::system_prompt::patch_messages_with_date;
pub use crate::domain::conversation::usage::{Request, TokenUsage};
pub use crate::infra::storage::activity::{ChatActivityLog, take_chat_log_dir_if_enabled};
pub use crate::infra::storage::agents::{
    agent_description, has_agent, internal_agent_role, is_internal_agent_name, list_agents,
    list_user_agents,
};
pub use crate::infra::storage::attachments::Attachments;
