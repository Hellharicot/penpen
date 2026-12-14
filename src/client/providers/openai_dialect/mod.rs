//! OpenAI's API, which many providers speak in full or in part: its chat format and
//! embeddings, and the pieces other formats build on.

mod chat;
mod embeddings;
mod models;
mod shared;

pub use self::chat::OpenAiFormat;
pub use self::embeddings::OpenAiEmbeddings;
pub use self::models::{MODELS, guess_model};
pub use self::shared::{
    DeltaToolCall, INCLUDE_USAGE, ReplyToolCall, RequestToolCall, Stop, StreamOptions, Tool,
    ToolCallDeltas, Usage, batch_size, read_tool_calls, text, tools,
};
