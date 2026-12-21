mod activity;
mod agents;
mod attachments;
mod context;
mod conversation;
mod delegate;
mod dev_mode;
mod editor;
mod input;
mod message_display;
mod role;
pub(crate) mod session;
mod state_flags;
mod system_prompt;
mod tools;
mod turn;

#[cfg(test)]
mod tests;

pub use self::activity::{ChatActivityLog, take_chat_log_dir_if_enabled};
pub use self::agents::{
    agent_description, has_agent, internal_agent_role, is_internal_agent_name, list_agents,
    list_user_agents,
};
pub use self::attachments::Attachments;
pub use self::context::AppContext;
#[cfg(test)]
pub(crate) use self::conversation::with_test_sessions_dir;
pub use self::conversation::{
    Conversation, Kind, LastMessage, ModelChoice, ModelStatus, Request, TokenUsage,
};
pub(crate) use self::conversation::{ConversationQuitPlan, compress_code_session};
pub use self::dev_mode::DevMode;
#[cfg(test)]
pub use self::dev_mode::FakeDevMode;
pub use self::editor::{Delegated, Editor, Proposal, Shown, ask_editor};
pub use self::input::Input;
pub use self::role::{Role, RoleLike};
pub use self::state_flags::{AssertState, StateFlags};
pub use self::system_prompt::patch_messages;
pub(crate) use self::system_prompt::patch_messages_with_date;
pub use self::tools::{
    NativeToolkit, NativeTools, check_invalid_streak, eval_input_calls, eval_tool_calls,
};

pub use self::turn::{
    ANSWER_CUT, call_chat_completions, call_chat_completions_streaming, chat_completions, run_turn,
};
