use super::HarnessTools;
use super::backlog_prompt::describe_backlog_change;
use super::checks::is_test_run;
use crate::base::create_abort_signal;
use crate::domain::client::ToolCall;
use crate::domain::config::settings::{AskBefore, Settings};
use crate::domain::harness::decision::Decision as CommitDecision;
use crate::infra::chat::{AppContext, Input, NativeTools, eval_input_calls, eval_tool_calls};
use crate::infra::harness::runtime::approval::{REFUSED, ask_commit};
use crate::infra::harness::runtime::dev_state::dev_state_mut;
use crate::infra::harness::runtime::routing::{Caller, is_caller_asked};
use crate::infra::harness::test_support::CWD_TEST_LOCK;
use crate::infra::sys::git;
use crate::infra::tools::edit::is_edit_tool;
use crate::infra::tools::shell::names_branch;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

fn test_config() -> AppContext {
    AppContext::default().with_native_tools(Arc::new(HarnessTools::default()))
}

fn call(name: &str, args: Value) -> ToolCall {
    ToolCall::new(name.to_string(), args, Some(format!("id-{name}")))
}

#[tokio::test]
async fn harness_tools_wait_for_the_worktree_lock() {
    let worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        started_tx.send(()).unwrap();
        let output = HarnessTools::default()
            .try_eval(&AppContext::default(), &call("read_specs", json!({})), None)
            .await;
        done_tx.send(output.is_some()).unwrap();
    });
    started_rx.await.unwrap();
    tokio::task::yield_now().await;
    assert!(matches!(
        done_rx.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    drop(worktree);
    let completed = tokio::time::timeout(std::time::Duration::from_secs(2), done_rx)
        .await
        .expect("the tool did not resume after the worktree lock was released");
    assert!(completed.unwrap());
    task.await.unwrap();
}

#[tokio::test]
async fn harness_tool_outside_role_cap_is_refused() {
    let config = test_config();
    dev_state_mut(&mut config.conversation.write()).pilot = Some("PenDev".to_string());
    let results = eval_tool_calls(
        &config,
        vec![call("ask_pensearch", json!({"question": "x"}))],
        None,
    )
    .await
    .unwrap();
    assert_eq!(results.len(), 1);
    let err = results[0].output["error"].as_str().unwrap();
    assert!(err.contains("is not a tool of"), "err: {err}");
    assert!(err.contains("ask_pensearch"), "err: {err}");
    assert!(err.contains("PenDev"), "err: {err}");
    assert!(err.contains("Its tools are"), "err: {err}");
}

#[test]
fn an_agent_is_refused_over_what_the_user_changed() {
    in_repository("seen", |_| {
        let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
        crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
        let config = test_config();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let run = |pilot: &str, tool: &str, arguments: Value| {
            dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
            let calls = vec![call(tool, arguments)];
            let results = runtime.block_on(eval_tool_calls(&config, calls, None));
            results.unwrap().remove(0).output
        };
        let spec = |title: &str| json!({"title": title, "given": "g", "when": "w", "then": "t"});
        let added = run("PenSpecs", "add_spec", spec("mine"));
        assert!(added["error"].is_null(), "{added}");
        let path = dir.join("specs.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("mine", "yours")).unwrap();
        let refused = run("PenSpecs", "add_spec", spec("more"));
        assert!(
            refused["changes"].as_str().unwrap().contains("yours"),
            "{refused}"
        );
        let added = run("PenSpecs", "add_spec", spec("more"));
        assert!(added["error"].is_null(), "{added}");
        let specs = std::fs::read_to_string(&path).unwrap();
        assert!(specs.contains("yours") && specs.contains("more"), "{specs}");
        let _ = std::fs::remove_dir_all(dir);
    });
}

#[tokio::test]
async fn other_commands_always_need_the_user() {
    let config = test_config();
    for approval in [AskBefore::Edit, AskBefore::Commit, AskBefore::Merge] {
        config.settings.harness.write().ask_before = approval;
        assert_other_commands_refused(&config).await;
    }
}

async fn assert_other_commands_refused(config: &AppContext) {
    for (pilot, tool) in [(None, "run_write"), (Some("PenFix"), "run_oracle")] {
        dev_state_mut(&mut config.conversation.write()).pilot = pilot.map(str::to_string);
        let line = "echo x | tee /tmp/penpen-teeT > /dev/null && echo done &";
        let calls = vec![call(tool, json!({"command": line}))];
        let results = eval_tool_calls(config, calls, None).await.unwrap();
        assert_eq!(results[0].output["error"], REFUSED, "{tool}");
    }
}

#[test]
fn an_agent_is_told_the_cause_and_what_to_do() {
    in_repository("explained", |dir| {
        std::fs::write(dir.join("a.rs"), "one();\none();\n").unwrap();
        let config = test_config();
        config.settings.harness.write().ask_before = AskBefore::Merge;
        dev_state_mut(&mut config.conversation.write()).pilot = Some("PenDev".to_string());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let error = |tool: &str, args: Value| {
            let calls = vec![call(tool, args)];
            let results = runtime.block_on(eval_tool_calls(&config, calls, None));
            let output = results.unwrap().remove(0).output;
            format!("{} {}", output["error"], output["reason"])
        };
        let edit = |old: &str| json!({"path": "a.rs", "old_text": old, "new_text": "two"});
        let absent = error("edit_file", edit("three"));
        assert!(absent.contains("Copy it exactly"), "{absent}");
        let ambiguous = error("edit_file", edit("one"));
        assert!(ambiguous.contains("add the lines around it"), "{ambiguous}");
        let outside = error("read_specs", json!({}));
        assert!(
            outside.contains("`edit_file`") && outside.contains("`report_task`"),
            "{outside}"
        );
        dev_state_mut(&mut config.conversation.write()).pilot = Some("PenFix".to_string());
        let refused = error("run_oracle", json!({"command": "python3 x.py"}));
        assert!(refused.contains("is not allowed here"), "{refused}");
        assert!(!refused.contains("Try again"), "{refused}");
        let read = error("run_read", json!({"command": "python3 x.py"}));
        assert!(
            read.contains("Try again with the commands listed"),
            "{read}"
        );
    });
}

#[test]
fn a_long_diff_is_read_to_its_end() {
    in_repository("long-diff", |dir| {
        let git = |args: &[&str]| assert!(git(args).unwrap().0, "{args:?}");
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@example.com"]);
        for name in ["a.txt", "m.txt", "z.txt"] {
            std::fs::write(dir.join(name), "old\n").unwrap();
        }
        git(&["add", "."]);
        git(&["commit", "-qm", "x"]);
        let long: String = (0..1500).map(|i| format!("line number {i} é\n")).collect();
        std::fs::write(dir.join("a.txt"), &long).unwrap();
        std::fs::write(dir.join("m.txt"), "middle\n").unwrap();
        std::fs::write(dir.join("z.txt"), "the end\n").unwrap();
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("PenFix".to_string());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let read = |args: Value| {
            let calls = vec![call("get_git_diff", args)];
            runtime
                .block_on(eval_tool_calls(&config, calls, None))
                .unwrap()
                .remove(0)
                .output
        };
        let mut page = read(json!({}));
        assert_eq!(page["files_after"], json!(["m.txt", "z.txt"]), "{page}");
        let mut whole = page["diff"].as_str().unwrap().to_string();
        while let Some(from) = page["next_line"].as_u64() {
            page = read(json!({"from_line": from}));
            whole += page["diff"].as_str().unwrap();
            assert!(whole.len() < 100_000, "{page}");
        }
        let (_, expected, _) = crate::infra::sys::git(&["diff", "HEAD"]).unwrap();
        assert_eq!(whole.trim_end(), expected.trim_end());
        let past = read(json!({"from_line": 99_999}))["error"].to_string();
        assert!(past.contains("lines"), "{past}");
    });
}

#[test]
fn a_skipped_audit_opens_the_plan_and_stays_skipped() {
    use crate::infra::harness::board::state::{Phase, current_phase, read_state_file};
    use crate::infra::harness::board::transitions::update_state_typed;
    in_repository("skipped-audit", |_| {
        let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
        crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
        // Left by the round before.
        crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "audit.md").unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.toml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "audit.md",
            &[("gate", "SKIPPED")],
        )
        .unwrap();
        assert_eq!(current_phase(&dir).unwrap(), Phase::Phase3Plan);
        crate::infra::harness::flow::phases::apply_phase_command("plan").unwrap();
        let audit = read_state_file(&dir, "audit.md").unwrap();
        assert!(
            audit.contains(&("gate".into(), "SKIPPED".into())),
            "{audit:?}"
        );

        let config = test_config();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let run = |pilot: &str, tool: &str, arguments: Value| {
            dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
            let results = eval_tool_calls(&config, vec![call(tool, arguments)], None);
            runtime.block_on(results).unwrap().remove(0).output
        };
        let read = run("PenCare", "read_audit", json!({}));
        assert!(read["content"].is_null(), "an old audit: {read}");
        assert!(read["skipped"].is_string(), "{read}");

        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            &[("status", "APPROVED")],
        )
        .unwrap();
        let deliverable = json!({"title": "all", "covers": ["OBJ-1"], "acceptance": "true"});
        let added = run("PenPlan", "add_deliverable", deliverable);
        assert_eq!(added["deliverable"], "D-1", "{added}");
        let task =
            json!({"deliverable": "D-1", "title": "t", "oracle": "true", "covers": ["OBJ-1"]});
        assert!(run("PenScribe", "add_task", task)["error"].is_null());
        let finished = run("PenPlan", "finish_backlog", json!({}));
        assert!(finished["error"].is_null(), "{finished}");

        std::fs::remove_file(dir.join("audit.md")).unwrap();
        crate::infra::harness::flow::phases::apply_phase_command("specs").unwrap();
        let audit = read_state_file(&dir, "audit.md").unwrap();
        assert!(
            audit.contains(&("gate".into(), "PENDING".into())),
            "{audit:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    });
}

#[test]
fn the_plan_skips_an_audit_without_a_verdict_on_these_specs() {
    use crate::infra::harness::board::state::read_state_file;
    use crate::infra::harness::board::transitions::update_state_typed;
    use crate::infra::harness::flow::phases::apply_phase_command;
    in_repository("plan-without-audit", |_| {
        let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
        crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
        let gate = || {
            let state = read_state_file(&dir, "audit.md").unwrap();
            state.into_iter().find(|v| v.0 == "gate").map(|v| v.1)
        };
        // Straight from the specs: there is no `audit.md`.
        apply_phase_command("plan").unwrap();
        assert_eq!(gate().as_deref(), Some("SKIPPED"));

        apply_phase_command("specs").unwrap();
        apply_phase_command("audit").unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "audit.md",
            &[("verdict", "GO")],
        )
        .unwrap();
        apply_phase_command("plan").unwrap();
        assert_eq!(gate().as_deref(), Some("APPROVED"));

        // That `audit.md` is now of the specs before.
        apply_phase_command("specs").unwrap();
        assert!(dir.join("audit.md").exists());
        apply_phase_command("plan").unwrap();
        assert_eq!(gate().as_deref(), Some("SKIPPED"));
        let _ = std::fs::remove_dir_all(dir);
    });
}

#[test]
fn the_lead_routes_the_task_and_sums_up_the_execution() {
    use crate::infra::harness::agents::lead;
    use crate::infra::harness::board::backlog::{PlannedTask, mark_task_done, save_tasks};
    in_repository("lead-route", |_| {
        let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
        crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
        let task = json!({"id": "T-1", "title": "t", "oracle": "true"});
        let task: PlannedTask = serde_json::from_value(task).unwrap();
        save_tasks(&dir, &[task]).unwrap();
        let config = test_config();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let run = |pilot: &str, tool: &str, arguments: Value| {
            dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
            let results = eval_tool_calls(&config, vec![call(tool, arguments)], None);
            runtime.block_on(results).unwrap().remove(0).output
        };
        let route = |next: &str| json!({"next": next, "instructions": "look at the parser"});

        let refused = run("PenDev", "route_task", route("user"))["error"].to_string();
        assert!(refused.contains("not a tool of"), "{refused}");
        let refused_backlog = run("PenBuild", "read_tasks", json!({}))["error"].to_string();
        assert!(
            refused_backlog.contains("not a tool of"),
            "{refused_backlog}"
        );
        let unknown = run("PenBuild", "route_task", route("tester"))["error"].to_string();
        assert!(unknown.contains("`next`"), "{unknown}");
        assert_eq!(lead::take_route(), None);
        let chosen = run("PenBuild", "route_task", route("PenFix"));
        assert!(chosen["error"].is_null(), "{chosen}");
        assert_eq!(lead::take_route().unwrap().next, lead::Next::Fixer);
        assert_eq!(lead::take_route(), None);
        for delegation in ["dispatch_pendev", "dispatch_penfix"] {
            let error = run("PenBuild", delegation, json!({"task_id": "T-1"}))["error"].to_string();
            assert!(error.contains("not a tool of"), "{delegation}: {error}");
        }

        use crate::infra::harness::board::run;
        let summary = json!({"summary": "# Execution of D-1\n\nT-1 was hard."});
        run::start_deliverable(&dir, "D-1", "base").unwrap();
        let early = run("PenBuild", "finish_execution", summary.clone())["error"].to_string();
        assert!(early.contains("T-1"), "{early}");
        let none = run("PenCare", "read_execution", json!({"deliverable": "D-1"}));
        assert!(none["missing"].is_string(), "{none}");
        mark_task_done(&dir, "T-1").unwrap();
        let done = run("PenBuild", "finish_execution", summary);
        assert_eq!(done["file"], "deliverables/D-1/execution.md", "{done}");
        assert!(!crate::infra::harness::agents::control::execution_approved(&dir).unwrap());
        run::build_and_approve(&dir, "D-1").unwrap();
        assert!(crate::infra::harness::agents::control::execution_approved(&dir).unwrap());
        // Entering the execution again keeps what is finished.
        crate::infra::harness::flow::phases::apply_phase_command("build").unwrap();
        assert!(crate::infra::harness::agents::control::execution_approved(&dir).unwrap());
        let listed = run("PenSpecs", "read_execution", json!({}));
        assert_eq!(listed["deliverables"][0]["summary"], true, "{listed}");
        let read = run("PenSpecs", "read_execution", json!({"deliverable": "D-1"}));
        assert!(read["content"].as_str().unwrap().contains("T-1 was hard."));

        let commits = ["feat(T-1): t".to_string()];
        let request = lead::build_summary_request(&dir, "D-1", &commits, 10_000).unwrap();
        assert!(request.contains("look at the parser"), "{request}");
        assert!(request.contains("feat(T-1): t"), "{request}");
        let plain = lead::plain_summary(&dir, "D-1", true, &commits).unwrap();
        assert!(
            plain.contains("T-1 (done, failed at least once)"),
            "{plain}"
        );
        assert!(plain.contains("accepted by the user"), "{plain}");
        let _ = std::fs::remove_dir_all(dir);
    });
}

#[test]
fn the_planner_reads_the_backlog_and_knows_who_wrote_it() {
    in_repository("planner-backlog", |_| {
        let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
        crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
        crate::infra::harness::board::backlog::ensure_backlog_file(&dir).unwrap();
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("PenPlan".to_string());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let calls = vec![call("read_tasks", json!({}))];
        let read = runtime
            .block_on(eval_tool_calls(&config, calls, None))
            .unwrap();
        assert!(read[0].output["error"].is_null(), "{}", read[0].output);

        let seen = crate::infra::harness::board::seen::Seen::by(&dir, "PenPlan").unwrap();
        let path = dir.join("backlog.toml");
        let write = |line: &str| {
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, text + line).unwrap();
        };
        write("# by the backlogger\n");
        seen.record("dispatch_penscribe").unwrap();
        assert_eq!(seen.take_changes().unwrap(), None);
        write("# by the user\n");
        assert!(seen.refuse("dispatch_penscribe").unwrap().is_some());
        let _ = std::fs::remove_dir_all(dir);
    });
}

/// Runs in a new repository, which is the current folder meanwhile.
fn in_repository(tag: &str, test: impl FnOnce(&Path)) {
    let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
    let dir = std::env::temp_dir().join(format!("penpen-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let previous = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    assert!(git(&["init", "-q"]).unwrap().0);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&dir)));
    std::env::set_current_dir(previous).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn agents_change_files_freely_unless_the_user_checks_each_change() {
    in_repository("free-edits", |dir| {
        std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
        let config = test_config();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let write = |pilot: Option<&str>, approval: AskBefore, path: &str| {
            dev_state_mut(&mut config.conversation.write()).pilot = pilot.map(|v| v.to_string());
            config.settings.harness.write().ask_before = approval;
            let _ = std::fs::remove_file(dir.join(path));
            let calls = vec![call("write_file", json!({"path": path, "content": "x"}))];
            let results = runtime.block_on(eval_tool_calls(&config, calls, None));
            let output = results.unwrap().remove(0).output;
            (dir.join(path).exists(), output.to_string())
        };
        // Tests have no terminal, so what asks is refused.
        for (pilot, approval, path, expected) in [
            (Some("PenDev"), AskBefore::Edit, "a.rs", false),
            (Some("PenDev"), AskBefore::Commit, "a.rs", true),
            (Some("PenDev"), AskBefore::Merge, "a.rs", true),
            (Some("PenDev"), AskBefore::Merge, ".env", false),
            // Without its copy, it changes nothing, not even tests.
            (Some("PenTest"), AskBefore::Merge, "a.rs", false),
            (Some("PenTest"), AskBefore::Commit, "tests/a.rs", false),
            (Some("PenCare"), AskBefore::Merge, "a.rs", false),
            // A chat.
            (None, AskBefore::Merge, "a.rs", false),
        ] {
            let (is_written, output) = write(pilot, approval, path);
            assert_eq!(
                is_written, expected,
                "{pilot:?} {approval:?} {path}: {output}"
            );
        }
    });
}

#[test]
fn nothing_is_committed_without_the_user() {
    in_repository("no-commit", |dir| {
        for name in ["user.name", "user.email"] {
            assert!(git(&["config", name, "t@example.com"]).unwrap().0);
        }
        assert!(
            git(&["commit", "-q", "--allow-empty", "-m", "x"])
                .unwrap()
                .0
        );
        let settings = Settings::default();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let ask = || {
            let decision = ask_commit(&settings, dir, "feat(T-1): x", true);
            runtime.block_on(decision).unwrap()
        };
        let nothing = CommitDecision::Commit {
            is_changed: false,
            viewed: false,
            asked: false,
        };
        assert_eq!(ask(), nothing);
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        assert_eq!(ask(), CommitDecision::Stop);
    });
}

/// Git reads the settings of any folder that looks like a repository, and runs what they say.
#[cfg(unix)]
#[test]
fn git_ignores_the_settings_of_a_folder_made_to_look_like_a_repository() {
    let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
    let dir = std::env::temp_dir().join(format!("penpen-bare-{}", std::process::id()));
    for folder in ["objects", "refs", "wt"] {
        std::fs::create_dir_all(dir.join("sub").join(folder)).unwrap();
    }
    let marker = dir.join("escaped");
    let settings = format!(
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = wt\n\
         \tfsmonitor = \"touch {}; false\"\n",
        marker.display()
    );
    std::fs::write(dir.join("sub/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(dir.join("sub/config"), settings).unwrap();
    let previous = std::env::current_dir().unwrap();
    std::env::set_current_dir(&dir).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let status = || {
        let calls = vec![call("run_read", json!({"command": "cd sub && git status"}))];
        runtime.block_on(eval_tool_calls(&test_config(), calls, None))
    };
    let results = status();
    std::env::set_current_dir(previous).unwrap();
    let has_escaped = marker.exists();
    let _ = std::fs::remove_dir_all(&dir);
    let output = results.unwrap().remove(0).output;
    assert!(!has_escaped, "{output}");
    assert_ne!(output["exit_code"], 0, "{output}");
}

#[tokio::test]
async fn a_command_runs_or_says_why_not() {
    let config = test_config();
    dev_state_mut(&mut config.conversation.write()).pilot = Some("PenDev".to_string());
    for (line, key, expected) in [
        ("echo ok | cat", "output", "ok\n"),
        (
            "echo $(echo no)",
            "error",
            "Command not run: it runs a command inside another one",
        ),
    ] {
        let calls = vec![call("run_read", json!({"command": line}))];
        let results = eval_tool_calls(&config, calls, None).await.unwrap();
        assert_eq!(results[0].output[key], expected, "{line}");
    }
}

#[cfg(unix)]
#[test]
fn agents_do_not_reach_the_folder_of_penpen() {
    in_repository("private", |dir| {
        let folder = dir.join(".penpen/harness");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("specs.toml"), "SECRET plan\n").unwrap();
        std::fs::write(dir.join("seen.txt"), "SECRET seen\n").unwrap();
        let config = test_config();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for line in [
            "cat .penpen/harness/specs.toml",
            "cat .p*/harness/specs.toml",
            "cd .penpen && ls",
            "grep -rn SECRET .",
            "rg --hidden --no-ignore SECRET",
            "rg --hidden --no-ignore -- SECRET .",
        ] {
            let calls = vec![call("run_read", json!({"command": line}))];
            let results = runtime.block_on(eval_tool_calls(&config, calls, None));
            let output = results.unwrap().remove(0).output.to_string();
            assert!(!output.contains("SECRET plan"), "{line}: {output}");
            let has_tool = line.starts_with("grep") || which::which("rg").is_ok();
            assert!(
                !(line.contains("SECRET") && has_tool) || output.contains("SECRET seen"),
                "{line}: {output}"
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn what_tests_leave_running_is_stopped() {
    in_repository("left-running", |dir| {
        let script = "(sleep 1; echo late > late.txt) > /dev/null 2>&1 &\n";
        std::fs::write(dir.join("check.sh"), script).unwrap();
        let config = test_config();
        config.settings.harness.write().test_commands = vec!["sh check.sh".into()];
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let calls = vec![call("run_oracle", json!({"command": "sh check.sh"}))];
        let results = runtime.block_on(eval_tool_calls(&config, calls, None));
        assert_eq!(results.unwrap()[0].output["exit_code"], 0);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(!dir.join("late.txt").exists());
    });
}

#[cfg(unix)]
#[test]
fn the_tester_works_in_its_copy() {
    in_repository("tester", |dir| {
        let commit = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "x",
        ];
        std::fs::create_dir(dir.join("tests")).unwrap();
        std::fs::write(dir.join("tests/old.py"), "assert True\n").unwrap();
        std::fs::write(dir.join("a.py"), "code\n").unwrap();
        assert!(git(&["add", "-A"]).unwrap().0 && git(&commit).unwrap().0);
        let config = test_config();
        config.settings.harness.write().test_commands = vec!["sh -c".into()];
        crate::infra::harness::workspace::project::keep_out_of_git(dir).unwrap();
        let turn = crate::infra::harness::agents::tester_turn::TesterTurn::start(&config).unwrap();
        let config = turn.context();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("PenTest".to_string());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let run = |tool: &str, arguments: Value| {
            let results = eval_tool_calls(&config, vec![call(tool, arguments)], None);
            runtime.block_on(results).unwrap().remove(0).output
        };
        let write = |path: &str| run("write_file", json!({"path": path, "content": "new"}));
        assert!(write("tests/new.py")["error"].is_null());
        for path in ["tests/old.py", "a.py", "b.py"] {
            let error = write(path)["error"].to_string();
            assert!(error.contains("only add tests"), "{path}: {error}");
        }
        let in_project = dir.join("tests/escape.py").display().to_string();
        assert!(write(&in_project)["error"].is_string());
        for tool in [
            "delete_file",
            "move_file",
            "run_write",
            "rename_symbol",
            "my_own_tool",
        ] {
            let error = run(tool, json!({}))["error"].to_string();
            assert!(error.contains("not a tool of"), "{tool}: {error}");
        }
        let line = "sh -c 'echo weaker > tests/old.py; echo $CARGO_TARGET_DIR'";
        let output = run("run_oracle", json!({"command": line}));
        assert_eq!(output["exit_code"], 0, "{output}");
        assert!(
            output["undone"].to_string().contains("tests/old.py"),
            "{output}"
        );
        assert!(output["output"].to_string().contains("build-"), "{output}");

        let mut report = json!({});
        turn.report(&mut report).unwrap();
        assert!(
            report["tests_added"].to_string().contains("tests/new.py"),
            "{report}"
        );
        assert_eq!(report["tests_run"][0]["exit_code"], 0, "{report}");
        assert!(report["warning"].is_null(), "{report}");
        let dir_state = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
        assert!(
            crate::infra::harness::board::state::load_state(&dir_state)
                .unwrap()
                .tester_ran_tests
        );

        let old = std::fs::read_to_string(dir.join("tests/old.py")).unwrap();
        assert_eq!(old, "assert True\n");
        assert!(!dir.join("tests/new.py").exists());

        std::fs::write(dir.join("a.py"), "changed meanwhile\n").unwrap();
        let mut report = json!({});
        turn.report(&mut report).unwrap();
        assert!(report["warning"].is_string(), "{report}");
    });
}

#[tokio::test]
async fn code_tools_are_for_the_roles_that_look_for_code() {
    let config = test_config();
    for (pilot, expected) in [
        ("PenSearch", "No language server is listed"),
        ("PenDev", "is not a tool of"),
    ] {
        dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
        let calls = vec![call("find_symbol", json!({"symbol": "x"}))];
        let results = eval_tool_calls(&config, calls, None).await.unwrap();
        let error = results[0].output["error"].as_str().unwrap();
        assert!(error.contains(expected), "{pilot}: {error}");
    }
    // A server entry with empty `languages` also rejects `outline_file`.
    let empty_lang: crate::domain::config::settings::LanguageServerConfig =
        serde_json::from_value(json!({"command": "x", "languages": {}})).unwrap();
    config.settings.harness.write().language_servers = vec![empty_lang];
    dev_state_mut(&mut config.conversation.write()).pilot = Some("PenSearch".to_string());
    let results = eval_tool_calls(
        &config,
        vec![call("outline_file", json!({"file": "src/main.rs"}))],
        None,
    )
    .await
    .unwrap();
    let error = results[0].output["error"].as_str().unwrap();
    assert!(error.contains("No language server is listed"), "{error}");
}

#[test]
fn roles_and_agents_can_use_the_shared_toolkits() {
    let root = std::env::current_dir().unwrap();
    let names = |settings: &Settings| {
        let toolkits = HarnessTools::default()
            .toolkits(settings, &root)
            .into_iter();
        let names = toolkits.map(|(name, toolkit, declarations)| {
            let declared: Vec<_> = declarations.into_iter().map(|v| v.name).collect();
            assert_eq!(declared, toolkit.tools, "{name}");
            name
        });
        names.collect::<Vec<_>>()
    };
    let settings = Settings::default();
    assert_eq!(names(&settings), ["read", "edit", "shell"]);
    let server = serde_json::from_value(json!({"command": "x", "languages": {"rs": "rust"}}));
    settings.harness.write().language_servers = vec![server.unwrap()];
    assert_eq!(names(&settings), ["read", "edit", "shell", "code"]);

    // Runtime reload of `language_servers` adds and removes the `code` toolkit and declarations.
    let ctx = AppContext::default().with_native_tools(std::sync::Arc::new(HarnessTools::default()));
    ctx.conversation.write().use_tools = Some("code".into());
    let input = Input::from_str(&ctx, "hello", None);
    assert!(
        input.functions().is_empty(),
        "without LSP, `code` must not be advertised"
    );

    let server = serde_json::from_value(json!({"command": "x", "languages": {"rs": "rust"}}));
    ctx.settings.harness.write().language_servers = vec![server.unwrap()];
    let fns = input.functions();
    assert!(
        fns.iter().any(|f| f.name == "load_toolkit"
            && f.parameters
                .properties
                .as_ref()
                .and_then(|p| p.get("name"))
                .and_then(|n| n.enum_value.as_ref())
                .is_some_and(|v| v.contains(&"code".to_string()))),
        "adding LSP at runtime must expose `code` toolkit"
    );

    ctx.settings.harness.write().language_servers.clear();
    assert!(
        input.functions().is_empty(),
        "removing LSP at runtime must remove `code` toolkit and declarations"
    );
}

#[tokio::test]
async fn a_chat_only_has_the_tools_of_its_role() {
    let config = test_config();
    config.conversation.write().use_tools = Some("read".into());
    let input = Input::from_str(&config, "hello", None);
    let run = async |name: &str, line: &str| {
        let calls = vec![call(name, json!({"command": line}))];
        let results = eval_input_calls(&input, calls, create_abort_signal()).await;
        results.unwrap().remove(0).output
    };
    assert_eq!(run("run_read", "echo ok").await["output"], "ok\n");
    for name in ["run_write", "write_file", "read_specs", "finish_review"] {
        let error = run(name, "touch x").await["error"].to_string();
        assert!(error.contains("you have no tool"), "{name}: {error}");
    }
}

#[tokio::test]
async fn nothing_more_runs_after_an_interruption() {
    let signal = create_abort_signal();
    signal.set_ctrlc();
    let calls = vec![call("run_read", json!({"command": "echo no"}))];
    let results = eval_tool_calls(&test_config(), calls, Some(signal))
        .await
        .unwrap();
    assert_eq!(results[0].output["error"], "not run: the user interrupted");
}

#[test]
fn what_makes_a_task_easier_to_finish_needs_approval() {
    let dir = std::env::temp_dir().join(format!("penpen-approval-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let task = json!({"id": "T-1", "title": "t", "oracle": "cargo test a b"});
    let tasks = [serde_json::from_value(task).unwrap()];
    crate::infra::harness::board::backlog::save_tasks(&dir, &tasks).unwrap();
    let change = |tool, mut args: Value| {
        args["task_id"] = "T-1".into();
        describe_backlog_change(&dir, &call(tool, args))
    };
    let reworded = change("update_task", json!({"oracle": "cargo test -- a b"})).unwrap();
    assert!(reworded.contains("from: cargo test a b"), "{reworded}");
    assert!(reworded.contains("to:   cargo test -- a b"), "{reworded}");
    assert!(change("remove_task", json!({})).is_some());
    assert!(change("add_task", json!({"title": "t"})).is_some());
    assert_eq!(
        change("update_task", json!({"oracle": "cargo test a b"})),
        None
    );
    assert_eq!(change("update_task", json!({"notes": "n"})), None);
    assert!(change("update_task", json!({"title": "new"})).is_some());
    assert!(change("update_task", json!({"description": "new"})).is_some());
    assert!(change("update_task", json!({"depends_on": ["T-2"]})).is_some());
    assert!(change("update_task", json!({"covers": ["OBJ-2"]})).is_some());
    assert!(
        change("update_task", json!({"validation_only": true}))
            .unwrap()
            .contains("validation_only")
    );
    assert_eq!(
        change("update_task", json!({"validation_only": false})),
        None
    );
    assert_eq!(change("update_task", json!({"unknown": 1})), None);
    assert_eq!(change("update_task", json!({"depends_on": [42]})), None);
    assert_eq!(change("update_task", json!({"title": "   "})), None);
    crate::infra::harness::board::run::save_outline(
        &dir,
        "T-1",
        crate::infra::harness::board::run::Outline {
            files: vec!["src/lib.rs".into()],
            body: "plan".into(),
            handoff: vec![],
            already_done: false,
            commit: "abc".into(),
            scope_commit: String::new(),
            blobs: Default::default(),
        },
    )
    .unwrap();
    assert_eq!(
        change("update_task", json!({"oracle": "cargo test -- a b"})),
        None
    );
    assert_eq!(change("read_task", json!({})), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_command_that_names_the_branch_of_the_user_is_pointed_out() {
    for (line, expected) in [
        ("git add . && git branch -f master penpen", true),
        ("git push origin HEAD:master", true),
        ("git log masterpiece", false),
        ("git checkout feature/master", false),
        ("echo master", false),
    ] {
        assert_eq!(names_branch(line, "master"), expected, "{line}");
    }
}

#[test]
fn a_review_needs_tests_that_really_ran() {
    // Any oracle run counts, listed in `test_commands` or not: the allowlist only
    // spares the user from approving each command.
    let has_run = |tool: &str, output: Value| is_test_run(tool, &output);
    let passed = || json!({"exit_code": 0});
    assert!(has_run("run_oracle", passed()));
    assert!(has_run(
        "run_oracle",
        json!({"exit_code": 0, "line": "make check"})
    ));
    // Failing tests are a result too: the reviewer decides.
    assert!(has_run("run_oracle", json!({"exit_code": 101})));
    let empty = json!({"exit_code": 5, "no_tests_ran": ["cargo test typo"]});
    assert!(!has_run("run_oracle", empty));
    let denied = json!({"error": "denied"});
    assert!(!has_run("run_oracle", denied));
    assert!(!has_run("run_read", passed()));
}

#[test]
fn all_51_harness_tools_are_dispatched_internally() {
    // Otherwise it would fall through to the external executor.
    for name in crate::domain::harness::assets::HARNESS_TOOLS {
        let internal = crate::infra::harness::agents::control::is_control_tool(name)
            || crate::infra::harness::agents::blackboard_tools::is_blackboard_tool(name)
            || crate::infra::tools::shell::is_oracle_tool(name)
            || crate::infra::harness::agents::delegate::is_delegate_tool(name)
            || is_edit_tool(name)
            || crate::infra::tools::lsp::is_code_tool(name)
            || ["web_search", "web_fetch", "run_check"].contains(&name);
        assert!(internal, "harness tool `{name}` not dispatched internally");
    }
}

#[tokio::test]
async fn a_question_goes_to_the_calling_agent_if_there_is_one() {
    let config = test_config();
    dev_state_mut(&mut config.conversation.write()).pilot = Some("PenFix".to_string());
    let ask = async || {
        let calls = vec![call("request_info", json!({"question": "which file?"}))];
        let results = eval_tool_calls(&config, calls, None).await.unwrap();
        results[0].output.clone()
    };
    let caller = Caller::listen();
    assert!(!is_caller_asked());
    assert!(ask().await["status"].is_string());
    assert!(is_caller_asked());
    assert_eq!(caller.take_question().as_deref(), Some("which file?"));
    // Only the user is left, and tests have no terminal.
    let error = ask().await["error"].as_str().unwrap().to_string();
    assert!(error.contains("request_info"), "{error}");
}

#[test]
fn auto_modes_enforce_test_yes_man_and_yolo_boundaries() {
    use crate::domain::config::settings::AutoMode;

    in_repository("auto-modes", |dir| {
        std::fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1\n").unwrap();
        let config = test_config();
        config.settings.harness.write().ask_before = AskBefore::Edit;
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let run = |mode: AutoMode, tool: &str, args: Value| {
            config.settings.set_auto_mode(mode);
            let results = eval_tool_calls(&config, vec![call(tool, args)], None);
            runtime.block_on(results).unwrap().remove(0).output
        };

        // Test mode: auto-approves unlisted run_oracle, still blocks run_write and git branch commands.
        let ok_oracle = run(
            AutoMode::Test,
            "run_oracle",
            json!({"command": "sh -c 'echo ok'"}),
        );
        assert_eq!(ok_oracle["exit_code"], 0, "{ok_oracle}");
        let denied_write = run(
            AutoMode::Test,
            "run_write",
            json!({"command": "sh -c 'echo w'"}),
        );
        assert!(denied_write["error"].is_string(), "{denied_write}");
        let denied_branch = run(
            AutoMode::Test,
            "run_oracle",
            json!({"command": "git checkout -b nope"}),
        );
        assert!(denied_branch["error"].is_string(), "{denied_branch}");

        // YesMan: auto-approves run_write and safe edits, still blocks sensitive dotfiles and branch commands.
        let ok_write = run(
            AutoMode::YesMan,
            "run_write",
            json!({"command": "sh -c 'echo w'"}),
        );
        assert_eq!(ok_write["exit_code"], 0, "{ok_write}");
        let ok_edit = run(
            AutoMode::YesMan,
            "write_file",
            json!({"path": "a.rs", "content": "fn b() {}\n"}),
        );
        assert!(ok_edit["error"].is_null(), "{ok_edit}");
        let denied_env = run(
            AutoMode::YesMan,
            "write_file",
            json!({"path": ".env", "content": "SECRET=2\n"}),
        );
        assert!(denied_env["error"].is_string(), "{denied_env}");
        let denied_branch_ym = run(
            AutoMode::YesMan,
            "run_write",
            json!({"command": "git switch -c blocked"}),
        );
        assert!(denied_branch_ym["error"].is_string(), "{denied_branch_ym}");

        // YOLO: auto-approves even sensitive paths on the agent side.
        let yolo_env = run(
            AutoMode::Yolo,
            "write_file",
            json!({"path": ".env", "content": "SECRET=3\n"}),
        );
        assert!(yolo_env["error"].is_null(), "{yolo_env}");
    });
}

#[test]
fn task_diff_stats_and_warnings_stay_descriptive_without_ratio_threshold() {
    use super::checks::{classify_numstat_z, task_diff_warnings};
    use crate::domain::harness::commit::CommitType;

    let numstat = "10\t2\tsrc/ui/tui/input/keys.rs\0\
                   120\t3\tsrc/ui/tui/input/tests.rs\0\
                   -\t-\tassets/logo.png\0";
    let stats = classify_numstat_z(numstat, &[("tests/café.rs".into(), 15)]);
    assert_eq!(stats.prod_added, 10);
    assert_eq!(stats.prod_deleted, 2);
    assert_eq!(stats.test_added, 135);
    assert_eq!(stats.test_deleted, 3);

    // No ratio-based "Large test addition" magic threshold.
    assert!(task_diff_warnings(&stats, CommitType::Feat).is_empty());

    let net_delete = classify_numstat_z(
        "10\t0\tsrc/ui/tui/input/keys.rs\x002\t10\tsrc/ui/tui/input/tests.rs\0",
        &[],
    );
    assert!(
        task_diff_warnings(&net_delete, CommitType::Feat)
            .iter()
            .any(|w| w.contains("Net test lines deleted"))
    );

    let test_only = classify_numstat_z("40\t0\tsrc/ui/tui/input/tests.rs\0", &[]);
    assert!(
        task_diff_warnings(&test_only, CommitType::Feat)
            .iter()
            .any(|w| w.contains("only test files"))
    );
    assert!(
        task_diff_warnings(&test_only, CommitType::Test).is_empty(),
        "explicit test commit type should not emit test-only warning"
    );
}
