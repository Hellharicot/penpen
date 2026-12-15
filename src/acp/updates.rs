//! What a turn shows and asks, as ACP says it.
//!
//! Clients approve some requests by themselves, from their `kind` and `rawInput`. So both are
//! made here, and never copied from what the model gave: an edit with a `command` would pass
//! for that command.
use crate::acp::connection::Connection;
use crate::chat::{Editor, Proposal, Shown};
use crate::client::ToolCall;
use crate::utils::AbortSignal;

use parking_lot::Mutex;
use serde_json::{Value, json};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug)]
pub struct Updates {
    connection: Arc<Connection>,
    session_id: String,
    root: PathBuf,
    last_call: AtomicU64,
    /// The calls that run, a delegated one after the one that delegates.
    running: Mutex<Vec<(String, &'static str)>>,
    /// The answer since the last tool call, to keep if the turn is cancelled.
    answer: Mutex<String>,
    is_cut: AtomicBool,
}

impl Updates {
    pub fn new(connection: Arc<Connection>, session_id: String, root: PathBuf) -> Self {
        Self {
            connection,
            session_id,
            root,
            last_call: Default::default(),
            running: Default::default(),
            answer: Default::default(),
            is_cut: Default::default(),
        }
    }

    pub fn start_turn(&self) {
        self.running.lock().clear();
        self.answer.lock().clear();
        self.is_cut.store(false, Ordering::Relaxed);
    }

    pub fn answer(&self) -> String {
        self.answer.lock().clone()
    }

    pub fn is_cut(&self) -> bool {
        self.is_cut.load(Ordering::Relaxed)
    }

    /// A turn that stopped leaves no call as if it still ran.
    pub fn end_turn(&self) {
        let running = std::mem::take(&mut *self.running.lock());
        for (id, _) in running {
            self.update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": id,
                "status": "failed",
            }));
        }
    }

    pub fn update(&self, update: Value) {
        let params = json!({"sessionId": self.session_id, "update": update});
        self.connection.notify("session/update", params);
    }

    fn chunk(&self, kind: &str, text: &str) {
        self.update(json!({
            "sessionUpdate": kind,
            "content": {"type": "text", "text": text},
        }));
    }

    fn started(&self, call: &ToolCall) {
        let id = format!(
            "call-{}",
            self.last_call.fetch_add(1, Ordering::Relaxed) + 1
        );
        let kind = kind_of(&call.name);
        let text = |name: &str| call.arguments[name].as_str().unwrap_or_default();
        let path = [text("path"), text("file"), text("from")]
            .into_iter()
            .find(|v| !v.is_empty())
            .map(|v| shown_path(&self.root.join(v)));
        let (title, input) = match (call.name.as_str(), &path) {
            ("run_read" | "run_oracle" | "run_write", _) => {
                let command = text("command");
                let cwd = shown_path(&self.root);
                (
                    format!("`{command}`"),
                    json!({"command": command, "cwd": cwd}),
                )
            }
            (name, Some(path)) => (format!("{name} {path}"), json!({"path": path})),
            (name, None) => {
                let detail = ["query", "url", "symbol", "agent", "name"]
                    .into_iter()
                    .map(text)
                    .find(|v| !v.is_empty())
                    .unwrap_or_default();
                let title = format!("{name} {detail}").trim_end().to_string();
                (title, json!({"arguments": call.arguments}))
            }
        };
        let mut update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": id,
            "title": visible(&title),
            "kind": kind,
            "status": "in_progress",
            "rawInput": input,
        });
        if let Some(path) = path {
            update["locations"] = json!([{"path": path}]);
        }
        self.running.lock().push((id, kind));
        self.answer.lock().clear();
        self.update(update);
    }

    fn ended(&self, output: &Value) {
        let Some((id, kind)) = self.running.lock().pop() else {
            return;
        };
        let has_failed = output.get("error").is_some();
        let mut update = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "status": if has_failed { "failed" } else { "completed" },
        });
        // Content replaces what was there: the diff of an edit stays.
        if has_failed || !matches!(kind, "edit" | "delete" | "move") {
            let text = ["error", "output", "answer", "content"]
                .into_iter()
                .find_map(|v| output.get(v)?.as_str().map(String::from))
                .unwrap_or_else(|| output.as_str().map_or(output.to_string(), String::from));
            update["content"] = text_content(&visible(&text));
        }
        self.update(update);
    }

    /// The tool call to accept.
    fn describe(&self, id: &str, proposal: Proposal) -> Value {
        match proposal {
            Proposal::Edit {
                path,
                before,
                after,
                risk,
            } => {
                let kind = match (&after, &risk) {
                    (_, Some(_)) => "other",
                    (None, None) => "delete",
                    (Some(_), None) => "edit",
                };
                let path = shown_path(&path);
                let mut title = format!("Change {path}");
                let mut content = vec![json!({
                    "type": "diff",
                    "path": path,
                    "oldText": before,
                    "newText": after.unwrap_or_default(),
                })];
                if let Some(risk) = risk {
                    title += &format!(" ({risk})");
                    content.push(json!({
                        "type": "content",
                        "content": {"type": "text", "text": visible(&risk)},
                    }));
                }
                json!({
                    "toolCallId": id,
                    "title": visible(&title),
                    "kind": kind,
                    "status": "pending",
                    "content": content,
                    "locations": [{"path": path}],
                    "rawInput": {"path": path},
                })
            }
            Proposal::Change { details, risk } => {
                let kind = if risk.is_some() { "other" } else { "edit" };
                let title = match risk {
                    Some(risk) => format!("{details}\n\n{risk}"),
                    None => details,
                };
                let title = visible(&title);
                json!({
                    "toolCallId": id,
                    "title": title,
                    "kind": kind,
                    "status": "pending",
                    "content": text_content(&title),
                    // Without a location, which clients show in place of the title.
                    "locations": [],
                    "rawInput": {"change": title},
                })
            }
            Proposal::Command { line, cwd, reason } => {
                let cwd = shown_path(&cwd);
                let line = visible(&line);
                let about = format!("{line}\n\nIn {cwd}. Not automatic: {reason}.");
                json!({
                    "toolCallId": id,
                    "title": format!("`{line}`"),
                    "kind": "execute",
                    "status": "pending",
                    "content": text_content(&visible(&about)),
                    "locations": [],
                    "rawInput": {"command": line, "cwd": cwd},
                })
            }
            Proposal::Tool { name, arguments } => {
                let title = visible(&format!("{name} {arguments}"));
                json!({
                    "toolCallId": id,
                    "title": title,
                    "kind": "other",
                    "status": "pending",
                    "content": text_content(&title),
                    "locations": [],
                    "rawInput": {"tool": name, "arguments": arguments},
                })
            }
        }
    }
}

#[async_trait::async_trait]
impl Editor for Updates {
    fn show(&self, shown: Shown<'_>) {
        match shown {
            Shown::Text(text) => {
                self.answer.lock().push_str(text);
                self.chunk("agent_message_chunk", text);
            }
            Shown::Thought(text) => self.chunk("agent_thought_chunk", text),
            Shown::Cut => self.is_cut.store(true, Ordering::Relaxed),
            Shown::ToolStarted(call) => self.started(call),
            Shown::ToolEnded(output) => self.ended(output),
        }
    }

    async fn approve(&self, proposal: Proposal, abort_signal: &AbortSignal) -> bool {
        let Some(id) = self.running.lock().last().map(|v| v.0.clone()) else {
            return false;
        };
        let params = json!({
            "sessionId": self.session_id,
            "toolCall": self.describe(&id, proposal),
            // Never `allow_always`: the rules are the client's.
            "options": [
                {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                {"optionId": "reject", "name": "Reject", "kind": "reject_once"},
            ],
        });
        let answer = self
            .connection
            .ask("session/request_permission", params, abort_signal)
            .await;
        let is_allowed = answer.is_some_and(|v| {
            v["outcome"]["outcome"] == "selected" && v["outcome"]["optionId"] == "allow"
        });
        if is_allowed {
            self.update(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": id,
                "status": "in_progress",
            }));
        }
        is_allowed
    }
}

fn kind_of(tool: &str) -> &'static str {
    match tool {
        "run_read" | "outline_file" => "read",
        "find_symbol" | "find_references" | "trace_calls" | "web_search" => "search",
        "web_fetch" => "fetch",
        "run_oracle" | "run_write" => "execute",
        "edit_file" | "write_file" | "rename_symbol" => "edit",
        "delete_file" => "delete",
        "move_file" => "move",
        "delegate" => "think",
        _ => "other",
    }
}

fn text_content(text: &str) -> Value {
    json!([{"type": "content", "content": {"type": "text", "text": text}}])
}

/// What could hide a part of what is accepted is shown as a mark.
fn visible(text: &str) -> String {
    let is_hidden = |c: char| {
        c.is_control() && c != '\n' && c != '\t'
            || matches!(
                c,
                '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
            )
            || matches!(c, '\u{2066}'..='\u{2069}' | '\u{feff}')
    };
    text.chars()
        .map(|c| if is_hidden(c) { '\u{fffd}' } else { c })
        .collect()
}

/// Without the prefix that `canonicalize` adds on Windows, which clients do not know.
fn shown_path(path: &Path) -> String {
    let path = path.display().to_string();
    match path.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC") => plain.to_string(),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::Updates;
    use crate::acp::connection::Connection;
    use crate::chat::Proposal;

    use std::sync::Arc;

    #[test]
    fn what_clients_approve_from_is_never_the_word_of_the_model() {
        let path = std::env::temp_dir().join(format!("penpen-updates-{}", std::process::id()));
        let connection = Arc::new(Connection::new(std::fs::File::create(&path).unwrap()));
        let updates = Updates::new(connection, "s".into(), std::env::temp_dir());
        let described = |approval| updates.describe("call-1", approval);

        let edit = |risk: Option<&str>| Proposal::Edit {
            path: "a".into(),
            before: None,
            after: Some("text".into()),
            risk: risk.map(String::from),
        };
        assert_eq!(described(edit(None))["kind"], "edit");
        assert_eq!(described(edit(Some("a dotfile")))["kind"], "other");

        let tool = described(Proposal::Tool {
            name: "deploy".into(),
            arguments: serde_json::json!({"command": "ls"}),
        });
        assert_eq!(tool["kind"], "other");
        assert!(tool["rawInput"].get("command").is_none());

        let command = described(Proposal::Command {
            line: "ls \u{202e}x".into(),
            cwd: "/".into(),
            reason: "not listed".into(),
        });
        assert_eq!(command["rawInput"]["command"], "ls \u{fffd}x");
        std::fs::remove_file(path).unwrap();
    }
}
