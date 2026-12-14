//! The replies of Claude, as they came.
//!
//! Claude goes on from its past reasoning, which is signed: it only counts if its replies come
//! back unchanged. PenPen keeps no signature in its messages, so they are kept here, until it
//! stops. A session opened later goes on without its past reasoning, which is allowed.
use serde_json::Value;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

static REPLIES: LazyLock<Mutex<HashMap<String, Vec<Value>>>> = LazyLock::new(Default::default);

/// The ids of calls are unique. A reply without any is known by its text.
fn key(call_ids: &[&str], text: &str) -> String {
    match call_ids {
        [] => format!("text {}", text.trim()),
        ids => format!("calls {}", ids.join(" ")),
    }
}

pub fn keep(call_ids: &[&str], text: &str, content: Vec<Value>) {
    let mut replies = REPLIES.lock().unwrap();
    // The first stays when a text comes again: what was sent must not change.
    replies.entry(key(call_ids, text)).or_insert(content);
}

pub fn find(call_ids: &[&str], text: &str) -> Option<Vec<Value>> {
    REPLIES.lock().unwrap().get(&key(call_ids, text)).cloned()
}
