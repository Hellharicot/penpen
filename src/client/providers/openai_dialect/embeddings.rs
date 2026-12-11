//! OpenAI's embeddings API.
use crate::client::providers::helpers::parse_embeddings;
use crate::client::providers::wire_format::EmbeddingsFormat;
use crate::client::{EmbeddingsData, EmbeddingsOutput, Model};

use anyhow::Result;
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
