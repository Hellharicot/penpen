use crate::config::settings::{ProviderSettings, RagSettings, Settings, Shared};

/// What the RAG engine needs to embed, rerank and load documents.
#[derive(Debug, Clone, Default)]
pub struct RagContext {
    pub providers: Shared<ProviderSettings>,
    pub settings: Shared<RagSettings>,
}

impl Settings {
    pub fn rag_context(&self) -> RagContext {
        RagContext {
            providers: self.providers.clone(),
            settings: self.rag.clone(),
        }
    }
}
