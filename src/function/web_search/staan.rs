//! Staan, by Qwant and Ecosia: https://docs.staan.ai/docs/web-search, and
//! https://docs.staan.ai/docs/web-for-ai for `passages` and `full_content`.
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
            let mut sites = vec![];
            for entry in request.list("include_domains") {
                let asked = site(&entry);
                let searched = searchable(&asked);
                if searched != asked {
                    request.notes.push(format!(
                        "staan cannot filter on `{asked}`, so all of `{searched}` was searched"
                    ));
                }
                sites.push(searched);
            }
            request.set("include_domains", json!(sites));
        }
        if request.has("exclude_domains") {
            // Never shortened: that would exclude more than was asked.
            let excluded = request.list("exclude_domains");
            let sites: Vec<_> = excluded.iter().map(|v| site(v)).collect();
            request.set("exclude_domains", json!(sites));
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
            // Empty when the page could not be read.
            let whole = v["full_content"]["text"].as_str();
            let whole = whole
                .filter(|v| !v.trim().is_empty())
                .map(|v| v.to_string());
            whole
                .or_else(|| passages(v))
                .or(v["snippet"].as_str().map(|v| v.to_string()))
        }),
    },
};

/// As Staan takes it, which refuses capitals, `www.`, a protocol and wildcards.
fn site(entry: &str) -> String {
    let entry = entry.trim().to_lowercase();
    let entry = entry.split_once("://").map_or(entry.as_str(), |(_, v)| v);
    let entry = entry.trim_start_matches("*.").trim_start_matches("www.");
    entry.trim_end_matches('/').to_string()
}

/// Its paths only have letters, digits, `-` and `_`: until the first part that has more.
fn searchable(site: &str) -> String {
    let is_plain = |part: &str| {
        part.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    let mut parts = site.split('/');
    let mut kept = vec![parts.next().unwrap_or_default()];
    kept.extend(parts.take_while(|v| is_plain(v)));
    kept.join("/")
}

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
    fn sites_are_written_as_staan_takes_them() {
        let (body, notes) = body_of(
            &API,
            json!({"query": "q", "include_domains": [
                "https://www.Docs.rs/", "*.rust-lang.org", "github.com/Tokio-rs",
                "docs.rs/tokio/1.40.0",
            ]}),
        );
        let expected = json!([
            "docs.rs",
            "rust-lang.org",
            "github.com/tokio-rs",
            "docs.rs/tokio"
        ]);
        assert_eq!(body["include_domains"], expected);
        assert_eq!(
            notes.len(),
            1,
            "only what was searched more widely: {notes:?}"
        );

        let excluded = json!({"query": "q", "exclude_domains": ["WWW.x.com", "github.com/a.js"]});
        let (body, notes) = body_of(&API, excluded);
        assert_eq!(body["exclude_domains"], json!(["x.com", "github.com/a.js"]));
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn a_page_that_could_not_be_read_keeps_what_there_is() {
        let unread = json!({"text": "", "format": "markdown", "length": 0});
        let found = (API.read)(&json!({"web": {"results": [
            {"title": "A", "url": "a", "snippet": "excerpt", "full_content": unread},
            {"title": "B", "url": "b", "snippet": "excerpt", "full_content": unread,
             "extra_snippets": [{"chunk": "passage", "score": 0.4}]},
        ]}}));
        let contents: Vec<_> = found.results.iter().map(|v| v.content.as_str()).collect();
        assert_eq!(contents, ["excerpt", "passage"]);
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
