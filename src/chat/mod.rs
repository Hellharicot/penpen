mod agent;
mod attachments;
mod context;
mod conversation;
mod delegate;
mod dev_mode;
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

pub use self::agent::{
    Agent, AgentConfig, AgentVariables, agent_description, complete_agent_variables,
    internal_agent_role, is_internal_agent_name, list_agents,
};
pub use self::attachments::Attachments;
pub use self::context::AppContext;
pub use self::conversation::{
    Conversation, Kind, LastMessage, ModelChoice, ModelStatus, Request, TEMP_SESSION_NAME,
    TokenUsage,
};
pub use self::dev_mode::DevMode;
#[cfg(test)]
pub use self::dev_mode::FakeDevMode;
pub use self::input::Input;
pub use self::role::{Role, RoleLike};
pub use self::state_flags::{AssertState, StateFlags};
pub use self::system_prompt::patch_messages;
pub use self::tools::{
    NativeToolkit, NativeTools, check_invalid_streak, eval_input_calls, eval_tool_calls,
};

pub use self::turn::{
    ANSWER_CUT, call_chat_completions, call_chat_completions_streaming, chat_completions,
};
