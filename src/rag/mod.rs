//! RAG: answering from a set of documents, searched by meaning and by keywords. `Rag`
//! is defined here; each file adds one concern.

mod data;
mod documents;
mod search;
mod serde_vectors;
mod setup;
mod splitter;
mod storage;

pub use self::setup::ask_documents;

use self::data::{DocumentId, FileId, RagData, RagDocument, RagFile};
use crate::client::Model;
use crate::config::RagContext;
use crate::utils::DocumentMetadata;

use anyhow::Result;
use bm25::SearchEngine;
use hnsw_rs::prelude::{DistCosine, Hnsw};
use indexmap::IndexMap;
use parking_lot::RwLock;

use std::fmt::Debug;

pub const TEMP_RAG_NAME: &str = "temp";

pub struct Rag {
    context: RagContext,
    name: String,
    path: String,
    embedding_model: Model,
    hnsw: Hnsw<'static, f32, DistCosine>,
    bm25: SearchEngine<DocumentId>,
    data: RagData,
    last_sources: RwLock<Option<String>>,
}

impl Rag {
    pub fn get_config(&self) -> (Option<String>, usize) {
        (self.data.reranker_model.clone(), self.data.top_k)
    }

    pub fn set_reranker_model(&mut self, reranker_model: Option<String>) -> Result<()> {
        self.data.reranker_model = reranker_model;
        self.save()?;
        Ok(())
    }

    pub fn set_top_k(&mut self, top_k: usize) -> Result<()> {
        self.data.top_k = top_k;
        self.save()?;
        Ok(())
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_temp(&self) -> bool {
        self.name == TEMP_RAG_NAME
    }
}

impl Debug for Rag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rag")
            .field("name", &self.name)
            .field("path", &self.path)
            .field("embedding_model", &self.embedding_model)
            .field("data", &self.data)
            .finish()
    }
}

impl Clone for Rag {
    fn clone(&self) -> Self {
        Self {
            context: self.context.clone(),
            name: self.name.clone(),
            path: self.path.clone(),
            embedding_model: self.embedding_model.clone(),
            hnsw: self.data.build_hnsw(),
            bm25: self.data.build_bm25(),
            data: self.data.clone(),
            last_sources: RwLock::new(None),
        }
    }
}
