//! JSON-RPC 2.0 with the client, one message per line.
use crate::utils::{AbortSignal, wait_abort_signal};

use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const NOT_FOUND: i64 = -32002;

/// What a request is answered when it fails.
#[derive(Debug)]
pub struct Failure {
    pub code: i64,
    pub message: String,
}

impl Failure {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        let message = message.into();
        Self { code, message }
    }

    pub fn params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }
}

impl From<anyhow::Error> for Failure {
    /// With its causes, which say what to do.
    fn from(err: anyhow::Error) -> Self {
        Self::new(INTERNAL_ERROR, format!("{err:#}"))
    }
}

#[derive(Debug)]
pub struct Connection {
    output: Mutex<File>,
    /// What PenPen asked, until the client answers.
    asked: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    last_id: AtomicU64,
}

impl Connection {
    pub fn new(output: File) -> Self {
        Self {
            output: Mutex::new(output),
            asked: Default::default(),
            last_id: Default::default(),
        }
    }

    fn send(&self, message: &Value) {
        let line = format!("{message}\n");
        // A client that is gone also closes the input, which ends PenPen.
        if let Err(err) = self.output.lock().write_all(line.as_bytes()) {
            log::warn!("Unable to write to the client: {err}");
        }
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn respond(&self, id: &Value, result: Result<Value, Failure>) {
        self.send(&match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(Failure { code, message }) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": code, "message": message},
            }),
        });
    }

    /// `None` when the client fails to answer, or when the turn stops first.
    pub async fn ask(&self, method: &str, params: Value, signal: &AbortSignal) -> Option<Value> {
        let id = self.last_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (sender, answer) = oneshot::channel();
        self.asked.lock().insert(id, sender);
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let answer = tokio::select! {
            answer = answer => answer.ok(),
            _ = wait_abort_signal(signal) => None,
        };
        self.asked.lock().remove(&id);
        answer?.get("result").cloned()
    }

    pub fn answered(&self, message: Value) {
        let id = message["id"].as_u64();
        let sender = id.and_then(|id| self.asked.lock().remove(&id));
        if let Some(sender) = sender {
            // It may have stopped waiting.
            let _ = sender.send(message);
        }
    }
}
