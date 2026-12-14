//! Linkup: https://docs.linkup.so/pages/documentation/endpoints/search/reference
use super::{Api, read_results};

use serde_json::json;

pub const API: Api = Api {
    name: "linkup",
    key_variable: "LINKUP_API_KEY",
    endpoints: &[("global", "https://api.linkup.so")],
    path: "/v1/search",
    body: |settings, query| {
        Ok(json!({
            "q": query.text,
            "maxResults": query.max_results,
            "depth": settings.linkup.depth,
            "outputType": "searchResults",
        }))
    },
    read: |reply| read_results(&reply["results"], "name", "content", "publishedAt"),
};
