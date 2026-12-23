//! Linkup: https://docs.linkup.so/pages/documentation/endpoints/search/reference
use super::api::{Api, Found, read_results};
use crate::domain::config::settings::LinkupDepth;

use serde_json::json;

const DEEP: &str = "deep";

pub const API: Api = Api {
    name: "linkup",
    key_variable: "LINKUP_API_KEY",
    endpoints: &[("global", "https://api.linkup.so")],
    path: "/v1/search",
    declaration: include_str!("../../../../assets/search/linkup.yaml"),
    describe: |settings, declaration| {
        let linkup = &settings.linkup;
        if linkup.allow_deep || linkup.depth == LinkupDepth::Deep {
            return;
        }
        // Ten times the price is for the user to decide.
        let properties = declaration.parameters.properties.as_mut();
        let Some(depth) = properties.and_then(|v| v.get_mut("depth")) else {
            return;
        };
        if let Some(values) = &mut depth.enum_value {
            values.retain(|v| v != DEEP);
        }
        if let Some(description) = &mut depth.description
            && let Some(end) = description.find(" `deep`")
        {
            description.truncate(end);
        }
    },
    fields: &[
        ("query", "q"),
        ("max_results", "maxResults"),
        ("depth", "depth"),
        ("start_date", "fromDate"),
        ("end_date", "toDate"),
        ("include_domains", "includeDomains"),
        ("exclude_domains", "excludeDomains"),
        ("max_tokens_per_result", "maxTokensPerSnippet"),
    ],
    complete: |settings, request| {
        if !request.has("depth") {
            request.set("depth", json!(settings.linkup.depth));
        }
        let output = match request.is_on("answer") {
            true => "sourcedAnswer",
            false => "searchResults",
        };
        request.set("outputType", json!(output));
        Ok(())
    },
    read: |reply| {
        // An answer comes with its sources.
        let (list, content) = match reply["sources"].is_array() {
            true => (&reply["sources"], "snippet"),
            false => (&reply["results"], "content"),
        };
        Found {
            answer: reply["answer"].as_str().map(|v| v.to_string()),
            results: read_results(list, "name", "publishedAt", |v| {
                v[content].as_str().map(|v| v.to_string())
            }),
        }
    },
};

#[cfg(test)]
mod tests {
    use super::super::search::body_of;
    use super::API;
    use crate::domain::config::settings::SearchSettings;

    use serde_json::json;

    #[test]
    fn options_are_named_as_in_the_api() {
        let (body, _) = body_of(
            &API,
            json!({
                "query": "q", "max_results": 3, "depth": "standard", "start_date": "2026-01-01",
                "end_date": "2026-02-01", "include_domains": ["a.test"],
                "exclude_domains": ["b.test"], "max_tokens_per_result": 200, "answer": true,
            }),
        );
        assert_eq!(
            body,
            json!({
                "q": "q", "maxResults": 3, "depth": "standard", "fromDate": "2026-01-01",
                "toDate": "2026-02-01", "includeDomains": ["a.test"],
                "excludeDomains": ["b.test"], "maxTokensPerSnippet": 200,
                "outputType": "sourcedAnswer",
            })
        );
    }

    #[test]
    fn the_expensive_depth_is_only_offered_if_allowed() {
        let mut settings = SearchSettings::default();
        let declared = |settings: &SearchSettings| json!(API.declaration(settings)).to_string();
        let without = declared(&settings);
        assert!(!without.contains("ten times") && without.contains("standard"));
        settings.linkup.allow_deep = true;
        assert!(declared(&settings).contains("ten times"));
    }

    #[test]
    fn an_answer_comes_with_its_sources() {
        let found = (API.read)(&json!({"answer": "yes", "sources": [
            {"name": "A", "url": "a", "snippet": "s"},
        ]}));
        assert_eq!(found.answer.as_deref(), Some("yes"));
        assert_eq!(found.results[0].content, "s");
    }
}
