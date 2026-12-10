//! Bundles of the settings handles that a lower-level module needs.
use crate::config::settings::{ProviderSettings, RagSettings, RunFlags, Settings, Shared};

/// What a provider client needs to send a request.
#[derive(Debug, Clone, Default)]
pub struct ClientContext {
    pub providers: Shared<ProviderSettings>,
    pub run: Shared<RunFlags>,
}

impl ClientContext {
    pub fn dry_run(&self) -> bool {
        self.run.read().dry_run
    }

    pub fn user_agent(&self) -> Option<String> {
        self.providers.read().user_agent.clone()
    }
}

/// What the RAG engine needs to embed, rerank and load documents.
#[derive(Debug, Clone, Default)]
pub struct RagContext {
    pub client: ClientContext,
    pub settings: Shared<RagSettings>,
}

impl Settings {
    pub fn client_context(&self) -> ClientContext {
        ClientContext {
            providers: self.providers.clone(),
            run: self.run.clone(),
        }
    }

    pub fn rag_context(&self) -> RagContext {
        RagContext {
            client: self.client_context(),
            settings: self.rag.clone(),
        }
    }
}
