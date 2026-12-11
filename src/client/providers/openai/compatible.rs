//! `openai-compatible`: any server that speaks OpenAI's API. The known ones can be
//! named directly as a `type`.
use super::{CommonRerank, OpenAiEmbeddings, OpenAiFormat};
use crate::client::providers::provider::ApiKeyProvider;

pub const KIND: &str = "openai-compatible";

pub const OPENAI_COMPATIBLE: ApiKeyProvider = ApiKeyProvider {
    key_required: false,
    embeddings: Some((&OpenAiEmbeddings, "/embeddings")),
    rerank: Some((&CommonRerank, "/rerank")),
    setup_prompts: &[],
    known_hosts: &HOSTS,
    ..ApiKeyProvider::new(
        KIND,
        &OpenAiFormat {
            stream_usage: false,
        },
    )
};

/// Known hosts for `openai-compatible`. Their names also work as a `type`.
pub const HOSTS: [(&str, &str); 17] = [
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

/// The `api_base` of a known server.
pub fn known_host(name: &str) -> Option<&'static str> {
    let host = HOSTS.iter().find(|(v, _)| *v == name);
    host.map(|(_, api_base)| *api_base)
}
