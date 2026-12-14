//! The replies of a provider, as they came.
//!
//! Some models go on from their past reasoning, which is signed or encrypted: it only counts if
//! their replies come back unchanged. PenPen keeps none of that in its messages, so the replies
//! are kept here, until it stops. A session opened later goes on without its past reasoning,
//! which is allowed.
use serde_json::Value;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Each provider has its own.
pub struct Received(LazyLock<Mutex<HashMap<String, Vec<Value>>>>);

impl Received {
    pub const fn new() -> Self {
        Self(LazyLock::new(Default::default))
    }

    pub fn keep(&self, call_ids: &[&str], text: &str, content: Vec<Value>) {
        let mut replies = self.0.lock().unwrap();
        // The first stays when a text comes again: what was sent must not change.
        replies.entry(key(call_ids, text)).or_insert(content);
    }

    pub fn find(&self, call_ids: &[&str], text: &str) -> Option<Vec<Value>> {
        let replies = self.0.lock().unwrap();
        replies.get(&key(call_ids, text)).cloned()
    }
}

/// The ids of calls are unique. A reply without any is known by its text.
fn key(call_ids: &[&str], text: &str) -> String {
    match call_ids {
        [] => format!("text {}", text.trim()),
        ids => format!("calls {}", ids.join(" ")),
    }
}
