//! What runs at the same time: the end of a deliverable and the start of the next one, the
//! closing of all deliverables, and the testers of a review. With a scripted model that answers
//! each request on its own thread.
use crate::base::create_abort_signal;
use crate::domain::client::ToolCall;
use crate::infra::chat::{AppContext, eval_tool_calls};
use crate::infra::harness::agents::tools::HarnessTools;
use crate::infra::harness::board::backlog::{Deliverable, PlannedTask, save_deliverables};
use crate::infra::harness::board::increments;
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::DeliverableStatus;
use crate::infra::harness::board::specs::add_spec;
use crate::infra::harness::flow::pipeline::{close_deferred, final_review, run_deliverables};
use crate::infra::harness::runtime::dev_state::dev_state_mut;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::sys::git;

use serde_json::{Value, json};

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

/// The folders and the variables belong to the whole process, so this takes its own.
#[test]
fn the_build_and_the_review_do_not_wait_for_nothing() {
    let base = env::temp_dir().join(format!("penpen-side-by-side-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let repo = base.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let test = "infra::harness::pipeline_tests::side_by_side::in_its_own_process";
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .current_dir(&repo)
        .env("PENPEN_CONFIG_DIR", base.join("config"))
        .env("PENPEN_AGENTS_DIR", base.join("agents"))
        .env("PENPEN_CACHE_DIR", base.join("cache"))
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

/// One request of an agent, from its first to its last moment.
pub(super) struct Seen {
    pub(super) agent: String,
    pub(super) first: String,
    pub(super) last: String,
    /// The deliverable that was building.
    building: Option<String>,
    start: Instant,
    end: Instant,
}

pub(super) type Log = Arc<Mutex<Vec<Seen>>>;

/// A text, or a list of parts.
fn text_of(message: &Value) -> String {
    let content = &message["content"];
    let parts = content.as_array().into_iter().flatten();
    let parts: String = parts.filter_map(|v| v["text"].as_str()).collect();
    content.as_str().map_or(parts, str::to_string)
}

fn agent_of(system: &str) -> String {
    // The date can come first.
    let name = system.split_once("name: ").map_or("", |(_, v)| v);
    name.lines().next().unwrap_or_default().to_string()
}

pub(super) fn tool(name: &str, arguments: Value) -> Value {
    json!({"tool_calls": [{
        "index": 0, "id": format!("call-{name}-{}", arguments.to_string().len()),
        "type": "function", "function": {"name": name, "arguments": arguments.to_string()},
    }]})
}

/// What an agent answers, from its name, what it was asked first and what it saw last.
pub(super) type Answer = fn(&str, &str, &str) -> Value;

fn answer(agent: &str, first: &str, last: &str) -> Value {
    let finished = json!({"content": "finished"});
    let id = |prefix: &str| {
        let found = first.split_once(prefix).map_or("", |(_, v)| v);
        format!("{prefix}{}", found.chars().next().unwrap_or('?'))
    };
    match agent {
        "PenTrace" => {
            let task = id("T-");
            let name = task.to_lowercase();
            tool(
                "write_outline",
                json!({"task_id": task, "files": [format!("{name}.txt")],
                    "new_files": [format!("tests/{name}.rs")], "body": "change it"}),
            )
        }
        "PenDev" if last.contains("\"status\":\"done\"") => finished,
        "PenDev" => {
            let task = id("T-");
            // The check of T-3 fails the first time.
            let is_wrong = task == "T-3" && !last.contains("async oracle");
            let text = if is_wrong { "bad" } else { "new" };
            fs::write(format!("{}.txt", task.to_lowercase()), text).unwrap();
            fs::create_dir_all("tests").unwrap();
            fs::write(format!("tests/{}.rs", task.to_lowercase()), "#[test]\n").unwrap();
            tool(
                "report_task",
                json!({"task_id": task, "status": "done", "type": "feat", "title": "change",
                    "summary": "x"}),
            )
        }
        "PenTag" => {
            thread::sleep(Duration::from_millis(300));
            let file = first.split("tests/").nth(1).unwrap_or("?");
            let file = format!("tests/{}.rs", &file[..3]);
            let tags = json!([{"file": file, "name": "a", "kind": "spec_or_bugfix"}]);
            json!({"content": tags.to_string()})
        }
        "PenBuild" if last.contains("execution.md") && last.contains("\"file\"") => finished,
        "PenBuild" => {
            thread::sleep(Duration::from_millis(300));
            let summary = format!("The story of {}", id("D-"));
            tool("finish_execution", json!({"summary": summary}))
        }
        "PenTest" => test_answer(first, last),
        "PenCare" if last.contains("\"verdict\"") => finished,
        "PenCare" => {
            let defect = json!({"kind": "objective", "objective": "OBJ-1", "finding": "broken"});
            tool(
                "finish_review",
                json!({"verdict": "CHANGES_REQUESTED", "defects": [defect]}),
            )
        }
        _ => json!({"content": format!("unexpected agent {agent}")}),
    }
}

fn test_answer(first: &str, last: &str) -> Value {
    if last.contains("exit_code") {
        return json!({"content": format!("report on {first}")});
    }
    if first.contains("asks") && !last.contains("Answer to your question") {
        return match last.contains("asked") {
            true => json!({"content": "waiting"}),
            false => tool("request_info", json!({"question": "Which word?"})),
        };
    }
    // Those that try together author side by side, while their oracle runs never overlap.
    let command = match first.split_once("together ") {
        Some((_, name)) => format!(
            "sh -c 'mkdir -p ../met; mkdir ../met/running || exit 1; touch ../met/{name}; \
             sleep 0.1; rmdir ../met/running'"
        ),
        None => "sh -c 'grep -q new t-1.txt'".to_string(),
    };
    tool("run_oracle", json!({"command": command}))
}

pub(super) fn serve(log: Log, answer: Answer) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let (log, stream) = (log.clone(), stream.unwrap());
            thread::spawn(move || reply(stream, &log, answer));
        }
    });
    url
}

fn reply(mut stream: TcpStream, log: &Log, answer: Answer) {
    let start = Instant::now();
    let mut reader = BufReader::new(&stream);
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
    let messages = body["messages"].as_array().unwrap();
    let (agent, first) = (agent_of(&text_of(&messages[0])), text_of(&messages[1]));
    let last = text_of(messages.last().unwrap());
    let delta = answer(&agent, &first, &last);
    let end = Instant::now();
    let dir = project_harness_dir().unwrap();
    log.lock().unwrap().push(Seen {
        agent,
        first,
        last,
        building: run::building_deliverable(&dir).unwrap(),
        start,
        end,
    });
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

fn deliverable(id: &str, task: &str, needs: &[&str]) -> Deliverable {
    let file = format!("{}.txt", task.to_lowercase());
    let oracle = format!("sh -c 'sleep 0.2; grep -q new {file}'");
    Deliverable {
        id: id.into(),
        title: id.into(),
        increment: "I-1".into(),
        covers: vec!["OBJ-1".into()],
        depends_on: needs.iter().map(|v| v.to_string()).collect(),
        acceptance: oracle.clone(),
        tasks: vec![PlannedTask {
            id: task.into(),
            title: "change".into(),
            oracle,
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn set_up(dir: &Path, url: String) -> AppContext {
    let planned = [
        deliverable("D-1", "T-1", &[]),
        deliverable("D-2", "T-2", &["D-1"]),
        deliverable("D-3", "T-3", &["D-2"]),
        deliverable("D-4", "T-4", &["D-3"]),
    ];
    let config = set_up_plan(dir, url, &planned);
    config.settings.harness.write().async_oracle = true;
    config
}

/// A repository, and a build that can start.
pub(super) fn set_up_plan(dir: &Path, url: String, planned: &[Deliverable]) -> AppContext {
    for file in ["t-1.txt", "t-2.txt", "t-3.txt", "t-4.txt"] {
        fs::write(file, "old").unwrap();
    }
    git(&["init", "-b", "main"]).unwrap();
    git(&["config", "user.email", "test@example.com"]).unwrap();
    git(&["config", "user.name", "Test"]).unwrap();
    git(&["add", "-A"]).unwrap();
    assert!(git(&["commit", "-m", "init"]).unwrap().0);
    git(&["checkout", "-b", "work"]).unwrap();
    crate::infra::harness::workspace::project::keep_out_of_git(Path::new(".")).unwrap();
    fs::create_dir_all(dir).unwrap();
    let state = r#"{"specs": {"status": "LOCKED", "base_branch": "main"},
        "audit": {"verdict": "GO", "gate": "APPROVED"}, "backlog": {"status": "APPROVED"}}"#;
    fs::write(dir.join("state.json"), state).unwrap();
    add_spec(dir, "t", "g", "w", "t", &[], &[]).unwrap();
    increments::lock(dir).unwrap();
    increments::mark_planned(&crate::infra::harness::runtime::actor::capture(), dir).unwrap();
    save_deliverables(dir, planned).unwrap();

    let config = AppContext::default().with_native_tools(Arc::new(HarnessTools::default()));
    config.conversation.write().client_runtime = Arc::new(crate::infra::client::InfraClientRuntime);
    config.conversation.write().code_model = Some("fake:model".into());
    {
        let mut harness = config.settings.harness.write();
        harness.test_commands = vec!["sh -c".into()];
        harness.ask_before = crate::domain::config::settings::AskBefore::Merge;
        harness.review = false;
    }
    config.settings.providers.write().clients = serde_json::from_value(json!([{
        "type": "openai", "name": "fake", "api_base": url, "api_key": "x",
        "models": [{"name": "model", "supports_function_calling": true}],
    }]))
    .unwrap();
    config
}

#[tokio::test]
#[ignore = "run by the test above"]
async fn in_its_own_process() {
    let dir = project_harness_dir().unwrap();
    let log = Log::default();
    let config = set_up(&dir, serve(log.clone(), answer));
    let checks = async {
        check_build(&config, &dir, &log).await;
        check_closing(&config, &dir, &log).await;
        check_testers(&config).await;
        check_later_review(&config, &dir, &log).await;
    };
    // Or a loop of the script would never end.
    tokio::time::timeout(Duration::from_secs(90), checks)
        .await
        .unwrap();
}

/// `PenTrace` works on the second deliverable while the first one is checked, and once only.
async fn check_build(config: &AppContext, dir: &Path, log: &Log) {
    let built = run_deliverables(config, create_abort_signal(), None).await;
    assert!(built.unwrap());
    let log = log.lock().unwrap();
    let agents: Vec<&str> = log.iter().map(|v| v.agent.as_str()).collect();
    assert!(
        !agents.contains(&"PenBuild"),
        "summaries still wait for the end: {agents:?}"
    );
    let tag_calls_during_build = agents.iter().filter(|a| **a == "PenTag").count();
    assert!(
        tag_calls_during_build >= 1,
        "PenTag starts in the background during Build: {agents:?}"
    );
    let find = |agent: &str, task: &str| -> Vec<&Seen> {
        // Not those that are only told about it.
        let title = format!("\n\n## Task {task}\n");
        let is_asked = |v: &&Seen| v.agent == agent && format!("\n\n{}", v.first).contains(&title);
        log.iter().filter(is_asked).collect()
    };
    let traced = find("PenTrace", "T-2");
    assert_eq!(traced.len(), 1, "its outline is not written again");
    assert_eq!(
        traced[0].building.as_deref(),
        Some("D-1"),
        "it did not wait"
    );

    // The check of T-3 failed after T-4 was traced, but its fix changed nothing that T-4 needs.
    assert_eq!(find("PenTrace", "T-4").len(), 1);
    let outline = run::task_run(dir, "T-4").unwrap().outline.unwrap();
    assert_eq!(
        outline.commit,
        run::deliverable_run(dir, "D-4").unwrap().base
    );

    let run = run::deliverable_run(dir, "D-1").unwrap();
    assert_eq!(run.status, DeliverableStatus::Done);
    assert!(run.closing);
    let facts = fs::read_to_string(dir.join("deliverables/D-1/execution.md")).unwrap();
    assert!(facts.contains("T-1") && !facts.contains("The story"));
}

/// Each deliverable gets its own tags (started in background during Build) and summary side by side.
async fn check_closing(config: &AppContext, dir: &Path, log: &Log) {
    let mut tag_prompts: Vec<String> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|v| v.agent == "PenTag")
        .map(|v| v.first.clone())
        .collect();
    log.lock().unwrap().clear();
    close_deferred(config, dir, &create_abort_signal())
        .await
        .unwrap();
    {
        let log = log.lock().unwrap();
        let summaries: Vec<&Seen> = log
            .iter()
            .filter(|v| v.agent == "PenBuild" && v.first == v.last)
            .collect();
        assert_eq!(summaries.len(), 4, "one summary for each deliverable");
        let first_end = summaries.iter().map(|v| v.end).min().unwrap();
        assert!(
            summaries.iter().all(|v| v.start < first_end),
            "side by side"
        );
        tag_prompts.extend(
            log.iter()
                .filter(|v| v.agent == "PenTag")
                .map(|v| v.first.clone()),
        );
        assert_eq!(
            tag_prompts.len(),
            4,
            "PenTag runs exactly once per deliverable"
        );
    }
    for (id, test, other) in [
        ("D-1", "tests/t-1.rs", "t-2"),
        ("D-2", "tests/t-2.rs", "t-1"),
    ] {
        let summary = fs::read_to_string(dir.join(format!("deliverables/{id}/execution.md")));
        assert!(summary.unwrap().contains(&format!("The story of {id}")));
        let run = run::deliverable_run(dir, id).unwrap();
        assert!(!run.closing);
        let files: Vec<&str> = run.tagged_tests.iter().map(|v| v.file.as_str()).collect();
        assert_eq!(files, [test]);
        // What was built after it is not its own.
        let asked = tag_prompts
            .iter()
            .find(|first| first.contains(&format!("{id} —")))
            .unwrap();
        assert!(!asked.contains(other), "{asked}");
    }
}

async fn check_testers(config: &AppContext) {
    dev_state_mut(&mut config.conversation.write()).pilot = Some("PenCare".into());
    let ask = async |questions: &[Value]| {
        let calls = questions
            .iter()
            .enumerate()
            .map(|(i, v)| ToolCall::new("ask_pentest".into(), v.clone(), Some(format!("id-{i}"))));
        let results = eval_tool_calls(config, calls.collect(), None)
            .await
            .unwrap();
        results.into_iter().map(|v| v.output).collect::<Vec<_>>()
    };
    let reports = ask(&[
        json!({"question": "try together one"}),
        json!({"question": "try together two"}),
        json!({"question": "try together three"}),
    ])
    .await;
    for (report, name) in reports.iter().zip(["one", "two", "three"]) {
        assert_eq!(report["response"], format!("report on try together {name}"));
        assert_eq!(report["tests_run"][0]["exit_code"], 0, "{report}");
    }

    // One waits while another one works, then gets its answer.
    ask(&[json!({"question": "alone asks"})]).await;
    ask(&[json!({"question": "try meanwhile"})]).await;
    let answer = json!({"question": "alone asks", "answer": "new"});
    let report = ask(&[answer]).await.remove(0);
    assert_eq!(report["tests_run"][0]["exit_code"], 0, "{report}");

    // Two wait, another one works meanwhile, then each gets its own answer.
    let asked = ask(&[
        json!({"question": "first asks"}),
        json!({"question": "second asks"}),
    ])
    .await;
    let questions: HashSet<String> = asked.iter().map(|v| v["question"].to_string()).collect();
    assert_eq!(
        questions,
        ["\"Which word?\"".to_string()].into(),
        "{asked:?}"
    );
    let report = ask(&[json!({"question": "try four"})]).await.remove(0);
    assert_eq!(report["tests_run"][0]["exit_code"], 0, "{report}");
    let lost = ask(&[json!({"question": "neither", "answer": "new"})]).await;
    let lost = lost[0]["error"].to_string();
    assert!(
        lost.contains("first asks") && lost.contains("second asks"),
        "{lost}"
    );
    for name in ["second", "first"] {
        let question = format!("{name} asks");
        let report = ask(&[json!({"question": question, "answer": "new"})])
            .await
            .remove(0);
        assert_eq!(
            report["response"],
            format!("report on {question}"),
            "{report}"
        );
        assert_eq!(report["tests_run"][0]["exit_code"], 0, "{report}");
    }
}

/// The second round of the final review only reads what changed since the first.
async fn check_later_review(config: &AppContext, dir: &Path, log: &Log) {
    let head = || git(&["rev-parse", "HEAD"]).unwrap().1.trim().to_string();
    let round = async || {
        log.lock().unwrap().clear();
        let signal = create_abort_signal();
        assert!(final_review(config, dir, &signal).await.unwrap());
        let log = log.lock().unwrap();
        log.iter()
            .find(|v| v.agent == "PenCare")
            .unwrap()
            .last
            .clone()
    };
    let message = round().await;
    assert!(message.contains("the diff of the work branch"), "{message}");
    assert_eq!(run::final_review_base(dir).unwrap(), "");

    let reviewed = head();
    let settle = crate::infra::harness::agents::control::settle_final_defects;
    let id = settle(dir, true).unwrap().unwrap();
    fs::write("t-1.txt", "new and fixed").unwrap();
    git(&["commit", "-am", "fix"]).unwrap();
    run::try_start_deliverable(dir, &id, &reviewed).unwrap();
    run::finish_deliverable(dir, &id, false, &head()).unwrap();
    run::finish_without_review(dir, &id).unwrap();

    let message = round().await;
    assert!(message.contains(&reviewed), "{message}");
    assert!(message.contains(&format!("### {id}:")) && message.contains("OBJ-1: broken"));
    assert!(!message.contains("### D-1:"), "{message}");
    assert_eq!(run::final_review_base(dir).unwrap(), reviewed);
    let diff =
        crate::infra::harness::sandbox::oracle::eval_git_diff(&config.settings, &json!({}), true);
    let diff = diff.unwrap()["diff"].to_string();
    assert!(
        diff.contains("new and fixed") && !diff.contains("t-2.txt"),
        "{diff}"
    );
}
