//! The rerank API that Cohere introduced and many providers copied.
use crate::client::providers::wire_format::RerankFormat;
use crate::client::{Model, RerankData, RerankOutput};

use anyhow::{Context, Result};
use serde_json::{Value, json};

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
