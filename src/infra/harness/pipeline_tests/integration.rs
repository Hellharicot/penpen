//! The whole pipeline on temporary Git repositories, from the specs to the merge.
//!
//! The cwd belongs to the process, so any test that changes it takes `CWD_TEST_LOCK`.

#[cfg(test)]
mod tests {

    use crate::infra::harness::agents::control::{
        eval_control_tool_in, finish_architecture, finish_audit, finish_execution, finish_review,
        report_task,
    };
    use crate::infra::harness::board::state::{
        Phase, current_phase, read_state_file, state_path, write_body,
    };
    use crate::infra::harness::board::transitions::update_state_typed;
    use crate::infra::harness::flow::close::{CloseAction, CloseOutcome, apply_close_action};
    use crate::infra::harness::runtime::approval::UserPrompter;
    use crate::infra::harness::workspace::setup::init_blackboard;
    const PENPEN_BRANCH: &str = "penpen/main";

    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn cwd_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::infra::harness::test_support::CWD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Retries when another test changed the cwd in the meantime.
    fn with_cwd<T>(dir: &Path, f: impl Fn() -> anyhow::Result<T>) -> anyhow::Result<T> {
        let mut last_err = None;
        for _ in 0..20 {
            let r = with_cwd_once(dir, &f);
            match r {
                Ok(v) => return Ok(v),
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
        Err(last_err.unwrap())
    }

    fn with_cwd_once<T>(dir: &Path, f: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
        let _guard = cwd_guard();
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(dir).unwrap();
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let restore = if cwd.exists() { cwd } else { dir.to_path_buf() };
        let _ = std::env::set_current_dir(restore);
        out.unwrap()
    }

    fn git_in(dir: &Path, args: &[&str]) -> (bool, String) {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(dir).args(args);
        let out = cmd.output().expect("git must be runnable");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string()
                + String::from_utf8_lossy(&out.stderr).trim(),
        )
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-it-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn temp_git_repo(tag: &str) -> PathBuf {
        let dir = temp_dir(tag);
        git_in(&dir, &["init", "-b", "main"]);
        git_in(&dir, &["config", "user.email", "test@example.com"]);
        git_in(&dir, &["config", "user.name", "Test"]);
        fs::write(dir.join("README.md"), "# test project\n").unwrap();
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-m", "chore: init"]);
        git_in(&dir, &["checkout", "-b", PENPEN_BRANCH]);
        dir
    }

    fn fm(dir: &Path, file: &str) -> Vec<(String, String)> {
        read_state_file(dir, file).unwrap()
    }

    fn fm_val(dir: &Path, file: &str, key: &str) -> String {
        fm(dir, file)
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
            .unwrap_or_default()
    }

    struct MockPrompter;
    impl UserPrompter for MockPrompter {
        fn prompt(&mut self, _question: &str) -> anyhow::Result<String> {
            Ok("mock answer".to_string())
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn full_pipeline_phase1_to_phase5_merge_and_archive() {
        let repo = temp_git_repo("full");
        let bb = temp_dir("full-bb");

        init_blackboard(&bb, "main").unwrap();
        assert!(bb.join("specs.toml").exists());
        assert!(state_path(&bb).exists(), "state.json created at init");
        assert!(!bb.join("audit.md").exists(), "audit.md not created yet");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);
        assert_eq!(fm_val(&bb, "specs.toml", "status"), "DRAFT");
        assert_eq!(fm_val(&bb, "specs.toml", "base_branch"), "main");

        write_body(&bb, "specs.toml", "next_id = 1\n").unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "specs.toml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        assert_eq!(fm_val(&bb, "specs.toml", "status"), "LOCKED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);

        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "audit.md").unwrap();
        let transitions = finish_audit(&bb, "GO").unwrap();
        assert!(transitions.is_empty());
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "audit.md",
            &[("gate", "APPROVED")],
        )
        .unwrap();
        assert_eq!(fm_val(&bb, "audit.md", "verdict"), "GO");
        assert_eq!(fm_val(&bb, "audit.md", "gate"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        crate::infra::harness::board::backlog::ensure_backlog_file(&bb).unwrap();
        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "architecture.md")
            .unwrap();
        write_body(&bb, "architecture.md", "# Architecture\n\nKey decisions.\n").unwrap();
        finish_architecture(&bb).unwrap();
        assert_eq!(fm_val(&bb, "architecture.md", "status"), "APPROVED");
        crate::infra::harness::board::backlog::save_tasks(
            &bb,
            &[
                crate::infra::harness::board::backlog::PlannedTask {
                    id: "T-1".into(),
                    title: "implement the feature".into(),
                    description: String::new(),
                    oracle: String::new(),
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    validation_only: false,
                },
                crate::infra::harness::board::backlog::PlannedTask {
                    id: "T-2".into(),
                    title: "test the feature".into(),
                    description: String::new(),
                    oracle: String::new(),
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    validation_only: false,
                },
            ],
        )
        .unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "backlog.toml",
            &[("status", "APPROVED")],
        )
        .unwrap();
        assert_eq!(fm_val(&bb, "backlog.toml", "status"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "backlog.toml",
            &[("status", "APPROVED")],
        )
        .unwrap();
        crate::infra::harness::board::state::set_active_phase(&bb, "build").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Build);

        let tasks_before = crate::infra::harness::board::backlog::load_backlog(&bb).unwrap();
        assert!(
            tasks_before
                .iter()
                .any(|t| t.id == "T-1" && t.status() == TaskStatus::Pending),
            "T-1 must be pending"
        );
        fs::write(repo.join("a.txt"), "a").unwrap();
        let r = with_cwd(&repo, || {
            report_task(&bb, "T-1", "done", "feat", "Implement backlog task T-1", "")
        })
        .unwrap_or_else(|e| panic!("T-1 done: {e}"));
        assert!(r.committed, "commit expected: {r:?}");
        fs::write(repo.join("b.txt"), "b").unwrap();
        let r = with_cwd(&repo, || {
            report_task(
                &bb,
                "T-2",
                "done",
                "test",
                "Add unit tests for task T-2",
                "",
            )
        })
        .unwrap_or_else(|e| panic!("T-2 done: {e}"));
        assert!(r.committed, "commit expected: {r:?}");
        let tasks = crate::infra::harness::board::backlog::load_backlog(&bb).unwrap();
        assert!(tasks.iter().all(|t| t.status() == TaskStatus::Done));
        let (_, log) = git_in(&repo, &["log", "--oneline", PENPEN_BRANCH]);
        assert!(
            log.contains("test: Add unit tests for task T-2"),
            "Angular commit expected: {log}"
        );

        crate::infra::harness::board::run::start_deliverable(&bb, "D-1", "base").unwrap();
        let file = finish_execution(&bb, "# Execution").unwrap();
        assert_eq!(file, "deliverables/D-1/execution.md");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Build);

        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "review.md").unwrap();
        let transitions = finish_review(&bb, "APPROVED").unwrap();
        assert!(transitions.is_empty());
        assert_eq!(fm_val(&bb, "review.md", "verdict"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);

        let out = with_cwd(&repo, || {
            apply_close_action(
                &bb,
                CloseAction::Merge,
                crate::domain::config::settings::History::Tasks,
                Some(true),
                None,
            )
        })
        .unwrap();
        match out {
            CloseOutcome::NewFeature { archive } => {
                assert!(archive.starts_with(bb.join("archive")));
                assert!(archive.join("specs.toml").exists(), "blackboard archived");
                assert!(
                    archive.join("state.json").exists(),
                    "state.json archived with the blackboard"
                );
                assert!(
                    archive.join("backlog.toml").exists(),
                    "backlog.toml archived with the blackboard"
                );
            }
            other => panic!("expected NewFeature, got {other:?}"),
        }
        let (_, merges) = git_in(&repo, &["log", "--merges", "--oneline", "main"]);
        assert!(!merges.is_empty(), "merge commit expected: {merges}");
        // The next feature starts from there.
        let (_, branch) = git_in(&repo, &["branch", "--show-current"]);
        assert_eq!(branch, PENPEN_BRANCH);
        let (_, ahead) = git_in(&repo, &["rev-list", "--count", "main...penpen/main"]);
        assert_eq!(ahead, "0");
        assert!(repo.join("README.md").exists(), "content merged into main");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn blocking_tools_escalate_user_and_request_info_via_mock() {
        let dir = temp_dir("blocking");
        init_blackboard(&dir, "main").unwrap();
        let mut prompter = MockPrompter;
        let v = eval_control_tool_in(
            &dir,
            &mut prompter,
            "escalate_user",
            &serde_json::json!({"message": "msg", "question": "what should I do?"}),
        )
        .unwrap();
        assert_eq!(v["answer"], "mock answer");
        let v = eval_control_tool_in(
            &dir,
            &mut prompter,
            "request_info",
            &serde_json::json!({"question": "info?"}),
        )
        .unwrap();
        assert_eq!(v["answer"], "mock answer");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_blocked_task_stays_pending() {
        let repo = temp_dir("blocked");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::infra::harness::board::backlog::ensure_backlog_file(&bb).unwrap();
        crate::infra::harness::board::backlog::save_tasks(
            &bb,
            &[crate::infra::harness::board::backlog::PlannedTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                validation_only: false,
            }],
        )
        .unwrap();
        let report = report_task(&bb, "T-1", "blocked", "", "", "Missing dependency").unwrap();
        assert!(report.failures >= 1);
        assert!(!report.committed);
        let next = crate::infra::harness::board::backlog::next_pending_task(&bb).unwrap();
        assert_eq!(next.unwrap().id, "T-1");
        let _ = fs::remove_dir_all(&repo);
    }

    use crate::infra::harness::agents::delegate::build_delegate_user_message;
    use crate::infra::harness::board::run::TaskStatus;
    use crate::infra::harness::workspace::archive::archive_session;

    fn task(
        id: &str,
        title: &str,
        status: TaskStatus,
        depends_on: Vec<String>,
    ) -> (
        crate::infra::harness::board::backlog::PlannedTask,
        TaskStatus,
    ) {
        let task = crate::infra::harness::board::backlog::PlannedTask {
            id: id.into(),
            title: title.into(),
            description: format!("desc {id}"),
            oracle: format!("oracle {id}"),
            depends_on,
            covers: Vec::new(),
            notes: String::new(),
            validation_only: false,
        };
        (task, status)
    }

    #[test]
    fn add_task_locked_without_architecture_approved() {
        let dir = temp_dir("lock");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "architecture.md")
            .unwrap();
        crate::infra::harness::board::backlog::ensure_backlog_file(&bb).unwrap();
        let task = crate::infra::harness::board::backlog::planned("", "t", &[]);
        let err = crate::infra::harness::agents::control::add_task(&bb, "D-1", task).unwrap_err();
        assert!(
            err.to_string().contains("architecture: APPROVED"),
            "explicit error expected, got: {err}"
        );
        let mut prompter = MockPrompter;
        let res = eval_control_tool_in(
            &bb,
            &mut prompter,
            "add_task",
            &serde_json::json!({"title": "t"}),
        );
        assert!(res.is_err(), "add_task must be locked: {res:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_and_reload_backlog_and_architecture() {
        let dir = temp_dir("arch");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        for f in ["audit.md", "architecture.md"] {
            crate::infra::harness::board::setup::ensure_blackboard_file(&bb, f).unwrap();
        }
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
        crate::infra::harness::board::backlog::seed_backlog(
            &bb,
            &[task("T-1", "t", TaskStatus::Pending, vec![])],
        )
        .unwrap();
        assert!(bb.join("backlog.toml").exists());
        assert!(bb.join("architecture.md").exists());

        let archive = archive_session(&bb, "2024-06-01T12-00-00").unwrap();
        assert!(
            archive.join("backlog.toml").exists(),
            "backlog.toml archived"
        );
        assert!(
            archive.join("architecture.md").exists(),
            "architecture.md archived"
        );
        assert!(archive.join("state.json").exists(), "state.json archived");
        assert!(
            !bb.join("backlog.toml").exists(),
            "backlog.toml moved out of the root"
        );
        assert!(
            !bb.join("architecture.md").exists(),
            "architecture.md moved out of the root"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dispatch_dev_task_id_validation_and_context_from_backlog() {
        let root = temp_dir("disp");
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "x").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "init"]);

        let bb = repo.join(".penpen/harness");
        init_blackboard(&bb, "main").unwrap();
        crate::infra::harness::board::backlog::seed_backlog(
            &bb,
            &[
                task("T-1", "task one", TaskStatus::Pending, vec!["T-2".into()]),
                task("T-2", "task two", TaskStatus::Pending, vec![]),
                task("T-3", "task three", TaskStatus::Done, vec![]),
            ],
        )
        .unwrap();

        let _guard = cwd_guard();
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&repo).unwrap();

        let err =
            build_delegate_user_message("dispatch_pendev", &serde_json::json!({})).unwrap_err();
        assert!(err.to_string().contains("task_id"), "got: {err}");
        // There is no free-form field: only the `task_id` counts.
        let err = build_delegate_user_message(
            "dispatch_pendev",
            &serde_json::json!({"instructions": "do X"}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("task_id"), "got: {err}");
        let err =
            build_delegate_user_message("dispatch_pendev", &serde_json::json!({"task_id": "T-99"}))
                .unwrap_err();
        assert!(err.to_string().contains("T-99"), "got: {err}");
        let err =
            build_delegate_user_message("dispatch_penfix", &serde_json::json!({"task_id": "T-3"}))
                .unwrap_err();
        assert!(err.to_string().contains("done"), "got: {err}");
        let err =
            build_delegate_user_message("dispatch_pendev", &serde_json::json!({"task_id": "T-1"}))
                .unwrap_err();
        assert!(err.to_string().contains("T-2"), "got: {err}");
        let msg =
            build_delegate_user_message("dispatch_pendev", &serde_json::json!({"task_id": "T-2"}))
                .unwrap();
        assert!(
            msg.contains("T-2") && msg.contains("task two"),
            "ctx: {msg}"
        );
        assert!(
            msg.contains("desc T-2") && msg.contains("oracle T-2"),
            "ctx fields: {msg}"
        );
        assert!(!msg.contains("instructions"), "no free-form field: {msg}");
        let msg =
            build_delegate_user_message("dispatch_penfix", &serde_json::json!({"task_id": "T-2"}))
                .unwrap();
        assert!(msg.contains("T-2"), "dispatch_fixer same validation: {msg}");

        let _ = std::env::set_current_dir(cwd);
        drop(_guard);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn phase_transitions_table() {
        let repo = temp_git_repo("transitions");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);
        write_body(&bb, "specs.toml", "next_id = 1\n").unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "specs.toml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);
        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "audit.md",
            &[("gate", "APPROVED")],
        )
        .unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "architecture.md")
            .unwrap();
        crate::infra::harness::board::backlog::ensure_backlog_file(&bb).unwrap();
        write_body(&bb, "architecture.md", "# A\n").unwrap();
        finish_architecture(&bb).unwrap();
        crate::infra::harness::board::backlog::seed_backlog(
            &bb,
            &[task("T-1", "t", TaskStatus::Pending, vec![])],
        )
        .unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "backlog.toml",
            &[("status", "APPROVED")],
        )
        .unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::infra::harness::board::state::set_active_phase(&bb, "build").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Build);
        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "review.md").unwrap();
        finish_review(&bb, "APPROVED").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn integration_phase1_to_phase4_specs_then_backlog_coverage() {
        use crate::infra::harness::board::specs::{add_spec, read_specs};
        let repo = temp_git_repo("specs-to-exec");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);

        let id1 = add_spec(&bb, "objective one", "g1", "w1", "t1", &[], &[]).unwrap();
        let id2 = add_spec(&bb, "objective two", "g2", "w2", "t2", &[], &[]).unwrap();
        assert_eq!(id1, "OBJ-1");
        assert_eq!(id2, "OBJ-2");
        let specs = read_specs(&bb).unwrap();
        assert_eq!(specs.len(), 2, "read_specs must return both objectives");
        assert!(
            specs
                .iter()
                .any(|o| o.id == "OBJ-1" && o.title == "objective one")
        );
        assert!(
            specs
                .iter()
                .any(|o| o.id == "OBJ-2" && o.title == "objective two")
        );
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "specs.toml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);

        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "audit.md",
            &[("gate", "APPROVED")],
        )
        .unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "architecture.md")
            .unwrap();
        crate::infra::harness::board::backlog::ensure_backlog_file(&bb).unwrap();
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
        finish_architecture(&bb).unwrap();
        assert_eq!(fm_val(&bb, "architecture.md", "status"), "APPROVED");
        let deliverable = crate::infra::harness::board::backlog::Deliverable {
            title: "both objectives".into(),
            covers: vec!["OBJ-1".into(), "OBJ-2".into()],
            acceptance: "cargo test".into(),
            ..Default::default()
        };
        crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            deliverable,
        )
        .unwrap();
        let mut prompter = MockPrompter;
        let v = eval_control_tool_in(
            &bb,
            &mut prompter,
            "add_task",
            &serde_json::json!({"deliverable": "D-1", "title": "implement both objectives", "oracle": "cargo test green", "covers": ["OBJ-1", "OBJ-2"]}),
        ).unwrap();
        assert_eq!(v["task_id"], "T-1");
        assert_eq!(v["covers"], serde_json::json!(["OBJ-1", "OBJ-2"]));

        let transitions = crate::infra::harness::agents::control::finish_backlog(&bb).unwrap();
        assert!(transitions.is_empty(), "no automatic transition returned");
        assert_eq!(fm_val(&bb, "backlog.toml", "status"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::infra::harness::board::state::set_active_phase(&bb, "build").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Build);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn finish_backlog_refuses_and_lists_uncovered_objectives() {
        use crate::infra::harness::board::specs::add_spec;
        let repo = temp_git_repo("uncov-list");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        add_spec(&bb, "covered", "g", "w", "t", &[], &[]).unwrap();
        add_spec(&bb, "not covered", "g", "w", "t", &[], &[]).unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "specs.toml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            "audit.md",
            &[("gate", "APPROVED")],
        )
        .unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::infra::harness::board::setup::ensure_blackboard_file(&bb, "architecture.md")
            .unwrap();
        crate::infra::harness::board::backlog::ensure_backlog_file(&bb).unwrap();
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
        finish_architecture(&bb).unwrap();
        let deliverable = crate::infra::harness::board::backlog::Deliverable {
            title: "the covered one".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "cargo test".into(),
            ..Default::default()
        };
        crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &bb,
            deliverable,
        )
        .unwrap();
        let mut prompter = MockPrompter;
        eval_control_tool_in(
            &bb,
            &mut prompter,
            "add_task",
            &serde_json::json!({"deliverable": "D-1", "title": "partial task", "oracle": "true", "covers": ["OBJ-1"]}),
        )
        .unwrap();
        let err = crate::infra::harness::agents::control::finish_backlog(&bb).unwrap_err();
        assert!(
            err.to_string().contains("OBJ-2"),
            "uncovered OBJ-2 expected in the error: {err}"
        );
        assert!(
            !err.to_string().contains("OBJ-1,"),
            "OBJ-1 is covered and must not be listed: {err}"
        );
        assert_ne!(fm_val(&bb, "backlog.toml", "status"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        let _ = fs::remove_dir_all(&repo);
    }
}
