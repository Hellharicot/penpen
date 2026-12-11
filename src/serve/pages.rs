//! The playground and arena pages.
use super::{AppResponse, Server};

use anyhow::Result;
use bytes::Bytes;
use http::Response;
use http_body_util::{BodyExt, Full};

impl Server {
    pub(super) fn playground_page(&self) -> Result<AppResponse> {
        let res = Response::builder()
            .header("Content-Type", "text/html; charset=utf-8")
            .body(Full::new(Bytes::from(PLAYGROUND_HTML)).boxed())?;
        Ok(res)
    }

    pub(super) fn arena_page(&self) -> Result<AppResponse> {
        let res = Response::builder()
            .header("Content-Type", "text/html; charset=utf-8")
            .body(Full::new(Bytes::from(ARENA_HTML)).boxed())?;
        Ok(res)
    }
}

pub(super) const PLAYGROUND_HTML: &[u8] = include_bytes!("../../assets/playground.html");

pub(super) const ARENA_HTML: &[u8] = include_bytes!("../../assets/arena.html");
