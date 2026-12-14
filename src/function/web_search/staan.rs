//! Staan, by Qwant and Ecosia: https://docs.staan.ai/docs/web-search
use super::{Api, Found, read_results};

use anyhow::bail;
use serde_json::{Value, json};

const MAX_QUERY_CHARS: usize = 400;

/// It always gives 10 results.
pub const API: Api = Api {
    name: "staan",
    key_variable: "STAAN_API_KEY",
    endpoints: &[("global", "https://api.staan.ai")],
    path: "/v2/search/web",
    declaration: include_str!("../../../assets/search/staan.yaml"),
    describe: |_, _| {},
    fields: &[
        ("query", "q"),
        ("offset", "offset"),
        ("market", "market"),
        ("include_domains", "include_domains"),
        ("exclude_domains", "exclude_domains"),
        ("passages", "max_snippets"),
    ],
    complete: |settings, request| {
        let length = request.text("query").unwrap_or_default().chars().count();
        if length > MAX_QUERY_CHARS {
            bail!(
                "The query has {length} characters, and staan takes {MAX_QUERY_CHARS}: shorten it"
            );
        }
        if request.has("include_domains") {
            request.ignore("exclude_domains", "it cannot be with `include_domains`");
        }
        if !request.has("market") {
            request.set("market", json!(settings.staan.market));
        }
        if request.has("passages") {
            request.set("extra_snippets", json!(true));
        }
        if request.is_on("full_content") {
            request.set("full_content", json!("markdown"));
        }
        Ok(())
    },
    read: |reply| Found {
        answer: None,
        results: read_results(&reply["web"]["results"], "title", "published_date", |v| {
            let whole = v["full_content"]["text"].as_str().map(|v| v.to_string());
            whole
                .or_else(|| passages(v))
                .or(v["snippet"].as_str().map(|v| v.to_string()))
        }),
    },
};

fn passages(result: &Value) -> Option<String> {
    let chunks = result["extra_snippets"].as_array()?;
    let chunks: Vec<_> = chunks.iter().filter_map(|v| v["chunk"].as_str()).collect();
    (!chunks.is_empty()).then(|| chunks.join("\n[...]\n"))
}

#[cfg(test)]
mod tests {
    use super::API;
    use crate::function::web_search::tests::body_of;

    use serde_json::json;

    #[test]
    fn options_are_named_as_in_the_api() {
        let (body, notes) = body_of(
            &API,
            json!({
                "query": "q", "offset": 10, "market": "fr-fr", "include_domains": ["a.test"],
                "exclude_domains": ["b.test"], "passages": 4, "full_content": true,
            }),
        );
        assert_eq!(
            body,
            json!({
                "q": "q", "offset": 10, "market": "fr-fr", "include_domains": ["a.test"],
                "extra_snippets": true, "max_snippets": 4, "full_content": "markdown",
            })
        );
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn what_was_read_of_the_pages_replaces_the_excerpts() {
        let found = (API.read)(&json!({"web": {"results": [
            {"title": "A", "url": "a", "snippet": "s", "extra_snippets": [
                {"chunk": "one", "score": 0.9}, {"chunk": "two", "score": 0.5},
            ]},
            {"title": "B", "url": "b", "snippet": "s", "full_content": {"text": "all of it"}},
            {"title": "C", "url": "c", "snippet": "s", "extra_snippets": []},
        ]}}));
        let contents: Vec<_> = found.results.iter().map(|v| v.content.as_str()).collect();
        assert_eq!(contents, ["one\n[...]\ntwo", "all of it", "s"]);
    }
}
