//! Turns the request a provider built into an HTTP request.
use super::debug::show_request;
use crate::client::providers::provider::RequestData;

use log::debug;
use reqwest::{Client as ReqwestClient, RequestBuilder};

pub fn into_builder(request: RequestData, client: &ReqwestClient) -> RequestBuilder {
    show_request(&request);
    let RequestData { url, headers, body } = request;
    debug!("Request {url} {body}");
    #[cfg(test)]
    let url = crate::client::provider_traffic_tests::redirect(url);
    let mut builder = client.post(url).body(body.to_string());
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    builder
}
