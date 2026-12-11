//! Wire formats: how a request body is built and a reply is read. A format knows
//! nothing about URLs or credentials, so several providers can share one.

mod bedrock;
mod body;
mod claude;
mod cohere;
mod format;
mod gemini;
mod mistral;
mod openai;
mod openai_dialect;
mod wire;

pub use self::bedrock::{BedrockEmbeddings, BedrockFormat};
pub use self::claude::ClaudeFormat;
pub use self::cohere::{CohereEmbeddings, CohereFormat};
pub use self::format::{ChatFormat, EmbeddingsFormat, Framing, RerankFormat, StreamParser};
pub use self::gemini::{GeminiEmbeddings, GeminiFormat, VertexEmbeddings};
pub use self::mistral::MistralFormat;
pub use self::openai::{CommonRerank, OpenAiEmbeddings, OpenAiFormat};
