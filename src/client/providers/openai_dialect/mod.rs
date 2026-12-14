//! OpenAI's API, which many providers speak in full or in part: its chat format, and the pieces
//! other formats build on.

mod chat;
mod models;
mod shared;

pub use self::chat::OpenAiFormat;
pub use self::models::{MODELS, can_chat, guess_model};
pub use self::shared::{
    DeltaToolCall, INCLUDE_USAGE, ReplyToolCall, RequestToolCall, Stop, StreamOptions, Tool,
    ToolCallDeltas, Usage, batch_size, read_tool_calls, text, tools,
};
