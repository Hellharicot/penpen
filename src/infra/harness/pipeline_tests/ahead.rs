//! Tasks of one deliverable that all change the same file: each is traced while the one before is
//! built, and only what changed meanwhile is traced again. The script decides who is first.
use super::side_by_side::{Log, serve, set_up_plan, tool};
use crate::base::create_abort_signal;
use crate::infra::harness::board::backlog::{Deliverable, PlannedTask, TaskChange, update_task};
use crate::infra::harness::board::run;
use crate::infra::harness::flow::pipeline::run_deliverables;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::sys::git;

use serde_json::{Value, json};

use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use std::{env, fs, thread};

const FILE: &str = "t-1.txt";

/// `T-4` was read, before `T-3` writes the same file.
static HAS_READ: AtomicBool = AtomicBool::new(false);

/// The folders and the variables belong to the whole process, so each takes its own.
fn run_alone(test: &str) {
    let base = env::temp_dir().join(format!("penpen-ahead-{test}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let repo = base.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let path = format!("infra::harness::pipeline_tests::ahead::{test}");
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", &path, "--ignored", "--nocapture"])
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

#[test]
fn a_task_is_traced_ahead_and_keeps_what_still_holds() {
    run_alone("in_its_own_process");
}

#[test]
fn a_stop_does_not_wait_for_the_trace_and_the_build_goes_on_later() {
    run_alone("stopped_in_its_own_process");
}

fn wait_until(what: &str, is_true: impl Fn() -> bool) {
    for _ in 0..1000 {
        if is_true() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("never: {what}");
}

fn wait_for_outline(task: &str) {
    let dir = project_harness_dir().unwrap();
    wait_until(&format!("{task} is traced"), || {
        run::task_run(&dir, task).is_ok_and(|v| v.outline.is_some())
    });
}

fn edit(from: &str, to: &str) {
    let text = fs::read_to_string(FILE).unwrap();
    assert!(text.contains(from), "{text}");
    fs::write(FILE, text.replacen(from, to, 1)).unwrap();
}

/// The outline of one line, as `PenTrace` finds it.
fn outline(task: &str, line: &str) -> Value {
    let text = fs::read_to_string(FILE).unwrap();
    let at = text.lines().position(|v| v == line).unwrap() + 1;
    tool(
        "write_outline",
        json!({"task_id": task, "files": [FILE], "new_files": [format!("{task}.new")],
            "handoff": [{"file": FILE, "lines": at.to_string(), "why": "to change"}],
            "body": format!("{task} changes `{FILE}:{at}`")}),
    )
}

fn trace(task: &str, last: &str) -> Value {
    let amendment = json!({"task_id": task, "keep_previous": true, "files": [],
        "handoff": [{"file": FILE, "lines": "1"}], "body": format!("{task} sees the new code")});
    if last.contains("Bring the outline up to date") {
        return tool("write_outline", amendment);
    }
    match task {
        "T-1" => outline(task, "one"),
        "T-2" | "T-3" => outline(task, "three"),
        "T-4" => {
            // `T-3` changes this file, and is committed, between this reading and the end of this
            // trace.
            let traced = outline(task, "four");
            HAS_READ.store(true, Ordering::SeqCst);
            let dir = project_harness_dir().unwrap();
            wait_until("T-3 is committed", || {
                run::task_run(&dir, "T-3").is_ok_and(|v| v.status.is_closed())
                    && git(&["log", "-1", "--format=%s"]).is_ok_and(|v| v.1.contains("T-3"))
            });
            traced
        }
        _ => outline(task, "five"),
    }
}

fn develop(task: &str) -> Value {
    match task {
        // Above what T-2 cites, once it is traced: its lines move.
        "T-1" => {
            wait_for_outline("T-2");
            edit("one", "zero\nONE");
        }
        // The line that T-3 cites, which depends on this task.
        "T-2" => {
            wait_for_outline("T-3");
            edit("three", "THREE");
        }
        "T-3" => {
            wait_until("T-4 is read", || HAS_READ.load(Ordering::SeqCst));
            edit("two", "two\nTWO");
        }
        // T-5 is planned again once it is traced.
        "T-4" => {
            wait_for_outline("T-5");
            let change = TaskChange {
                description: Some("another way".into()),
                ..Default::default()
            };
            let actor = crate::infra::harness::runtime::actor::capture();
            update_task(&actor, &project_harness_dir().unwrap(), "T-5", change).unwrap();
            edit("four", "FOUR");
        }
        // Nothing changes for T-6.
        _ => {
            if task == "T-5" {
                wait_for_outline("T-6");
            }
            fs::write(format!("{task}.new"), "new").unwrap();
        }
    }
    tool(
        "report_task",
        json!({"task_id": task, "status": "done", "type": "feat", "title": format!("do {task}"),
            "summary": "x"}),
    )
}

fn answer(agent: &str, first: &str, last: &str) -> Value {
    let task = first.split_once("## Task ").map_or("", |(_, v)| v);
    let task = task.lines().next().unwrap_or_default();
    match agent {
        "PenTrace" => trace(task, last),
        "PenDev" if !last.contains("\"status\":\"done\"") => develop(task),
        _ => json!({"content": "finished"}),
    }
}

fn plan() -> Deliverable {
    let task = |number: usize, needs: &[&str]| PlannedTask {
        id: format!("T-{number}"),
        title: "change".into(),
        oracle: "sh -c 'exit 0'".into(),
        depends_on: needs.iter().map(|v| v.to_string()).collect(),
        ..Default::default()
    };
    Deliverable {
        id: "D-1".into(),
        title: "D-1".into(),
        increment: "I-1".into(),
        covers: vec!["OBJ-1".into()],
        acceptance: "sh -c 'exit 0'".into(),
        tasks: vec![
            task(1, &[]),
            task(2, &["T-1"]),
            task(3, &["T-2"]),
            task(4, &[]),
            task(5, &[]),
            // It has no outline, and does not keep T-6 from being traced while T-5 is built.
            PlannedTask {
                validation_only: true,
                ..task(7, &[])
            },
            task(6, &[]),
        ],
        ..Default::default()
    }
}

#[tokio::test]
#[ignore = "run by the test above"]
async fn in_its_own_process() {
    let dir = project_harness_dir().unwrap();
    let log = Log::default();
    let url = serve(log.clone(), answer);
    let config = set_up_plan(&dir, url, &[plan()]);
    config.settings.harness.write().activity_log = true;
    fs::write(FILE, "one\ntwo\nthree\nfour\nfive\n").unwrap();
    assert!(git(&["commit", "-am", "lines"]).unwrap().0);

    let build = run_deliverables(&config, create_abort_signal(), None);
    let built = tokio::time::timeout(Duration::from_secs(60), build).await;
    assert!(built.expect("the build ends").unwrap());

    let csv = fs::read_to_string(dir.join("logs.csv")).unwrap();
    let fates: Vec<&str> = csv
        .lines()
        .flat_map(|line| line.split(','))
        .filter(|v| v.starts_with("trace_") && *v != "trace_waited")
        .collect();
    let expected = [
        "trace_full",    // T-1 comes first.
        "trace_moved",   // T-2
        "trace_amended", // T-3
        "trace_amended", // T-4 was read while its file changed.
        "trace_full",    // T-5 was planned again.
        "trace_reused",  // T-6
    ];
    assert_eq!(fates, expected, "{csv}");

    let log = log.lock().unwrap();
    let told = |agent: &str, task: &str| -> Vec<&str> {
        let is_asked = |v: &&super::side_by_side::Seen| {
            v.agent == agent
                && format!("\n\n{}", v.first).contains(&format!("\n\n## Task {task}\n"))
        };
        log.iter()
            .filter(is_asked)
            .map(|v| v.last.as_str())
            .collect()
    };
    for (task, traces) in [
        ("T-1", 1),
        ("T-2", 1),
        ("T-3", 2),
        ("T-4", 2),
        ("T-5", 2),
        ("T-6", 1),
    ] {
        assert_eq!(told("PenTrace", task).len(), traces, "{task}");
    }
    assert!(told("PenTrace", "T-2")[0].contains("### Outline of T-1"));
    assert!(told("PenTrace", "T-7").is_empty() && told("PenDev", "T-7").is_empty());
    let sixth = told("PenTrace", "T-6")[0];
    assert!(
        sixth.contains("### Task T-5") && !sixth.contains("T-7"),
        "{sixth}"
    );

    // The lines are those of the code as it is, and so is the code.
    let second = told("PenDev", "T-2")[0];
    assert!(second.contains("T-2 changes `t-1.txt:4`"), "{second}");
    assert!(
        second.contains("`t-1.txt:4-4` — to change\n\n```\nthree\n```"),
        "{second}"
    );
    assert!(
        second.contains("**Changed since this was traced**"),
        "{second}"
    );

    let amendment = told("PenTrace", "T-3")[1];
    assert!(amendment.contains("-three\n+THREE"), "{amendment}");
    assert!(
        amendment.contains("T-3 changes `t-1.txt:4 (changed since)`"),
        "{amendment}"
    );
    assert!(
        amendment.contains("- `t-1.txt`, was 4-4: to change"),
        "{amendment}"
    );
    let third = told("PenDev", "T-3")[0];
    assert!(
        third.contains("T-3 changes") && third.contains("T-3 sees the new code"),
        "{third}"
    );
    assert!(third.contains("`t-1.txt:1-1`\n\n```\nzero\n```"), "{third}");

    let again = told("PenTrace", "T-5")[1];
    assert!(
        again.contains("another way") && !again.contains("T-5 changes"),
        "{again}"
    );

    let last = fs::read_to_string(FILE).unwrap();
    assert_eq!(last, "zero\nONE\ntwo\nTWO\nTHREE\nFOUR\nfive\n");
}

static IS_STUCK: AtomicBool = AtomicBool::new(true);
static ASKED: AtomicUsize = AtomicUsize::new(0);

/// The model stops answering once `T-1` is built and `T-2` traced, at the same time.
fn answer_or_hang(agent: &str, first: &str, last: &str) -> Value {
    let task = first.split_once("## Task ").map_or("", |(_, v)| v);
    let task = task.lines().next().unwrap_or_default();
    let hangs = matches!((agent, task), ("PenDev", "T-1") | ("PenTrace", "T-2"));
    if hangs && IS_STUCK.load(Ordering::SeqCst) {
        ASKED.fetch_add(1, Ordering::SeqCst);
        thread::sleep(Duration::from_secs(30));
    }
    let new = format!("{task}.new");
    match agent {
        "PenTrace" => tool(
            "write_outline",
            json!({"task_id": task, "files": [], "new_files": [new], "handoff": [],
                "body": "create it"}),
        ),
        "PenDev" if !last.contains("\"status\":\"done\"") => {
            fs::write(new, "new").unwrap();
            tool(
                "report_task",
                json!({"task_id": task, "status": "done", "type": "feat", "title": task,
                    "summary": "x"}),
            )
        }
        _ => json!({"content": "finished"}),
    }
}

#[tokio::test]
#[ignore = "run by the test above"]
async fn stopped_in_its_own_process() {
    let dir = project_harness_dir().unwrap();
    let log = Log::default();
    let config = set_up_plan(&dir, serve(log.clone(), answer_or_hang), &[plan()]);
    config.settings.harness.write().trace_ahead = 2;

    let signal = create_abort_signal();
    let stop = async {
        while ASKED.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        signal.set_ctrlc();
    };
    let build = run_deliverables(&config, signal.clone(), None);
    let both = async { tokio::join!(build, stop).0 };
    let stopped = tokio::time::timeout(Duration::from_secs(10), both).await;
    assert!(stopped.expect("it stops at once").is_err());

    IS_STUCK.store(false, Ordering::SeqCst);
    let build = run_deliverables(&config, create_abort_signal(), None);
    let built = tokio::time::timeout(Duration::from_secs(60), build).await;
    assert!(built.expect("it goes on").unwrap());
    let (_, subjects, _) = git(&["log", "--reverse", "--format=%s", "main..work"]).unwrap();
    let expected: Vec<String> = (1..=6).map(|v| format!("feat: T-{v}")).collect();
    assert_eq!(subjects.lines().collect::<Vec<_>>(), expected);
    // Two at most were ahead of the one that was built, and each was only traced once.
    let log = log.lock().unwrap();
    let traces = log.iter().filter(|v| v.agent == "PenTrace").count();
    assert_eq!(traces, 6);
}
