//! `penpen acp`: CHAT for editors, with the Agent Client Protocol, version 1, on stdio.
//! See docs/acp.md.
//!
//! CODE mode is not there: it needs someone to decide, and a client can approve by itself.
mod connection;
mod prompt;
mod session;
mod stdio;
mod updates;

use self::connection::{
    Connection, Failure, INTERNAL_ERROR, INVALID_REQUEST, METHOD_NOT_FOUND, NOT_FOUND, PARSE_ERROR,
};
use self::session::Session;
use crate::chat::NativeTools;
use crate::utils::ui::{self, Kind, Message, Pick, Ui};

use anyhow::Result;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const PROTOCOL_VERSION: u16 = 1;
/// For what a turn started to stop, once the client is gone.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// Writes `summary.txt` for a finalized ACP session log directory without coupling `acp` to `harness`.
pub type SummaryWriter = Arc<dyn Fn(&Path) + Send + Sync>;

pub async fn serve(native_tools: Arc<dyn NativeTools>, write_summary: SummaryWriter) -> Result<()> {
    let (input, output) = stdio::take()?;
    ui::set_ui(Box::new(NoTerminal));
    let mut agent = Agent {
        connection: Arc::new(Connection::new(output)),
        native_tools,
        write_summary,
        is_initialized: false,
        sessions: HashMap::new(),
        turns: JoinSet::new(),
        summaries: JoinSet::new(),
    };
    let mut lines = read_lines(input);
    let stopped = wait_for_stop();
    tokio::pin!(stopped);
    loop {
        tokio::select! {
            line = lines.recv() => match line {
                Some(line) => agent.receive(&line),
                None => break,
            },
            // Those that are over.
            Some(_) = agent.turns.join_next() => {}
            Some(_) = agent.summaries.join_next(), if !agent.summaries.is_empty() => {}
            _ = &mut stopped => break,
        }
    }
    agent.shut_down().await;
    Ok(())
}

/// In a thread of its own, as a read of stdin cannot be cancelled.
fn read_lines(input: File) -> mpsc::UnboundedReceiver<Vec<u8>> {
    let (sender, lines) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut input = BufReader::new(input);
        loop {
            let mut line = vec![];
            match input.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    if sender.send(line).is_err() {
                        return;
                    }
                }
            }
        }
    });
    lines
}

#[cfg(unix)]
async fn wait_for_stop() {
    use tokio::signal::unix::{SignalKind, signal};

    let signals = (
        signal(SignalKind::terminate()),
        signal(SignalKind::hangup()),
    );
    let (Ok(mut terminate), Ok(mut hangup)) = signals else {
        let _ = tokio::signal::ctrl_c().await;
        return;
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = hangup.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_stop() {
    let _ = tokio::signal::ctrl_c().await;
}

struct Agent {
    connection: Arc<Connection>,
    native_tools: Arc<dyn NativeTools>,
    write_summary: SummaryWriter,
    is_initialized: bool,
    sessions: HashMap<String, Arc<Session>>,
    turns: JoinSet<()>,
    summaries: JoinSet<()>,
}

impl Agent {
    fn receive(&mut self, line: &[u8]) {
        if line.trim_ascii().is_empty() {
            return;
        }
        let Ok(message) = serde_json::from_slice::<Value>(line) else {
            let failure = Failure::new(PARSE_ERROR, "This is not JSON");
            return self.connection.respond(&Value::Null, Err(failure));
        };
        let id = message.get("id").cloned();
        let method = message.get("method").and_then(Value::as_str);
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            (Some(method), Some(id)) => self.request(&id, method, &params),
            (Some("session/cancel"), None) => {
                if let Ok(session) = self.session(&params) {
                    session.cancel();
                }
            }
            (Some(_), None) => {}
            (None, Some(_)) if message.get("result").or(message.get("error")).is_some() => {
                self.connection.answered(message);
            }
            (None, id) => {
                let failure = Failure::new(INVALID_REQUEST, "This is not a request");
                self.connection
                    .respond(&id.unwrap_or(Value::Null), Err(failure));
            }
        }
    }

    fn request(&mut self, id: &Value, method: &str, params: &Value) {
        let result = match method {
            "initialize" => self.initialize(params),
            _ if !self.is_initialized => {
                Err(Failure::new(INVALID_REQUEST, "`initialize` comes first"))
            }
            "session/new" => self.new_session(params),
            "session/set_config_option" => self.set_option(params),
            "session/close" => self.close_session(params),
            // It answers when the turn ends.
            "session/prompt" => match self.start_turn(id, params) {
                Ok(()) => return,
                Err(failure) => Err(failure),
            },
            _ => Err(Failure::new(
                METHOD_NOT_FOUND,
                format!("Unknown method `{method}`"),
            )),
        };
        self.connection.respond(id, result);
    }

    fn initialize(&mut self, params: &Value) -> Result<Value, Failure> {
        if !params["protocolVersion"].is_u64() {
            return Err(Failure::params("`protocolVersion` is missing"));
        }
        self.is_initialized = true;
        Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "agentInfo": {
                "name": "penpen",
                "title": "PenPen",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "agentCapabilities": {
                "loadSession": false,
                "promptCapabilities": {"image": false, "audio": false, "embeddedContext": true},
                "mcpCapabilities": {"http": false, "sse": false},
                "sessionCapabilities": {"close": {}},
            },
            "authMethods": [],
        }))
    }

    fn new_session(&mut self, params: &Value) -> Result<Value, Failure> {
        let root = params["cwd"].as_str().map(PathBuf::from);
        let root = root
            .filter(|v| v.is_absolute() && v.is_dir())
            .ok_or_else(|| Failure::params("`cwd` must be the absolute path of a folder"))?;
        let Some(servers) = params["mcpServers"].as_array() else {
            return Err(Failure::params("`mcpServers` must be a list"));
        };
        if !servers.is_empty() {
            log::warn!("PenPen has no MCP: the servers of the client are not used");
        }
        // It would be silently without effect.
        if params.get("systemPrompt").is_some_and(|v| !v.is_null()) {
            return Err(Failure::params(
                "`systemPrompt` is not supported: use an agent",
            ));
        }
        let session = Session::new(self.connection.clone(), self.native_tools.clone(), root)?;
        let result = json!({"sessionId": session.id, "configOptions": session.options()});
        self.sessions.insert(session.id.clone(), Arc::new(session));
        Ok(result)
    }

    fn session(&self, params: &Value) -> Result<Arc<Session>, Failure> {
        let id = params["sessionId"]
            .as_str()
            .ok_or_else(|| Failure::params("`sessionId` is missing"))?;
        let session = self.sessions.get(id).cloned();
        session.ok_or_else(|| Failure::new(NOT_FOUND, format!("Unknown session `{id}`")))
    }

    fn set_option(&self, params: &Value) -> Result<Value, Failure> {
        let session = self.session(params)?;
        let (Some(option), Some(value)) = (params["configId"].as_str(), params["value"].as_str())
        else {
            return Err(Failure::params("`configId` and `value` are missing"));
        };
        session.set_option(option, value)?;
        Ok(json!({"configOptions": session.options()}))
    }

    fn close_session(&mut self, params: &Value) -> Result<Value, Failure> {
        let session = self.session(params)?;
        let finalize = session.close();
        self.sessions.remove(&session.id);
        if let Some(dir) = finalize {
            let write_summary = self.write_summary.clone();
            self.summaries.spawn_blocking(move || write_summary(&dir));
        }
        Ok(json!({}))
    }

    fn start_turn(&mut self, id: &Value, params: &Value) -> Result<(), Failure> {
        let session = self.session(params)?;
        let blocks = params["prompt"]
            .as_array()
            .cloned()
            .ok_or_else(|| Failure::params("`prompt` must be a list"))?;
        let signal = session.begin()?;
        let (connection, id, write_summary) = (
            self.connection.clone(),
            id.clone(),
            self.write_summary.clone(),
        );
        self.turns.spawn(async move {
            let turn = {
                let session = session.clone();
                tokio::spawn(async move { session.prompt(&blocks, signal).await })
            };
            // A panic still gets an answer.
            let result = turn.await.unwrap_or_else(|_| {
                Err(Failure::new(INTERNAL_ERROR, "The turn failed unexpectedly"))
            });
            let closed_log = session.finish();
            connection.respond(&id, result);
            if let Some(dir) = closed_log {
                let _ = tokio::task::spawn_blocking(move || write_summary(&dir)).await;
            }
        });
        Ok(())
    }

    async fn shut_down(&mut self) {
        for session in self.sessions.values() {
            session.cancel();
        }
        let all_stopped = async { while self.turns.join_next().await.is_some() {} };
        if tokio::time::timeout(STOP_GRACE, all_stopped).await.is_err() {
            log::warn!("A turn did not stop in time");
            self.turns.abort_all();
        }
        let dirs: Vec<_> = self
            .sessions
            .drain()
            .filter_map(|(_, session)| session.force_finalize())
            .collect();
        for dir in dirs {
            (self.write_summary)(&dir);
        }
        while self.summaries.join_next().await.is_some() {}
    }
}

/// There is no one at a terminal: notes go to the log, and no question has a yes.
struct NoTerminal;

impl Ui for NoTerminal {
    fn show(&self, message: Message) {
        match message {
            Message::Note(Kind::Warning | Kind::Failed, text) => log::warn!("{text}"),
            message => log::debug!("{message:?}"),
        }
    }

    fn choose(&self, _title: &str, _options: &[String]) -> Option<usize> {
        None
    }

    fn choose_many(
        &self,
        _title: &str,
        _options: &[String],
        _chosen: &[usize],
        _help: &str,
    ) -> Option<Vec<usize>> {
        None
    }

    fn secret(&self, _prompt: &str, _help: &str) -> Option<String> {
        None
    }

    fn pick(&self, _pick: &Pick) -> Option<usize> {
        None
    }

    fn confirm(&self, _prompt: &str, _default_yes: bool) -> Option<bool> {
        None
    }

    fn edit_text(&self, _prompt: &str, _initial: &str) -> Option<String> {
        None
    }

    fn answer(&self, _prompt: &str) -> Option<String> {
        None
    }
}
