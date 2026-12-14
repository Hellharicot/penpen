//! `openai-compatible`: any server that speaks OpenAI's API. The known ones can be
//! named directly as a `type`.
use crate::client::providers::openai_dialect::{MODELS, OpenAiFormat};
use crate::client::providers::provider::{ApiKeyProvider, KnownHost};

pub const KIND: &str = "openai-compatible";

pub const OPENAI_COMPATIBLE: ApiKeyProvider = ApiKeyProvider {
    key_required: false,
    models: Some(&MODELS),
    setup_prompts: &[],
    known_hosts: HOSTS,
    ..ApiKeyProvider::new(
        KIND,
        &OpenAiFormat {
            stream_usage: false,
        },
    )
};

/// Servers known to speak OpenAI's API. Their names also work as a `type`.
pub const HOSTS: &[KnownHost] = &[
    KnownHost::new("ai21", "https://api.ai21.com/studio/v1"),
    KnownHost::new(
        "cloudflare",
        "https://api.cloudflare.com/client/v4/accounts/{ACCOUNT_ID}/ai/v1",
    ),
    KnownHost::new("deepinfra", "https://api.deepinfra.com/v1/openai"),
    KnownHost::new("deepseek", "https://api.deepseek.com"),
    KnownHost::new("ernie", "https://qianfan.baidubce.com/v2"),
    KnownHost::new("github", "https://models.inference.ai.azure.com"),
    KnownHost::new("groq", "https://api.groq.com/openai/v1"),
    KnownHost::new("hunyuan", "https://api.hunyuan.cloud.tencent.com/v1"),
    KnownHost::new("minimax", "https://api.minimax.chat/v1"),
    KnownHost::new("moonshot", "https://api.moonshot.cn/v1"),
    KnownHost {
        // For business plans.
        endpoints: &[("eu", "https://eu.openrouter.ai/api/v1")],
        ..KnownHost::new("openrouter", "https://openrouter.ai/api/v1")
    },
    KnownHost::new("perplexity", "https://api.perplexity.ai"),
    KnownHost::new(
        "qianwen",
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
    ),
    KnownHost::new("xai", "https://api.x.ai/v1"),
    KnownHost::new("zhipuai", "https://open.bigmodel.cn/api/paas/v4"),
];

/// The `api_base` of a known server.
pub fn known_host(name: &str) -> Option<&'static str> {
    let host = HOSTS.iter().find(|v| v.name == name);
    host.map(|v| v.api_base)
}
