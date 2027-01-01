//! A task whose command keeps failing in the background: `PenDev` tries again once by itself, then
//! `PenBuild` sends `PenFix`, and the next try has what it found.
use super::side_by_side::{Log, serve, set_up_plan, tool};
use crate::base::create_abort_signal;
use crate::infra::harness::board::backlog::{Deliverable, PlannedTask};
use crate::infra::harness::board::run;
use crate::infra::harness::flow::pipeline::run_deliverables;
use crate::infra::harness::workspace::project::project_harness_dir;

use serde_json::{Value, json};

use std::process::Command;
use std::time::Duration;
use std::{env, fs};

/// The folders and the variables belong to the whole process, so this takes its own.
#[test]
fn pen_fix_comes_before_the_user() {
    let base = env::temp_dir().join(format!("penpen-oracle-failures-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let repo = base.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let test = "infra::harness::pipeline_tests::oracle_failures::in_its_own_process";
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

fn answer(agent: &str, _first: &str, last: &str) -> Value {
    match agent {
        "PenTrace" => tool(
            "write_outline",
            json!({"task_id": "T-1", "files": ["t-1.txt"], "handoff": [], "body": "change it"}),
        ),
        "PenBuild" if !last.contains("end your turn") && last.contains("T-1 failed") => tool(
            "route_task",
            json!({"next": "PenFix", "instructions": "look at the expected word"}),
        ),
        "PenFix" => json!({"content": "The cause: the word is `new`."}),
        "PenDev" if !last.contains("\"status\":\"done\"") => {
            // Only what PenFix found helps. Each try changes something.
            let text = match last {
                v if v.contains("the word is `new`") => "new",
                v if v.contains("failed on the committed snapshot") => "worse",
                _ => "bad",
            };
            fs::write("t-1.txt", text).unwrap();
            tool(
                "report_task",
                json!({"task_id": "T-1", "status": "done", "type": "feat", "title": text,
                    "summary": "x"}),
            )
        }
        _ => json!({"content": "finished"}),
    }
}

#[tokio::test]
#[ignore = "run by the test above"]
async fn in_its_own_process() {
    let dir = project_harness_dir().unwrap();
    let log = Log::default();
    let oracle = "sh -c 'grep -q new t-1.txt'";
    let plan = Deliverable {
        id: "D-1".into(),
        title: "D-1".into(),
        increment: "I-1".into(),
        covers: vec!["OBJ-1".into()],
        acceptance: oracle.into(),
        tasks: vec![PlannedTask {
            id: "T-1".into(),
            title: "change".into(),
            oracle: oracle.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let config = set_up_plan(&dir, serve(log.clone(), answer), &[plan]);
    config.settings.harness.write().async_oracle = true;

    let build = run_deliverables(&config, create_abort_signal(), None);
    let built = tokio::time::timeout(Duration::from_secs(60), build).await;
    assert!(built.expect("nobody has to be asked").unwrap());
    assert!(run::task_run(&dir, "T-1").unwrap().status.is_successful());

    let log = log.lock().unwrap();
    let mut order: Vec<&str> = log
        .iter()
        .map(|v| v.agent.as_str())
        .filter(|v| matches!(*v, "PenDev" | "PenBuild" | "PenFix"))
        .collect();
    order.dedup();
    assert_eq!(order, ["PenDev", "PenBuild", "PenFix", "PenDev"]);
    let tries = log
        .iter()
        .filter(|v| v.agent == "PenDev" && !v.last.contains("\"status\":\"done\""));
    assert_eq!(tries.count(), 3);
    let fixer = log.iter().find(|v| v.agent == "PenFix").unwrap();
    assert!(
        fixer.last.contains("look at the expected word"),
        "{}",
        fixer.last
    );
    assert!(fixer.last.contains("## Failed attempt 2"), "{}", fixer.last);
}
