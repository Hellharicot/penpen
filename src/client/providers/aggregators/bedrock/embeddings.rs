//! Cohere's embedding models, on Bedrock.
use crate::client::providers::helpers::{input_type, parse_embeddings};
use crate::client::providers::wire_format::EmbeddingsFormat;
use crate::client::{EmbeddingsData, EmbeddingsOutput, Model};

use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};

/// The body of Cohere's embedding models on Bedrock.
pub struct BedrockEmbeddings;

impl EmbeddingsFormat for BedrockEmbeddings {
    fn build_body(&self, data: &EmbeddingsData, _model: &Model) -> Value {
        json!({
            "texts": data.texts,
            "input_type": input_type(data),
        })
    }

    fn parse_reply(&self, reply: Value) -> Result<EmbeddingsOutput> {
        #[derive(Deserialize)]
        struct Reply {
            embeddings: EmbeddingsOutput,
        }
        let reply: Reply = parse_embeddings(reply)?;
        Ok(reply.embeddings)
    }
}
