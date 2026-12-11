//! OpenAI's embeddings API, and the rerank API that Cohere introduced and most
//! providers copied.
use crate::client::providers::helpers::parse_embeddings;
use crate::client::providers::wire_format::{EmbeddingsFormat, RerankFormat};
use crate::client::{EmbeddingsData, EmbeddingsOutput, Model, RerankData, RerankOutput};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};

pub struct OpenAiEmbeddings;

impl EmbeddingsFormat for OpenAiEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, model: &Model) -> Value {
        json!({
            "input": data.texts,
            "model": model.real_name()
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            data: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            embedding: Vec<f32>,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.data.into_iter().map(|v| v.embedding).collect())
    }
}

/// The rerank API that Cohere introduced and most providers copied.
pub struct CommonRerank;

impl RerankFormat for CommonRerank {
    fn build_body(&self, data: &RerankData, model: &Model) -> Value {
        let mut body = json!({
            "model": model.real_name(),
            "query": data.query,
            "documents": data.documents,
        });
        let limit = match model.client_name().starts_with("voyageai") {
            true => "top_k",
            false => "top_n",
        };
        body[limit] = data.top_n.into();
        body
    }

    fn parse_reply(&self, mut reply: Value) -> Result<RerankOutput> {
        let field = match reply["results"].is_null() {
            true => "data",
            false => "results",
        };
        serde_json::from_value(reply[field].take()).context("Invalid rerank data")
    }
}
