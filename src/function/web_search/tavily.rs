//! Tavily: https://docs.tavily.com/documentation/api-reference/endpoint/search
use super::{Api, read_results};

use serde_json::json;

pub const API: Api = Api {
    name: "tavily",
    key_variable: "TAVILY_API_KEY",
    endpoints: &[
        ("global", "https://api.tavily.com"),
        ("eu", "https://api.eu.tavily.com"),
    ],
    path: "/search",
    body: |_, query| {
        Ok(json!({
            "query": query.text,
            "max_results": query.max_results,
            "search_depth": "basic",
        }))
    },
    read: |reply| read_results(&reply["results"], "title", "content", "published_date"),
};
