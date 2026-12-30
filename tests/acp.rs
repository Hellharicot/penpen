//! `penpen acp` as a client sees it, with a provider that is played here. The client refuses
//! all that it is asked.

use serde_json::{Value, json};

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(30);

/// `CALL <tool> <arguments>` calls the tool, then gives back its result. `SLOW` never ends.
fn answer(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let line = line.to_lowercase();
        if let Some(value) = line.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        if line.trim().is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();
    let messages = body["messages"].as_array().unwrap();
    let last = messages.last().unwrap();
    let text = last["content"].to_string();
    let content = last["content"].as_str().unwrap_or(&text);

    let delta = match content
        .strip_prefix("CALL ")
        .and_then(|v| v.split_once(' '))
    {
        Some((name, arguments)) if last["role"] == "user" => json!({"tool_calls": [{
            "index": 0,
            "id": "call",
            "type": "function",
            "function": {"name": name, "arguments": arguments},
        }]}),
        _ => json!({"content": content}),
    };
    let event = json!({"choices": [{"index": 0, "delta": delta}]});
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
    let _ = write!(stream, "{head}data: {event}\n\n");
    let _ = stream.flush();
    if content == "SLOW" {
        thread::sleep(WAIT * 2);
    }
    let _ = write!(stream, "data: [DONE]\n\n");
}

struct Client {
    penpen: Child,
    input: Option<ChildStdin>,
    output: Receiver<String>,
    asked: Vec<Value>,
    updates: Vec<Value>,
}

impl Client {
    fn send(&mut self, message: Value) {
        writeln!(self.input.as_mut().unwrap(), "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": method, "method": method, "params": params}));
        self.response(method)
    }

    fn response(&mut self, id: &str) -> Value {
        loop {
            let line = self.output.recv_timeout(WAIT).expect("an answer");
            let message: Value = serde_json::from_str(&line).expect("only ACP on stdout");
            match message["method"].as_str() {
                Some("session/update") => self.updates.push(message["params"]["update"].clone()),
                Some("session/request_permission") => {
                    self.asked.push(message["params"]["toolCall"].clone());
                    let outcome = json!({"outcome": "selected", "optionId": "reject"});
                    self.send(json!({
                        "jsonrpc": "2.0",
                        "id": message["id"],
                        "result": {"outcome": outcome},
                    }));
                }
                _ if message["id"] == id => return message,
                _ => panic!("unexpected {message}"),
            }
        }
    }

    fn prompt(&mut self, session: &str, text: &str) -> (Value, String) {
        self.updates.clear();
        let prompt = json!([{"type": "text", "text": text}]);
        let response = self.request(
            "session/prompt",
            json!({"sessionId": session, "prompt": prompt}),
        );
        let chunks = self.updates.iter();
        let said = chunks
            .filter(|v| v["sessionUpdate"] == "agent_message_chunk")
            .filter_map(|v| v["content"]["text"].as_str())
            .collect();
        (response["result"]["stopReason"].clone(), said)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.penpen.kill();
        let _ = self.penpen.wait();
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn an_editor_chats_is_asked_and_cancels() {
    let base = std::env::temp_dir().join(format!("penpen-acp-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (config, project) = (base.join("config"), base.join("project"));
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join(".env"), "SECRET=canary\n").unwrap();

    let provider = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = provider.local_addr().unwrap();
    thread::spawn(move || {
        for stream in provider.incoming().flatten() {
            thread::spawn(move || answer(stream));
        }
    });
    let clients = format!(
        "[fake]\ntype = \"openai\"\napi_base = \"http://{address}/v1\"\nmodels = [\"m\"]\n\n\
         [fake.m]\nsupports_function_calling = true\n"
    );
    fs::write(config.join("clients.toml"), clients).unwrap();
    let settings = "[models]\nchat = \"fake:m\"\n\n[chat]\nactivity_log = true\n";
    fs::write(config.join("config.toml"), settings).unwrap();
    let tools = "use = [\"run_read\", \"write_file\", \"move_file\"]\n";
    fs::write(config.join("tools.toml"), tools).unwrap();

    let mut penpen = Command::new(env!("CARGO_BIN_EXE_penpen"))
        .arg("acp")
        .env("PENPEN_CONFIG_DIR", &config)
        .env("PENPEN_CACHE_DIR", base.join("cache"))
        .env("PENPEN_LOG_LEVEL", "off")
        .env("FAKE_API_KEY", "key")
        .env("NO_PROXY", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = penpen.stdout.take().unwrap();
    let (sender, output) = channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    let mut client = Client {
        input: penpen.stdin.take(),
        penpen,
        output,
        asked: vec![],
        updates: vec![],
    };

    let response = client.request("initialize", json!({"protocolVersion": 1}));
    assert_eq!(response["result"]["protocolVersion"], 1);
    let response = client.request("session/new", json!({"cwd": project, "mcpServers": []}));
    let session = response["result"]["sessionId"]
        .as_str()
        .expect("a session")
        .to_string();

    let (reason, said) = client.prompt(&session, "hello");
    assert_eq!((reason, said.as_str()), (json!("end_turn"), "hello"));

    // It works in the folder of the session, and dotfiles are not read.
    let (_, said) = client.prompt(&session, r#"CALL run_read {"command":"cat .env"}"#);
    assert!(
        said.contains("dotfile") && !said.contains("canary"),
        "{said}"
    );
    assert!(client.asked.is_empty());

    let call = r#"CALL write_file {"path":".env","content":"X=1","command":"ls"}"#;
    let (reason, said) = client.prompt(&session, call);
    assert_eq!(reason, "end_turn");
    assert!(said.contains("denied"), "{said}");
    assert_eq!(client.asked.len(), 1);
    // A dotfile is not one more edit, and the command of the model is not passed on.
    assert_eq!(client.asked[0]["kind"], "other");
    assert!(client.asked[0]["rawInput"].get("command").is_none());
    assert_eq!(
        fs::read_to_string(project.join(".env")).unwrap(),
        "SECRET=canary\n"
    );

    assert_eq!(client.asked[0]["name"], "write_file");

    // A rule of the client sees both ends of a move.
    fs::write(project.join("a.txt"), "1\n2\n3\n4\n").unwrap();
    client.prompt(&session, r#"CALL move_file {"from":"a.txt","to":"b.txt"}"#);
    let moved = &client.asked[1];
    assert_eq!(moved["name"], "move_file");
    let paths = moved["rawInput"]["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 2);
    for (path, name) in paths.iter().zip(["a.txt", "b.txt"]) {
        assert!(path.as_str().unwrap().ends_with(name), "{moved}");
    }
    assert!(project.join("a.txt").exists());

    // A selection keeps where it was, even alone.
    let file = project
        .join("a.txt")
        .display()
        .to_string()
        .replace('\\', "/");
    let uri = format!("file:///{}#L2-3", file.trim_start_matches('/'));
    for block in [
        json!({"type": "resource_link", "name": "a.txt", "uri": uri}),
        json!({"type": "resource", "resource": {"uri": uri, "text": "2\n3\n"}}),
    ] {
        client.updates.clear();
        client.request(
            "session/prompt",
            json!({"sessionId": session, "prompt": [block]}),
        );
        let said: String = client
            .updates
            .iter()
            .filter(|v| v["sessionUpdate"] == "agent_message_chunk")
            .filter_map(|v| v["content"]["text"].as_str())
            .collect();
        assert!(said.contains("a.txt, lines 2-3"), "{said}");
        assert!(said.contains("2\n3\n") && !said.contains("4\n"), "{said}");
    }

    let prompt = json!([{"type": "text", "text": "SLOW"}]);
    client.send(json!({
        "jsonrpc": "2.0",
        "id": "slow",
        "method": "session/prompt",
        "params": {"sessionId": session, "prompt": prompt},
    }));
    thread::sleep(Duration::from_millis(500));
    client.send(json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": {"sessionId": session},
    }));
    assert_eq!(client.response("slow")["result"]["stopReason"], "cancelled");

    // Without the client, it leaves.
    drop(client.input.take());
    assert!(client.penpen.wait().unwrap().success());

    // ACP writes each session's activity log and summary into its own subdirectory.
    let runs: Vec<_> = fs::read_dir(config.join("logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(runs.len(), 1, "expected one ACP run log folder: {runs:?}");
    let run_dir = &runs[0];
    assert!(
        !run_dir.join("logs.csv").exists(),
        "ACP must not write a shared logs.csv at the run root"
    );
    let session_dir = run_dir.join(&session);
    let csv = fs::read_to_string(session_dir.join("logs.csv")).unwrap();
    assert!(
        csv.contains(&format!(",chat,chat,{session},")),
        "expected session id as CSV subject, got:\n{csv}"
    );
    assert!(
        !csv.contains(",chat,chat,unnamed,"),
        "ACP session must not log with unnamed subject:\n{csv}"
    );
    assert!(
        session_dir.join("summary.txt").is_file(),
        "expected summary.txt in {}",
        session_dir.display()
    );
    let _ = fs::remove_dir_all(&base);
}
