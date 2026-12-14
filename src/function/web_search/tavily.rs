//! Tavily: https://docs.tavily.com/documentation/api-reference/endpoint/search
use super::{Api, Found, read_results};

use serde_json::json;

pub const API: Api = Api {
    name: "tavily",
    key_variable: "TAVILY_API_KEY",
    endpoints: &[
        ("global", "https://api.tavily.com"),
        ("eu", "https://api.eu.tavily.com"),
    ],
    path: "/search",
    declaration: include_str!("../../../assets/search/tavily.yaml"),
    describe: |_, _| {},
    fields: &[
        ("query", "query"),
        ("max_results", "max_results"),
        ("depth", "search_depth"),
        ("topic", "topic"),
        ("time_range", "time_range"),
        ("start_date", "start_date"),
        ("end_date", "end_date"),
        ("only_dated", "filter_by_published_date"),
        ("max_age_hours", "max_age_hours"),
        ("include_domains", "include_domains"),
        ("exclude_domains", "exclude_domains"),
        ("country", "country"),
        ("language", "language"),
        ("only_language", "filter_by_language"),
        ("exact_match", "exact_match"),
        ("passages", "chunks_per_source"),
        ("answer", "include_answer"),
    ],
    complete: |_, request| {
        // It refuses or forgets these when they are alone.
        let depth = request.text("depth").unwrap_or("basic").to_string();
        let is_general = request.text("topic").is_none_or(|v| v == "general");
        if !is_general || depth.ends_with("fast") {
            request.ignore(
                "country",
                "it needs the general topic, and basic or advanced depth",
            );
        }
        if depth == "ultra-fast" {
            request.ignore("passages", "ultra-fast gives one summary");
        }
        if !request.has("language") {
            request.ignore("only_language", "it needs `language`");
        }
        let has_period = ["time_range", "start_date", "end_date"];
        let has_period = has_period.iter().any(|v| request.has(v));
        if !has_period {
            request.ignore("only_dated", "it needs a period");
        }
        if has_period {
            request
                .body
                .insert("include_published_date".into(), true.into());
        }
        if request.is_on("prefer_domains") {
            match request.has("include_domains") {
                true => request.set("include_domains_mode", json!("prefer")),
                false => request.ignore("prefer_domains", "it needs `include_domains`"),
            }
        }
        if request.is_on("full_content") {
            request.set("include_raw_content", json!("markdown"));
        }
        Ok(())
    },
    read: |reply| Found {
        answer: reply["answer"].as_str().map(|v| v.to_string()),
        results: read_results(&reply["results"], "title", "published_date", |v| {
            let whole = v["raw_content"].as_str().filter(|v| !v.is_empty());
            whole.or(v["content"].as_str()).map(|v| v.to_string())
        }),
    },
};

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
                "query": "q", "max_results": 3, "depth": "advanced", "time_range": "week",
                "only_dated": true, "include_domains": ["a.test"], "prefer_domains": true,
                "country": "france", "language": "fr", "only_language": true, "passages": 2,
                "full_content": true, "answer": "basic", "max_age_hours": 0,
            }),
        );
        assert_eq!(
            body,
            json!({
                "query": "q", "max_results": 3, "search_depth": "advanced", "time_range": "week",
                "filter_by_published_date": true, "include_published_date": true,
                "include_domains": ["a.test"], "include_domains_mode": "prefer",
                "country": "france", "language": "fr", "filter_by_language": true,
                "chunks_per_source": 2, "include_raw_content": "markdown",
                "include_answer": "basic", "max_age_hours": 0,
            })
        );
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn options_that_cannot_work_are_left_out_and_said() {
        let (body, notes) = body_of(
            &API,
            json!({
                "query": "q", "depth": "ultra-fast", "topic": "news", "country": "france",
                "passages": 2, "only_language": true, "only_dated": true, "prefer_domains": true,
            }),
        );
        assert_eq!(
            body,
            json!({
                "query": "q", "max_results": 5, "search_depth": "ultra-fast", "topic": "news",
            })
        );
        assert_eq!(notes.len(), 5, "{notes:?}");
        assert!(notes[0].starts_with("`country` was ignored: "));
    }

    #[test]
    fn whole_pages_replace_the_passages() {
        let found = (API.read)(&json!({"answer": "yes", "results": [
            {"title": "A", "url": "a", "content": "s", "raw_content": "all of it"},
            {"title": "B", "url": "b", "content": "s", "raw_content": null},
        ]}));
        let contents: Vec<_> = found.results.iter().map(|v| v.content.as_str()).collect();
        assert_eq!(contents, ["all of it", "s"]);
        assert_eq!(found.answer.as_deref(), Some("yes"));
    }
}
