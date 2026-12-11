//! Cohere's embeddings API.
use crate::client::providers::helpers::{input_type, parse_embeddings};
use crate::client::providers::wire_format::EmbeddingsFormat;
use crate::client::{EmbeddingsData, EmbeddingsOutput, Model};

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct CohereEmbeddings;

impl EmbeddingsFormat for CohereEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, model: &Model) -> Value {
        json!({
            "model": model.real_name(),
            "texts": data.texts,
            "input_type": input_type(data),
            "embedding_types": ["float"],
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            embeddings: Vectors,
        }
        #[derive(Deserialize)]
        struct Vectors {
            float: EmbeddingsOutput,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.embeddings.float)
    }
}
