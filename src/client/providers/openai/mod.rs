//! OpenAI, Azure OpenAI and the servers compatible with OpenAI's API.

mod chat;
mod embeddings;

pub use self::chat::OpenAiFormat;
pub use self::embeddings::{CommonRerank, OpenAiEmbeddings};
