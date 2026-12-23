mod activity;
mod activity_log;
mod agents;
mod attach;
mod attachments;
mod compress;
mod context;
mod conversation;
mod delegate;
mod delegate_spec;
mod delete;
mod dev_mode;
mod editor;
mod input;
mod input_data;
mod message_display;
mod role;
mod run;
pub(crate) mod session;
mod set_command;
mod state_flags;
mod system_prompt;
mod tools;
mod turn;
mod usage;

#[cfg(test)]
mod tests;

pub use self::activity::{ChatActivityLog, take_chat_log_dir_if_enabled};
pub use self::agents::{
    agent_description, has_agent, internal_agent_role, is_internal_agent_name, list_agents,
    list_user_agents,
};
pub use self::attach::{attach, load_attachments};
pub use self::attachments::Attachments;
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
pub use self::dev_mode::DevMode;
#[cfg(test)]
pub use self::dev_mode::FakeDevMode;
pub use self::editor::{Delegated, Editor, Proposal, Shown, ask_editor};
pub use self::input::Input;
pub use self::role::{Role, RoleLike};
pub use self::run::run_turn;
pub use self::set_command::update_setting;
pub use self::state_flags::{AssertState, StateFlags};
pub use self::system_prompt::patch_messages;
pub(crate) use self::system_prompt::patch_messages_with_date;
#[cfg(test)]
pub use self::tools::eval_input_calls;
pub use self::tools::{check_invalid_streak, eval_tool_calls};
pub use self::turn::{
    ANSWER_CUT, call_chat_completions, call_chat_completions_streaming, chat_completions,
};
pub use self::usage::{Request, TokenUsage};
