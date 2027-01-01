//! Tasks from their outline to their commit, with a scripted model.
use crate::base::create_abort_signal;
use crate::domain::client::ToolCall;
use crate::domain::config::settings::{AskBefore, MergeAfter};
use crate::infra::chat::{AppContext, eval_tool_calls};
use crate::infra::harness::agents::tools::HarnessTools;
use crate::infra::harness::board::backlog::{
    DeliverableChange, all_tasks_done, save_tasks, update_deliverable,
};
use crate::infra::harness::board::state::Verdict;
use crate::infra::harness::flow::close::current_review_verdict;
use crate::infra::harness::flow::pipeline::run_deliverables;
use crate::infra::harness::runtime::dev_state::dev_state_mut;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::sys::git;

use serde_json::{Value, json};

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::{env, fs, thread};

/// The folders and the variables belong to the whole process, so this takes its own.
#[test]
fn tasks_follow_their_outline() {
    let base = env::temp_dir().join(format!("penpen-outlined-task-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let repo = base.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let test = "infra::harness::pipeline_tests::outline::in_its_own_process";
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .current_dir(&repo)
        .env("PENPEN_CONFIG_DIR", base.join("config"))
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

const TESTER_STEPS: usize = 4;

/// One answer of the model: the files it changes first, then the tool it calls, if any.
struct Step {
    agent: &'static str,
    /// What the last message of the request must contain.
    sees: &'static str,
    writes: &'static [(&'static str, &'static str)],
    call: Option<(&'static str, Value)>,
}

fn outline(task_id: &str, files: &[&str], body: &str) -> Option<(&'static str, Value)> {
    let already_done = files.is_empty();
    let handoff: Vec<Value> = files
        .iter()
        .map(|v| json!({"file": v, "lines": "1"}))
        .collect();
    let arguments = json!({
        "task_id": task_id, "files": files, "handoff": handoff, "body": body,
        "already_done": already_done,
    });
    Some(("write_outline", arguments))
}

fn done(task_id: &str) -> Option<(&'static str, Value)> {
    let arguments = json!({
        "task_id": task_id, "status": "done", "type": "feat", "title": "change", "summary": "x", "tests": [],
    });
    Some(("report_task", arguments))
}

#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn script() -> Vec<Step> {
    let step = |agent, sees, writes, call| Step {
        agent,
        sees,
        writes,
        call,
    };
    let missing = json!({
        "task_id": "T-1", "status": "blocked", "summary": "stopped",
        "missing_scope": "b.txt must change too",
    });
    vec![
        // The outline misses a file, then is completed. Nobody looks for a cause.
        step("PenTrace", "T-1", &[], outline("T-1", &["a.txt"], "first")),
        // The developer starts from the code itself.
        step(
            "PenDev",
            "## Code to start from\n\nAs it is now in the project.\n\n`a.txt:1-1`\n\n```\nold\n```",
            &[],
            Some(("report_task", missing)),
        ),
        step("PenDev", "outline is completed", &[], None),
        step(
            "PenTrace",
            "b.txt must change too",
            &[],
            outline("T-1", &["a.txt", "b.txt"], "second"),
        ),
        // The scope is kept, whatever the developer says. Lock files are not its doing.
        step(
            "PenDev",
            "second",
            &[
                ("a.txt", "new"),
                ("b.txt", "new"),
                ("c.txt", "new"),
                ("d.txt", "new"),
                ("Cargo.lock", "new"),
            ],
            done("T-1"),
        ),
        step(
            "PenDev",
            r#""outside_outline":["c.txt"]"#,
            &[("c.txt", "old")],
            done("T-1"),
        ),
        step("PenDev", "committed", &[], None),
        // Already done, which its command confirms: no developer.
        step("PenTrace", "T-2", &[], outline("T-2", &[], "by T-1")),
        // Not done, whatever the outline says.
        step("PenTrace", "T-3", &[], outline("T-3", &[], "wrong")),
        step(
            "PenTrace",
            "its success command `git grep later b.txt` fails",
            &[],
            outline("T-3", &["b.txt"], "right"),
        ),
        // Nothing is committed while the code check fails.
        step("PenDev", "right", &[("b.txt", "later broken")], done("T-3")),
        step(
            "PenDev",
            "nothing is committed: `git grep -qv broken b.txt` fails",
            &[("b.txt", "later")],
            Some(("run_check", json!({}))),
        ),
        step("PenDev", r#""status":"passed""#, &[], done("T-3")),
        step("PenDev", "committed", &[], None),
        // Built, the deliverable is reviewed at once, with the evidence of the tester.
        step(
            "PenCare",
            "Review the deliverable D-1",
            &[],
            Some(("ask_pentest", json!({"question": "try D-1"}))),
        ),
        step(
            "PenTest",
            "try D-1",
            &[],
            Some(("run_oracle", json!({"command": "git grep later b.txt"}))),
        ),
        step("PenTest", "exit_code", &[], None),
        step(
            "PenCare",
            "tests_run",
            &[],
            Some((
                "finish_review",
                json!({"verdict": "APPROVED", "spec_gaps": ["Which word, when there is none?"]}),
            )),
        ),
        step("PenCare", "End your turn", &[], None),
        // The final review: what the tester writes is never on the branch.
        step(
            "PenTest",
            "try T-3",
            &[],
            Some((
                "write_file",
                json!({"path": "tests/extra.txt", "content": "later"}),
            )),
        ),
        // It asks the reviewer, and keeps its copy until the answer.
        step(
            "PenTest",
            "written: tests/extra.txt",
            &[],
            Some(("request_info", json!({"question": "Which word?"}))),
        ),
        step(
            "PenTest",
            "Answer to your question:\n\nlater",
            &[],
            Some((
                "run_oracle",
                json!({"command": "git grep --untracked later tests/extra.txt"}),
            )),
        ),
        step("PenTest", "exit_code", &[], None),
    ]
}

/// `PenTrace` first looks at a file with a language server, in the sessions of two tasks.
#[cfg(unix)]
fn look_with_a_server(steps: &mut Vec<Step>) {
    for task in ["T-1", "T-3"] {
        let is_first = |v: &Step| v.agent == "PenTrace" && v.sees == task;
        let index = steps.iter().position(is_first).unwrap();
        steps[index].sees = "a.txt (1 lines)";
        let look = Step {
            agent: "PenTrace",
            sees: task,
            writes: &[],
            call: Some(("outline_file", json!({"file": "a.txt"}))),
        };
        steps.insert(index, look);
    }
}

/// It notes each of its starts in `starts`, next to the project.
#[cfg(unix)]
fn list_a_server(config: &AppContext) {
    let server = include_str!("../../tools/lsp/fake_server.py");
    let note = "open('../starts', 'a').write('x')\n";
    fs::write("../server.py", format!("{note}{server}")).unwrap();
    config.settings.harness.write().language_servers =
        vec![crate::domain::config::settings::LanguageServerConfig {
            command: "python3 ../server.py".into(),
            languages: [("txt".to_string(), "python".to_string())].into(),
            initialization_options: json!({"indexing_secs": 0.0, "has_calls": true}),
        }];
}

fn follow_the_script(config: &AppContext) {
    let mut harness = config.settings.harness.write();
    harness.ask_before = AskBefore::Merge;
    harness.merge_after = MergeAfter::Deliverable;
    // It has one order. See `ahead` for the other way.
    harness.trace_ahead = 0;
}

#[tokio::test]
#[ignore = "run by the test above"]
async fn in_its_own_process() {
    for file in ["a.txt", "b.txt", "c.txt"] {
        fs::write(file, "old").unwrap();
    }
    fs::write(".gitignore", "d.txt\n").unwrap();
    git(&["init", "-b", "main"]).unwrap();
    git(&["config", "user.email", "test@example.com"]).unwrap();
    git(&["config", "user.name", "Test"]).unwrap();
    git(&["config", "core.autocrlf", "false"]).unwrap();
    git(&["add", "-A"]).unwrap();
    assert!(git(&["commit", "-m", "init"]).unwrap().0);

    let dir = project_harness_dir().unwrap();
    crate::infra::harness::workspace::project::keep_out_of_git(Path::new(".")).unwrap();
    fs::create_dir_all(&dir).unwrap();
    let state = r#"{"specs": {"status": "LOCKED", "base_branch": "main"},
        "audit": {"verdict": "GO", "gate": "APPROVED"}, "backlog": {"status": "APPROVED"}}"#;
    fs::write(dir.join("state.json"), state).unwrap();
    let tasks = json!([
        {"id": "T-1", "title": "t", "oracle": "git grep new a.txt"},
        {"id": "T-2", "title": "t", "oracle": "git grep new b.txt"},
        {"id": "T-3", "title": "t", "oracle": "git grep later b.txt"},
    ]);
    let tasks: Vec<_> = serde_json::from_value(tasks).unwrap();
    save_tasks(&dir, &tasks).unwrap();
    let acceptance = DeliverableChange {
        acceptance: Some("git grep later b.txt".into()),
        ..Default::default()
    };
    update_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        acceptance,
    )
    .unwrap();
    // The script has no turn for the summary of the lead.
    fs::create_dir_all(dir.join("deliverables/D-1")).unwrap();
    fs::write(
        dir.join("deliverables/D-1/execution.md"),
        "# Execution of D-1\n",
    )
    .unwrap();

    let problems = Arc::new(Mutex::new(vec![]));
    #[cfg_attr(not(unix), expect(unused_mut, reason = "only changed on Unix"))]
    let mut steps = script();
    #[cfg(unix)]
    look_with_a_server(&mut steps);
    let steps_left = Arc::new(Mutex::new(steps));
    let url = serve(steps_left.clone(), problems.clone());
    let config =
        AppContext::default().with_native_tools(Arc::new(HarnessTools::with_release_hook(
            crate::infra::harness::flow::pipeline::wake_build_on_release,
        )));
    config.conversation.write().client_runtime = Arc::new(crate::infra::client::InfraClientRuntime);
    config.settings.harness.write().test_commands = vec!["git grep".into()];
    config.settings.harness.write().check_commands =
        [("txt".to_string(), "git grep -qv broken b.txt".to_string())].into();
    // There is no one to ask; `merge_after = Deliverable` exercises the per-deliverable review
    // path in `run_deliverables`, then switch back to `Feature` before `check_approval`.
    follow_the_script(&config);
    config.settings.providers.write().clients = serde_json::from_value(json!([{
        "type": "openai", "name": "fake", "api_base": url, "api_key": "x",
        "models": [{"name": "model", "supports_function_calling": true}],
    }]))
    .unwrap();
    config.conversation.write().code_model = Some("fake:model".into());

    #[cfg(unix)]
    list_a_server(&config);
    let result = run_deliverables(&config, create_abort_signal(), None).await;
    #[cfg(unix)]
    assert_eq!(
        fs::read_to_string("../starts").unwrap(),
        "x",
        "the language server starts once for the build, not once for each agent"
    );
    let found = problems.lock().unwrap().clone();
    assert!(found.is_empty(), "{}", found.join("\n"));
    assert!(result.unwrap() && all_tasks_done(&dir).unwrap());
    let built = crate::infra::harness::board::run::deliverable_run(&dir, "D-1").unwrap();
    assert_eq!(
        built.status,
        crate::infra::harness::board::run::DeliverableStatus::Reviewed
    );
    let gaps = crate::infra::harness::board::inbox::load_gaps(&dir).unwrap();
    assert_eq!(gaps[0].from, "D-1", "{gaps:?}");
    assert!(
        !built.base.is_empty() && built.base != built.head,
        "{built:?}"
    );
    assert_eq!(steps_left.lock().unwrap().len(), TESTER_STEPS);

    let (_, log, _) = git(&["log", "--format=%s", "--name-only", "main"]).unwrap();
    let log: Vec<&str> = log.lines().filter(|v| !v.is_empty()).collect();
    let first = ["feat: change", "Cargo.lock", "a.txt", "b.txt"];
    assert_eq!(log[..2], ["feat: change", "b.txt"], "{log:?}");
    assert_eq!(log[2..6], first, "{log:?}");

    // Entering the final review starts its own tests.
    config.settings.harness.write().merge_after = MergeAfter::Feature;
    crate::infra::harness::board::state::set_tester_ran_tests(&dir, false).unwrap();
    check_approval(&config, &dir).await;
    let found = problems.lock().unwrap().clone();
    assert!(found.is_empty(), "{}", found.join("\n"));
    assert_eq!(steps_left.lock().unwrap().len(), 0);
}

/// The branch is approved once the tester has run a test; the list is an
/// allowlist, not a gate.
async fn check_approval(config: &AppContext, dir: &Path) {
    let call = |name: &str, args: Value| ToolCall::new(name.into(), args, Some("id".into()));
    dev_state_mut(&mut config.conversation.write()).pilot = Some("PenCare".into());
    let approve = async |commands: &[&str]| {
        config.settings.harness.write().test_commands =
            commands.iter().map(|v| v.to_string()).collect();
        let calls = vec![call("finish_review", json!({"verdict": "APPROVED"}))];
        let results = eval_tool_calls(config, calls, None).await.unwrap();
        let is_approved = current_review_verdict(dir).unwrap() == Verdict::Approved;
        (is_approved, results[0].output["error"].to_string())
    };
    let passing = "git grep later b.txt";
    let (is_approved, error) = approve(&[passing]).await;
    assert!(!is_approved && error.contains("the tester"), "{error}");

    config.settings.harness.write().test_commands = vec!["git grep".into()];
    let ask = async |arguments: Value| {
        let calls = vec![call("ask_pentest", arguments)];
        let results = eval_tool_calls(config, calls, None).await.unwrap();
        results[0].output.clone()
    };
    let asked = ask(json!({"question": "try T-3"})).await;
    assert_eq!(asked["question"], "Which word?", "{asked}");
    let report = ask(json!({"question": "try T-3", "answer": "later"})).await;
    assert!(report["error"].is_null(), "{report}");
    assert!(
        report["tests_added"]
            .to_string()
            .contains("tests/extra.txt"),
        "{report}"
    );
    assert_eq!(report["tests_run"][0]["exit_code"], 0, "{report}");
    assert!(!Path::new("tests/extra.txt").exists(), "thrown away");
    // A listed command may fail: approval only requires the tester to have run one.
    let (is_approved, error) = approve(&[passing, "git grep nowhere a.txt"]).await;
    assert!(is_approved, "{error}");
    let (is_approved, error) = approve(&[passing]).await;
    assert!(is_approved, "{error}");
}

fn serve(steps: Arc<Mutex<Vec<Step>>>, problems: Arc<Mutex<Vec<String>>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let body = read_body(&stream);
            let mut steps = steps.lock().unwrap();
            let answer = match steps.is_empty() {
                true => Err("one request too many".to_string()),
                false => play(steps.remove(0), &body),
            };
            match answer {
                Ok(delta) => send(&mut stream, "200 OK", delta),
                Err(problem) => {
                    problems.lock().unwrap().push(problem);
                    send(&mut stream, "400 Bad Request", json!({}));
                }
            }
        }
    });
    url
}

fn read_body(stream: &TcpStream) -> Value {
    let mut reader = BufReader::new(stream);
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
    serde_json::from_slice(&body).unwrap()
}

fn send(stream: &mut TcpStream, status: &str, delta: Value) {
    let event = json!({"choices": [{"index": 0, "delta": delta}]});
    let text = format!("data: {event}\n\ndata: [DONE]\n\n");
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n{text}",
        text.len()
    )
    .unwrap();
}

/// Returns what differs from the script, if anything.
fn play(step: Step, body: &Value) -> Result<Value, String> {
    let has_tool = |name: &str| {
        let mut tools = body["tools"].as_array().into_iter().flatten();
        tools.any(|v| v["function"]["name"] == name)
    };
    let agent = match (has_tool("write_outline"), has_tool("report_task")) {
        (true, false) => "PenTrace",
        (false, true) => "PenDev",
        (false, false) if has_tool("edit_file") && has_tool("run_oracle") => "PenTest",
        (false, false) if has_tool("ask_pentest") => "PenCare",
        _ => "another agent",
    };
    let messages = body["messages"].as_array().unwrap();
    let last = messages.last().unwrap()["content"].as_str().unwrap_or("");
    if agent != step.agent || !last.contains(step.sees) {
        return Err(format!(
            "expected {} to see `{}`, got {agent} with:\n{last}",
            step.agent, step.sees
        ));
    }
    for (file, text) in step.writes {
        fs::write(file, text).unwrap();
    }
    let Some((tool, arguments)) = step.call else {
        return Ok(json!({"content": "finished"}));
    };
    Ok(json!({"tool_calls": [{
        "index": 0, "id": format!("call-{}", messages.len()), "type": "function",
        "function": {"name": tool, "arguments": arguments.to_string()},
    }]}))
}
