//! Talks to one language server: starts it, sends requests, and follows whether it is
//! still reading the project.
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// A server says that it is busy a little after the message that gives it work.
const SETTLE: Duration = Duration::from_millis(300);
const SETTLE_AFTER_START: Duration = Duration::from_secs(1);
const STOP_GRACE: Duration = Duration::from_secs(1);
const RETRY_DELAY: Duration = Duration::from_millis(200);
const MAX_RETRIES: usize = 10;
const MAX_STDERR: usize = 2000;

const METHOD_NOT_FOUND: i64 = -32601;
/// The server dropped the request because the code changed meanwhile.
const CONTENT_MODIFIED: i64 = -32801;
const SERVER_CANCELLED: i64 = -32802;

/// How long the agent can wait.
pub struct Limit<'a> {
    pub deadline: Instant,
    pub cancelled: &'a AtomicBool,
}

impl Limit<'_> {
    /// Returns whether there is time left.
    pub fn check(&self) -> Result<bool> {
        if self.cancelled.load(Ordering::SeqCst) {
            bail!("Interrupted (CTRL+C)");
        }
        Ok(Instant::now() < self.deadline)
    }
}

struct State {
    /// The only request under way, as they are sent one at a time.
    waiting: Option<i64>,
    response: Option<Value>,
    /// Work the server has announced and not finished.
    active: HashSet<String>,
    /// What rust-analyzer says of itself, which is more reliable than `active`.
    quiescent: Option<bool>,
    /// Why it could not load the project, from the same message.
    problem: Option<String>,
    last_change: Instant,
    settle: Duration,
    closed: bool,
}

struct Inbox {
    state: Mutex<State>,
    changed: Condvar,
}

impl Inbox {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        let result = self.changed.wait_timeout(state, POLL_INTERVAL);
        result.unwrap_or_else(|err| err.into_inner()).0
    }
}

pub struct Client {
    program: String,
    child: Child,
    /// A thread writes, so that a server that is itself blocked writing cannot block us.
    outgoing: mpsc::Sender<Value>,
    inbox: Arc<Inbox>,
    stderr: Arc<Mutex<Vec<u8>>>,
    next_id: i64,
}

impl Client {
    pub fn start(argv: &[String], root: &Path) -> Result<Self> {
        let program = argv[0].clone();
        let path = which::which(&program).with_context(|| {
            format!("The language server `{program}` is not installed, or not in the PATH")
        })?;
        let mut command = Command::new(path);
        command
            .args(&argv[1..])
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in crate::infra::storage::private_variables() {
            command.env_remove(name);
        }
        // CTRL+C is for the agent: the server must stay for the next call.
        #[cfg(unix)]
        crate::infra::tools::command_runner::detach(&mut command);
        let mut child = command
            .spawn()
            .with_context(|| format!("Unable to start the language server `{program}`"))?;
        let stdin = child.stdin.take().context("No stdin")?;
        let stdout = child.stdout.take().context("No stdout")?;
        let errors = child.stderr.take().context("No stderr")?;

        let (outgoing, messages) = mpsc::channel::<Value>();
        thread::spawn(move || write_lsp_messages(stdin, messages));

        let inbox = Arc::new(Inbox {
            state: Mutex::new(State {
                waiting: None,
                response: None,
                active: HashSet::new(),
                quiescent: None,
                problem: None,
                last_change: Instant::now(),
                settle: SETTLE_AFTER_START,
                closed: false,
            }),
            changed: Condvar::new(),
        });
        let (shared, replies) = (inbox.clone(), outgoing.clone());
        thread::spawn(move || read_lsp_messages(stdout, shared, replies));

        let stderr = Arc::new(Mutex::new(vec![]));
        let shared = stderr.clone();
        thread::spawn(move || keep_end(errors, &shared));

        Ok(Self {
            program,
            child,
            outgoing,
            inbox,
            stderr,
            next_id: 0,
        })
    }

    pub fn is_running(&self) -> bool {
        !self.inbox.lock().closed
    }

    pub fn notify(&self, method: &str, params: Value) {
        // When the server is gone, the next request says so.
        let _ = self.outgoing.send(message(method, params));
    }

    /// The server has something new to read: it may become busy shortly.
    pub fn expect_activity(&self) {
        self.inbox.lock().last_change = Instant::now();
    }

    pub fn request(&mut self, method: &str, params: Value, limit: &Limit) -> Result<Value> {
        for _ in 0..MAX_RETRIES {
            let mut response = self.request_once(method, &params, limit)?;
            let error = &response["error"];
            if error.is_null() {
                return Ok(response["result"].take());
            }
            if !matches!(
                error["code"].as_i64(),
                Some(CONTENT_MODIFIED | SERVER_CANCELLED)
            ) {
                let message = error["message"].as_str().unwrap_or("unknown error");
                bail!("`{}` cannot answer `{method}`: {message}", self.program);
            }
            thread::sleep(RETRY_DELAY);
        }
        bail!("`{}` keeps dropping `{method}`", self.program)
    }

    /// For questions that have an answer. rust-analyzer says null for a moment about a file it
    /// was just given, which must not pass for "nothing found".
    pub fn request_answer(
        &mut self,
        method: &str,
        params: Value,
        limit: &Limit,
    ) -> Result<Option<Value>> {
        for attempt in 0..MAX_RETRIES {
            if attempt > 0 {
                thread::sleep(RETRY_DELAY);
            }
            let answer = self.request(method, params.clone(), limit)?;
            if !answer.is_null() {
                return Ok(Some(answer));
            }
        }
        Ok(None)
    }

    fn request_once(&mut self, method: &str, params: &Value, limit: &Limit) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        {
            let mut state = self.inbox.lock();
            state.waiting = Some(id);
            state.response = None;
        }
        let mut request = message(method, params.clone());
        request["id"] = id.into();
        let _ = self.outgoing.send(request);

        let mut state = self.inbox.lock();
        let problem = loop {
            if let Some(response) = state.response.take() {
                return Ok(response);
            }
            if state.closed {
                drop(state);
                return Err(self.stopped());
            }
            match limit.check() {
                Ok(true) => state = self.inbox.wait(state),
                Ok(false) => break anyhow!("`{}` did not answer in time", self.program),
                Err(err) => break err,
            }
        };
        state.waiting = None;
        drop(state);
        self.notify("$/cancelRequest", json!({"id": id}));
        Err(problem)
    }

    /// Before it has read the project, a server answers with only a part of the results.
    pub fn wait_until_ready(&self, limit: &Limit, on_wait: impl FnOnce()) -> Result<()> {
        let start = Instant::now();
        let mut on_wait = Some(on_wait);
        let mut state = self.inbox.lock();
        loop {
            if state.closed {
                drop(state);
                return Err(self.stopped());
            }
            let is_busy = match state.quiescent {
                Some(quiescent) => !quiescent,
                None => !state.active.is_empty(),
            };
            if !is_busy && state.last_change.elapsed() >= state.settle {
                state.settle = SETTLE;
                return self.check_ready_problem(state.problem.as_deref());
            }
            if !limit.check()? {
                bail!(
                    "`{}` is still indexing the project. Its answer would be incomplete: go on \
                     with `run_read`, and try again later",
                    self.program
                );
            }
            if start.elapsed() > SETTLE_AFTER_START
                && let Some(on_wait) = on_wait.take()
            {
                on_wait();
            }
            state = self.inbox.wait(state);
        }
    }

    fn stopped(&self) -> anyhow::Error {
        // The last words may come just after the end of the output.
        thread::sleep(POLL_INTERVAL);
        let stderr = self.stderr.lock().unwrap_or_else(|err| err.into_inner());
        let stderr = String::from_utf8_lossy(&stderr);
        anyhow!(
            "The language server `{}` stopped. {}",
            self.program,
            stderr.trim()
        )
    }
}

impl Drop for Client {
    #[cfg_attr(
        unix,
        expect(
            unsafe_code,
            reason = "kills detached language server process group via libc::kill"
        )
    )]
    fn drop(&mut self) {
        if self.is_running() && self.shutdown_gracefully() {
            return;
        }
        #[cfg(unix)]
        if matches!(self.child.try_wait(), Ok(None)) {
            // SAFETY: only sends a signal. The server has not been waited for, so its id
            // still names the group created for it.
            unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Client {
    fn check_ready_problem(&self, problem: Option<&str>) -> Result<()> {
        // It would answer that nothing uses anything.
        if let Some(problem) = problem {
            bail!(
                "`{}` could not load the project, so it cannot tell what uses what: use \
                 `run_read`. It says: {problem}",
                self.program
            );
        }
        Ok(())
    }

    fn shutdown_gracefully(&mut self) -> bool {
        let limit = Limit {
            deadline: Instant::now() + STOP_GRACE,
            cancelled: &AtomicBool::new(false),
        };
        let _ = self.request_once("shutdown", &Value::Null, &limit);
        self.notify("exit", Value::Null);
        while Instant::now() < limit.deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return true;
            }
            thread::sleep(POLL_INTERVAL);
        }
        false
    }
}

fn write_lsp_messages(mut stdin: std::process::ChildStdin, messages: mpsc::Receiver<Value>) {
    for message in messages {
        let body = message.to_string();
        let sent = write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len());
        if sent.and_then(|_| stdin.flush()).is_err() {
            break;
        }
    }
}

fn read_lsp_messages(
    stdout: std::process::ChildStdout,
    shared: Arc<Inbox>,
    replies: mpsc::Sender<Value>,
) {
    let mut reader = BufReader::new(stdout);
    while let Ok(message) = read_message(&mut reader) {
        if let Some(reply) = receive(&shared, message) {
            let _ = replies.send(reply);
        }
    }
    shared.lock().closed = true;
    shared.changed.notify_all();
}

fn message(method: &str, params: Value) -> Value {
    let mut message = json!({"jsonrpc": "2.0", "method": method});
    // Some servers refuse a null.
    if !params.is_null() {
        message["params"] = params;
    }
    message
}

fn read_message(reader: &mut impl BufRead) -> Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            bail!("End of the output");
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<u64>()?);
        }
    }
    let length = length.context("No Content-Length")?;
    let mut body = vec![];
    reader.take(length).read_to_end(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

/// Returns the reply, for a message that needs one.
fn receive(inbox: &Inbox, message: Value) -> Option<Value> {
    let params = &message["params"];
    let mut state = inbox.lock();
    let Some(method) = message["method"].as_str() else {
        if state.waiting.is_some() && message["id"].as_i64() == state.waiting {
            state.waiting = None;
            state.response = Some(message);
            inbox.changed.notify_all();
        }
        return None;
    };
    match method {
        "$/progress" => {
            let token = params["token"].to_string();
            match params["value"]["kind"].as_str() {
                Some("begin") => state.active.insert(token),
                Some("end") => state.active.remove(&token),
                _ => false,
            };
            state.last_change = Instant::now();
        }
        "experimental/serverStatus" => {
            state.quiescent = params["quiescent"].as_bool();
            let message = params["message"].as_str().unwrap_or("unknown error");
            state.problem = (params["health"] == "error").then(|| message.to_string());
            state.last_change = Instant::now();
        }
        _ => {}
    }
    let id = message.get("id")?;
    let mut reply = json!({"jsonrpc": "2.0", "id": id});
    match method {
        "client/registerCapability"
        | "client/unregisterCapability"
        | "window/workDoneProgress/create"
        | "window/showMessageRequest" => reply["result"] = Value::Null,
        "workspace/configuration" => {
            let count = params["items"].as_array().map_or(0, Vec::len);
            reply["result"] = vec![Value::Null; count].into();
        }
        // Agents only read with a language server.
        "workspace/applyEdit" => reply["result"] = json!({"applied": false}),
        _ => reply["error"] = json!({"code": METHOD_NOT_FOUND, "message": "Not supported"}),
    }
    Some(reply)
}

fn keep_end(mut errors: impl Read, kept: &Mutex<Vec<u8>>) {
    let mut buffer = [0; 1024];
    while let Ok(len @ 1..) = errors.read(&mut buffer) {
        let mut kept = kept.lock().unwrap_or_else(|err| err.into_inner());
        kept.extend(&buffer[..len]);
        let excess = kept.len().saturating_sub(MAX_STDERR);
        kept.drain(..excess);
    }
}

#[cfg(test)]
mod tests {
    use super::read_message;

    #[test]
    fn messages_are_read_one_by_one() {
        let mut input: &[u8] = b"Content-Length: 8\r\n\r\n{\"a\": 1}\
            content-length: 10\r\nContent-Type: x\r\n\r\n{\"b\":\"\xc3\xa9\"}";
        assert_eq!(read_message(&mut input).unwrap()["a"], 1);
        assert_eq!(read_message(&mut input).unwrap()["b"], "é");
        assert!(read_message(&mut input).is_err());
    }
}
