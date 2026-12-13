//! A task from its outline to its commit, with a scripted model.
use crate::chat::AppContext;
use crate::harness::backlog::{BacklogStatus, read_task, save_backlog};
use crate::harness::project_harness_dir;
use crate::harness::repl::run_tasks;
use crate::harness::tools::HarnessTools;
use crate::utils::{create_abort_signal, git};

use serde_json::{Value, json};

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::{env, fs, thread};

/// The requests of the agents, as (agent, last user message).
type Requests = Arc<Mutex<Vec<(&'static str, String)>>>;

/// The folders and the variables belong to the whole process, so this takes its own.
#[test]
fn a_task_gets_its_outline_before_it_starts_and_when_it_misses_something() {
    let base = env::temp_dir().join(format!("penpen-outlined-task-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let repo = base.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let test = "harness::outline_tests::in_its_own_process";
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .current_dir(&repo)
        .env("PENPEN_CONFIG_DIR", base.join("config"))
        .env("PENPEN_HARNESS_DIR", base.join("harness"))
        .env("PENPEN_AGENTS_DIR", base.join("agents"))
        .env("NO_PROXY", "127.0.0.1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
    let _ = fs::remove_dir_all(&base);
}

#[tokio::test]
#[ignore = "run by the test above"]
async fn in_its_own_process() {
    for file in ["a.txt", "b.txt", "c.txt"] {
        fs::write(file, "before").unwrap();
    }
    git(&["init", "-b", "main"]).unwrap();
    git(&["config", "user.email", "test@example.com"]).unwrap();
    git(&["config", "user.name", "Test"]).unwrap();
    git(&["add", "-A"]).unwrap();
    assert!(git(&["commit", "-m", "init"]).unwrap().0);

    let dir = project_harness_dir().unwrap();
    fs::create_dir_all(&dir).unwrap();
    let state = "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  \
                 gate: APPROVED\nbacklog:\n  status: APPROVED\n";
    fs::write(dir.join("state.yaml"), state).unwrap();
    let task = json!({"id": "T-1", "title": "change a", "status": "pending"});
    save_backlog(&dir, &[serde_json::from_value(task).unwrap()]).unwrap();

    let requests = Requests::default();
    let url = serve(requests.clone());
    let config = AppContext::default().with_native_tools(Arc::new(HarnessTools));
    config.settings.providers.write().clients = serde_json::from_value(json!([{
        "type": "openai-compatible", "name": "fake", "api_base": url, "api_key": "x",
        "models": [{"name": "model", "supports_function_calling": true}],
    }]))
    .unwrap();
    config.conversation.write().dev_model = Some("fake:model".into());

    assert!(run_tasks(&config, create_abort_signal()).await.unwrap());

    let requests = requests.lock().unwrap();
    let agents: Vec<&str> = requests.iter().map(|v| v.0).collect();
    // No failure, so nobody looks for its cause.
    assert_eq!(agents, ["outliner", "dev", "outliner", "dev"]);
    let messages: Vec<&str> = requests.iter().map(|v| v.1.as_str()).collect();
    assert!(messages[1].contains("outline number 1"), "{}", messages[1]);
    assert!(messages[2].contains("b.txt must change too"));
    assert!(messages[3].contains("outline number 2"), "{}", messages[3]);

    assert_eq!(read_task(&dir, "T-1").unwrap().status, BacklogStatus::Done);
    let (_, subject, _) = git(&["log", "-1", "--format=%s"]).unwrap();
    assert_eq!(subject.trim(), "feat(T-1): change a");
    let activity = fs::read_to_string(dir.join("activity.csv")).unwrap();
    let outside: Vec<&str> = activity
        .lines()
        .filter(|v| v.contains("outside_outline"))
        .collect();
    assert_eq!(outside.len(), 1, "{activity}");
    assert!(outside[0].contains("c.txt") && !outside[0].contains("a.txt"));
}

fn serve(requests: Requests) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            answer(stream.unwrap(), &requests);
        }
    });
    url
}

fn answer(mut stream: TcpStream, requests: &Requests) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let line = line.trim_end().to_ascii_lowercase();
        if let Some(value) = line.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        if line.is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap();

    let delta = reply(&body, requests);
    let event = json!({"choices": [{"index": 0, "delta": delta}]});
    let text = format!("data: {event}\n\ndata: [DONE]\n\n");
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{text}",
        text.len()
    )
    .unwrap();
}

fn reply(body: &Value, requests: &Requests) -> Value {
    let last = body["messages"].as_array().unwrap().last().unwrap();
    if last["role"] != "user" {
        return json!({"content": "finished"});
    }
    let has_tool = |name: &str| {
        let mut tools = body["tools"].as_array().unwrap().iter();
        tools.any(|v| v["function"]["name"] == name)
    };
    let agent = match (has_tool("write_outline"), has_tool("report_task")) {
        (true, false) => "outliner",
        (false, true) => "dev",
        _ => "other",
    };
    let mut requests = requests.lock().unwrap();
    requests.push((agent, last["content"].as_str().unwrap().to_string()));
    let turn = requests.iter().filter(|v| v.0 == agent).count();
    let (tool, arguments) = match (agent, turn) {
        ("outliner", _) => (
            "write_outline",
            json!({
                "task_id": "T-1", "files": &["a.txt", "b.txt"][..turn],
                "body": format!("outline number {turn}"),
            }),
        ),
        ("dev", 1) => (
            "report_task",
            json!({
                "task_id": "T-1", "status": "blocked", "summary": "stopped",
                "missing_scope": "b.txt must change too",
            }),
        ),
        _ => {
            for file in ["a.txt", "b.txt", "c.txt"] {
                fs::write(file, "after").unwrap();
            }
            (
                "report_task",
                json!({
                    "task_id": "T-1", "status": "done", "type": "feat", "title": "change a",
                    "summary": "changed",
                }),
            )
        }
    };
    json!({"tool_calls": [{
        "index": 0, "id": format!("call-{agent}-{turn}"), "type": "function",
        "function": {"name": tool, "arguments": arguments.to_string()},
    }]})
}
