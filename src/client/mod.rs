mod access_token;
mod api;
mod azure_openai;
mod bedrock;
mod claude;
mod cohere;
mod gemini;
mod macros;
mod message;
mod mistral;
mod model;
mod openai;
mod openai_compatible;
mod provider_models;
mod provider_setup;
#[cfg(test)]
mod provider_snapshots;
mod request;
mod response;
mod stream;
mod tool;
mod types;
mod vertexai;

pub use self::api::{
    Client, chat_completions_with_data, noop_embeddings, noop_prepare_embeddings,
    noop_prepare_rerank, noop_rerank,
};
pub use self::message::{
    ImageUrl, Message, MessageContent, MessageContentPart, MessageContentToolCalls, MessageRole,
    extract_system_message, patch_messages,
};
pub use self::model::{Model, ModelData, ModelType, ProviderModels};
pub use self::provider_models::{ALL_PROVIDER_MODELS, sync_models};
pub use self::provider_setup::{
    PromptAction, create_config, create_openai_compatible_client_config,
};
pub use self::request::{ApiPatch, ExtraConfig, RequestData, RequestPatch};
pub use self::response::{catch_error, json_str_from_map};
pub use self::stream::{SseEvent, SseHandler, SseMmessage, json_stream, sse_stream};
pub use self::types::{
    ChatCompletionsData, ChatCompletionsOutput, EmbeddingsData, EmbeddingsOutput, RerankData,
    RerankOutput,
};

pub use self::tool::{FunctionDeclaration, JsonSchema, ToolCall, ToolResult};

macros::register_client!(
    (openai, "openai", OpenAIConfig, OpenAIClient),
    (
        openai_compatible,
        "openai-compatible",
        OpenAICompatibleConfig,
        OpenAICompatibleClient
    ),
    (gemini, "gemini", GeminiConfig, GeminiClient),
    (claude, "claude", ClaudeConfig, ClaudeClient),
    (cohere, "cohere", CohereConfig, CohereClient),
    (
        azure_openai,
        "azure-openai",
        AzureOpenAIConfig,
        AzureOpenAIClient
    ),
    (mistral, "mistral", MistralConfig, MistralClient),
    (vertexai, "vertexai", VertexAIConfig, VertexAIClient),
    (bedrock, "bedrock", BedrockConfig, BedrockClient),
);

pub const OPENAI_COMPATIBLE_PROVIDERS: [(&str, &str); 17] = [
    ("ai21", "https://api.ai21.com/studio/v1"),
    (
        "cloudflare",
        "https://api.cloudflare.com/client/v4/accounts/{ACCOUNT_ID}/ai/v1",
    ),
    ("deepinfra", "https://api.deepinfra.com/v1/openai"),
    ("deepseek", "https://api.deepseek.com"),
    ("ernie", "https://qianfan.baidubce.com/v2"),
    ("github", "https://models.inference.ai.azure.com"),
    ("groq", "https://api.groq.com/openai/v1"),
    ("hunyuan", "https://api.hunyuan.cloud.tencent.com/v1"),
    ("minimax", "https://api.minimax.chat/v1"),
    ("moonshot", "https://api.moonshot.cn/v1"),
    ("openrouter", "https://openrouter.ai/api/v1"),
    ("perplexity", "https://api.perplexity.ai"),
    (
        "qianwen",
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
    ),
    ("xai", "https://api.x.ai/v1"),
    ("zhipuai", "https://open.bigmodel.cn/api/paas/v4"),
    // RAG-dedicated
    ("jina", "https://api.jina.ai/v1"),
    ("voyageai", "https://api.voyageai.com/v1"),
];
