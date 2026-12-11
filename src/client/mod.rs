//! Talking to LLM providers: chat, embeddings and rerank, whoever the provider is.
//!
//! The rest of PenPen sees what is exported here. `providers/` holds what each
//! provider needs, `transport/` how requests and replies travel.

mod known_models;
mod message;
mod model;
mod pipeline;
#[cfg(test)]
mod provider_traffic_tests;
mod providers;
mod stream_handler;
mod tool;
mod transport;

// What the rest of PenPen uses.
pub use self::known_models::{known_chat_models, list_all_models, list_models, sync_models};
pub use self::message::{
    ImageUrl, Message, MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole,
    patch_messages,
};
pub use self::model::{Model, ModelType};
pub use self::pipeline::{
    ChatCompletionsData, ChatCompletionsOutput, Client, EmbeddingsData, EmbeddingsOutput,
    RerankData, init_client,
};
pub use self::providers::{
    OPENAI_COMPATIBLE, SetupPrompt, compatible_api_base, list_client_types, setup_prompts,
};
pub use self::stream_handler::{SseEvent, SseHandler};
pub use self::tool::{FunctionDeclaration, JsonSchema, ToolCall, ToolResult};

// Only for the modules inside `client`.
use self::known_models::list_client_names;
use self::message::extract_system_message;
use self::pipeline::RerankOutput;
