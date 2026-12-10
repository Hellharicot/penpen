//! An HTTP request, ready to be sent.
use indexmap::IndexMap;
use log::debug;
use reqwest::{Client as ReqwestClient, RequestBuilder};
use serde_json::Value;

pub struct RequestData {
    pub url: String,
    pub headers: IndexMap<String, String>,
    pub body: Value,
}

impl RequestData {
    pub fn new(url: String, body: Value) -> Self {
        let mut request = Self {
            url,
            headers: Default::default(),
            body,
        };
        request.header("content-type", "application/json");
        request
    }

    pub fn bearer_auth(&mut self, token: String) {
        self.header("authorization", format!("Bearer {token}"));
    }

    pub fn header(&mut self, name: &str, value: impl Into<String>) {
        self.headers.insert(name.to_string(), value.into());
    }

    pub fn into_builder(self, client: &ReqwestClient) -> RequestBuilder {
        let Self { url, headers, body } = self;
        debug!("Request {url} {body}");
        #[cfg(test)]
        let url = super::provider_traffic_tests::redirect(url);
        let mut builder = client.post(url).body(body.to_string());
        for (name, value) in headers {
            builder = builder.header(name, value);
        }
        builder
    }
}
