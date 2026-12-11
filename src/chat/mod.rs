mod agent;
mod context;
mod conversation;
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
    Agent, AgentConfig, AgentVariables, complete_agent_variables, harness_role,
    is_reserved_agent_name, list_agents,
};
pub use self::context::AppContext;
pub use self::conversation::{Conversation, HarnessUsage, LastMessage, TEMP_SESSION_NAME};
pub use self::input::Input;
pub use self::role::{Role, RoleLike};
pub use self::state_flags::{AssertState, StateFlags};
pub use self::system_prompt::patch_messages;
pub use self::tools::{NativeTools, eval_tool_calls};
pub use self::turn::{call_chat_completions, call_chat_completions_streaming, chat_completions};
