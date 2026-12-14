//! Staan, by Qwant and Ecosia: https://docs.staan.ai/docs/web-search
use super::{Api, read_results};

use anyhow::bail;
use serde_json::json;

const MAX_QUERY_CHARS: usize = 400;

/// It always gives 10 results.
pub const API: Api = Api {
    name: "staan",
    key_variable: "STAAN_API_KEY",
    endpoints: &[("global", "https://api.staan.ai")],
    path: "/v2/search/web",
    body: |settings, query| {
        let length = query.text.chars().count();
        if length > MAX_QUERY_CHARS {
            bail!(
                "The query has {length} characters, and staan takes {MAX_QUERY_CHARS}: shorten it"
            );
        }
        Ok(json!({"q": query.text, "market": settings.staan.market}))
    },
    read: |reply| {
        read_results(
            &reply["web"]["results"],
            "title",
            "snippet",
            "published_date",
        )
    },
};
