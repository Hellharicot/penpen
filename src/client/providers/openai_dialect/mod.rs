//! OpenAI's API, which many providers speak in full or in part: its chat format and
//! embeddings, and the pieces other formats build on.

mod chat;
mod embeddings;
mod shared;

pub use self::chat::OpenAiFormat;
pub use self::embeddings::OpenAiEmbeddings;
pub use self::shared::{
    DeltaToolCall, INCLUDE_USAGE, ReplyToolCall, RequestMessage, RequestToolCall, Stop,
    StreamOptions, Tool, ToolCallDeltas, Usage, batch_size, build_messages, read_tool_calls, text,
    tools,
};
