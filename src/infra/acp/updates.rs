//! What a turn shows and asks, as ACP says it.
//!
//! Clients approve some requests by themselves, from their `kind` and `rawInput`. So both are
//! made here, and never copied from what the model gave: an edit with a `command` would pass
//! for that command. For their rules, a request has the `name` of its tool, and a change has
//! all its files in `rawInput.paths`.
use super::connection::Connection;
use crate::base::AbortSignal;
use crate::domain::client::ToolCall;
use crate::domain::conversation::editor::{Editor, Proposal, Shown};

use parking_lot::Mutex;
use serde_json::{Value, json};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug)]
pub struct Updates {
    connection: Arc<Connection>,
    session_id: String,
    /// As the client gave it.
    root: PathBuf,
    /// As the tools see it, which differs when a link leads to the project.
    real_root: PathBuf,
    last_call: AtomicU64,
    /// The calls that run, a delegated one after the one that delegates.
    running: Mutex<Vec<Call>>,
    /// The answer since the last tool call, to keep if the turn is cancelled.
    answer: Mutex<String>,
    is_cut: AtomicBool,
}

#[derive(Debug, Clone)]
struct Call {
    id: String,
    name: String,
    kind: &'static str,
}

impl Updates {
    pub fn new(connection: Arc<Connection>, session_id: String, root: PathBuf) -> Self {
        Self {
            connection,
            session_id,
            real_root: root.canonicalize().unwrap_or_else(|_| root.clone()),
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
        for Call { id, .. } in running {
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
            "name": call.name,
            "title": visible(&title),
            "kind": kind,
            "status": "in_progress",
            "rawInput": input,
        });
        if let Some(path) = path {
            update["locations"] = json!([{"path": path}]);
        }
        self.running.lock().push(Call {
            id,
            name: call.name.clone(),
            kind,
        });
        self.answer.lock().clear();
        self.update(update);
    }

    fn ended(&self, output: &Value) {
        let Some(Call { id, kind, .. }) = self.running.lock().pop() else {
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

    /// In the folder that the client gave, so that its rules match.
    fn client_path(&self, path: &Path) -> String {
        match path.strip_prefix(&self.real_root) {
            Ok(below) => shown_path(&self.root.join(below)),
            Err(_) => shown_path(path),
        }
    }

    /// The tool call to accept.
    fn describe(&self, call: &Call, proposal: Proposal) -> Value {
        let id = &call.id;
        let mut described = match proposal {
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
                let path = self.client_path(&path);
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
                    "rawInput": {"path": path, "paths": [path]},
                })
            }
            Proposal::Move { from, to, risk } => {
                let kind = if risk.is_some() { "other" } else { "move" };
                let (from, to) = (self.client_path(&from), self.client_path(&to));
                let title = with_risk(format!("Move {from} to {to}"), risk);
                json!({
                    "toolCallId": id,
                    "title": title,
                    "kind": kind,
                    "status": "pending",
                    "content": text_content(&title),
                    // Some clients show the first one in place of the title, which has both.
                    "locations": [],
                    "rawInput": {"from": from, "to": to, "paths": [from, to]},
                })
            }
            Proposal::Change {
                details,
                paths,
                risk,
            } => {
                let kind = if risk.is_some() { "other" } else { "edit" };
                let paths: Vec<String> = paths.iter().map(|v| self.client_path(v)).collect();
                let title = with_risk(details, risk);
                json!({
                    "toolCallId": id,
                    "title": title,
                    "kind": kind,
                    "status": "pending",
                    "content": text_content(&title),
                    // As for a move.
                    "locations": [],
                    "rawInput": {"change": title, "paths": paths},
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
        };
        described["name"] = call.name.as_str().into();
        described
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
        let Some(call) = self.running.lock().last().cloned() else {
            return false;
        };
        let params = json!({
            "sessionId": self.session_id,
            "toolCall": self.describe(&call, proposal),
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
                "toolCallId": call.id,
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

fn with_risk(text: String, risk: Option<String>) -> String {
    visible(&match risk {
        Some(risk) => format!("{text}\n\n{risk}"),
        None => text,
    })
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
    use super::super::connection::Connection;
    use super::{Call, Updates};
    use crate::domain::conversation::editor::Proposal;

    use std::sync::Arc;

    #[test]
    fn what_clients_approve_from_is_never_the_word_of_the_model() {
        let path = std::env::temp_dir().join(format!("penpen-updates-{}", std::process::id()));
        let connection = Arc::new(Connection::new(std::fs::File::create(&path).unwrap()));
        let updates = Updates::new(connection, "s".into(), std::env::temp_dir());
        let call = Call {
            id: "call-1".into(),
            name: "a_tool".into(),
            kind: "other",
        };
        let described = |proposal| updates.describe(&call, proposal);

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
        assert_eq!(command["name"], "a_tool");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_rule_gets_all_the_files_of_a_change() {
        let base = std::env::temp_dir().join(format!("penpen-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("real")).unwrap();
        // The client can open the project by a link, where the tools see where it leads.
        let given = base.join("given");
        #[cfg(unix)]
        std::os::unix::fs::symlink(base.join("real"), &given).unwrap();
        #[cfg(not(unix))]
        std::fs::create_dir_all(&given).unwrap();
        let seen = given.canonicalize().unwrap();
        let output = std::fs::File::create(base.join("out")).unwrap();
        let updates = Updates::new(Arc::new(Connection::new(output)), "s".into(), given.clone());
        let call = Call {
            id: "call-1".into(),
            name: "move_file".into(),
            kind: "move",
        };
        let shown = |name: &str| given.join(name).display().to_string();

        let proposal = |risk: Option<&str>| Proposal::Move {
            from: seen.join("a"),
            to: seen.join("b"),
            risk: risk.map(String::from),
        };
        let moved = updates.describe(&call, proposal(None));
        assert_eq!(moved["kind"], "move");
        assert_eq!(
            moved["rawInput"]["paths"],
            serde_json::json!([shown("a"), shown("b")])
        );
        assert_eq!(
            updates.describe(&call, proposal(Some("a dotfile")))["kind"],
            "other"
        );

        let change = Proposal::Change {
            details: "rename".into(),
            paths: vec![seen.join("a"), seen.join("c")],
            risk: None,
        };
        let changed = updates.describe(&call, change);
        assert_eq!(
            changed["rawInput"]["paths"],
            serde_json::json!([shown("a"), shown("c")])
        );
        drop(updates);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
