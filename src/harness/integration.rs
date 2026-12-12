//! The whole pipeline on temporary Git repositories, from the specs to the merge.
//!
//! The cwd belongs to the process, so any test that changes it takes `CWD_TEST_LOCK`.

#[cfg(test)]
mod tests {

    use crate::harness::close::{CloseAction, CloseOutcome, apply_close_action};
    use crate::harness::control::{
        UserPrompter, eval_control_tool_in, finish_architecture, finish_audit, finish_execution,
        finish_review, report_task,
    };
    use crate::harness::state::{
        Phase, current_phase, read_state_file, state_path, update_state_typed, write_body,
    };
    use crate::harness::{PENPEN_BRANCH, init_blackboard};

    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn cwd_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::harness::CWD_TEST_LOCK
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
    fn full_pipeline_phase1_to_phase5_merge_and_archive() {
        let repo = temp_git_repo("full");
        let bb = repo.join("blackboard");

        init_blackboard(&bb, "main").unwrap();
        assert!(bb.join("specs.yaml").exists());
        assert!(state_path(&bb).exists(), "state.yaml created at init");
        assert!(!bb.join("audit.md").exists(), "audit.md not created yet");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);
        assert_eq!(fm_val(&bb, "specs.yaml", "status"), "DRAFT");
        assert_eq!(fm_val(&bb, "specs.yaml", "base_branch"), "main");

        write_body(&bb, "specs.yaml", "objectives: []\n").unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        assert_eq!(fm_val(&bb, "specs.yaml", "status"), "LOCKED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);

        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        let transitions = finish_audit(&bb, "GO").unwrap();
        assert!(transitions.is_empty());
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(fm_val(&bb, "audit.md", "verdict"), "GO");
        assert_eq!(fm_val(&bb, "audit.md", "gate"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        write_body(&bb, "architecture.md", "# Architecture\n\nKey decisions.\n").unwrap();
        finish_architecture(&bb).unwrap();
        assert_eq!(fm_val(&bb, "architecture.md", "status"), "APPROVED");
        crate::harness::backlog::save_backlog(
            &bb,
            &[
                crate::harness::backlog::BacklogTask {
                    id: "T-1".into(),
                    title: "implement the feature".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                crate::harness::backlog::BacklogTask {
                    id: "T-2".into(),
                    title: "test the feature".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();
        update_state_typed(&bb, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        assert_eq!(fm_val(&bb, "backlog.yaml", "status"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::ensure_blackboard_file(&bb, "fix.md").unwrap();
        update_state_typed(&bb, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        crate::harness::state::set_active_phase(&bb, "exec").unwrap();
        assert!(bb.join("fix.md").exists());
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);

        // The blackboard is inside the repository: commit it first, so that only
        // `report_task` makes the tree dirty.
        with_cwd(&repo, || -> anyhow::Result<()> {
            git_in(&repo, &["add", "-A"]);
            git_in(&repo, &["commit", "-m", "chore: blackboard"]);
            Ok(())
        })
        .unwrap();
        let tasks_before = crate::harness::backlog::load_backlog(&bb).unwrap();
        assert!(
            tasks_before
                .iter()
                .any(|t| t.id == "T-1"
                    && t.status == crate::harness::backlog::BacklogStatus::Pending),
            "T-1 must be pending"
        );
        let r = with_cwd(&repo, || {
            report_task(&bb, "T-1", "done", "Implement backlog task T-1")
        })
        .unwrap_or_else(|e| panic!("T-1 done: {e}"));
        assert!(
            r.committed,
            "commit expected (backlog.yaml modified by mark_task_done): {r:?}"
        );
        let r = with_cwd(&repo, || {
            report_task(&bb, "T-2", "done", "Add unit tests for task T-2")
        })
        .unwrap_or_else(|e| panic!("T-2 done: {e}"));
        assert!(
            r.committed,
            "commit expected (backlog.yaml modified): {r:?}"
        );
        let tasks = crate::harness::backlog::load_backlog(&bb).unwrap();
        assert!(
            tasks
                .iter()
                .all(|t| t.status == crate::harness::backlog::BacklogStatus::Done)
        );
        let (_, log) = git_in(&repo, &["log", "--oneline", PENPEN_BRANCH]);
        assert!(
            log.contains("test(T-2): Add unit tests for task T-2"),
            "Angular commit expected: {log}"
        );

        let transitions = finish_execution(&bb).unwrap();
        assert!(transitions.is_empty());
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);

        crate::harness::ensure_blackboard_file(&bb, "review.md").unwrap();
        let transitions = finish_review(&bb, "APPROVED").unwrap();
        assert!(transitions.is_empty());
        assert_eq!(fm_val(&bb, "review.md", "verdict"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);

        with_cwd(&repo, || -> anyhow::Result<()> {
            git_in(&repo, &["add", "-A"]);
            git_in(&repo, &["commit", "-m", "chore: blackboard final"]);
            Ok(())
        })
        .unwrap();
        let out = with_cwd(&repo, || {
            apply_close_action(&bb, CloseAction::MergeAndClose)
        })
        .unwrap();
        match out {
            CloseOutcome::MergedAndArchived { archive } => {
                assert!(archive.starts_with(bb.join("archive")));
                assert!(archive.join("specs.yaml").exists(), "blackboard archived");
                assert!(
                    archive.join("state.yaml").exists(),
                    "state.yaml archived with the blackboard"
                );
                assert!(
                    archive.join("backlog.yaml").exists(),
                    "backlog.yaml archived with the blackboard"
                );
            }
            other => panic!("expected MergedAndArchived, got {other:?}"),
        }
        // The merge commit has both parents, so `penpen..main` only counts itself.
        let (_, count) = git_in(
            &repo,
            &["rev-list", "--count", &format!("{PENPEN_BRANCH}..main")],
        );
        assert_eq!(
            count.trim(),
            "1",
            "only the merge commit must be ahead of penpen: {count}"
        );
        let (_, merges) = git_in(&repo, &["log", "--merges", "--oneline", "main"]);
        assert!(!merges.is_empty(), "merge commit expected: {merges}");
        let (_, branch) = git_in(&repo, &["branch", "--show-current"]);
        assert!(
            branch == "main" || branch == PENPEN_BRANCH,
            "unexpected branch: {branch}"
        );
        assert!(repo.join("README.md").exists(), "content merged into main");
        assert!(!bb.join("specs.yaml").exists(), "specs.yaml archived");

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn full_pipeline_close_abandon_archives_blackboard() {
        let repo = temp_git_repo("abandon");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        for f in ["audit.md", "review.md"] {
            crate::harness::ensure_blackboard_file(&bb, f).unwrap();
        }
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&bb, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        crate::harness::backlog::save_backlog(
            &bb,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "done".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Done,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        update_state_typed(&bb, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        update_state_typed(&bb, "review.md", &[("verdict", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);

        let out = with_cwd(&repo, || apply_close_action(&bb, CloseAction::Abandon)).unwrap();
        match out {
            CloseOutcome::AbandonedAndArchived { archive } => {
                assert!(archive.join("review.md").exists());
            }
            other => panic!("expected AbandonedAndArchived, got {other:?}"),
        }
        let (ok, _) = git_in(
            &repo,
            &["show-ref", "--verify", "--quiet", "refs/heads/penpen"],
        );
        assert!(!ok, "penpen branch deleted after abandon");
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
    fn report_task_blocked_escalation_levels() {
        let repo = temp_dir("blocked");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        crate::harness::backlog::save_backlog(
            &bb,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        let r1 = report_task(&bb, "T-1", "blocked", "Blocked pending clarification").unwrap();
        assert_eq!(r1.blocked_count, 1);
        assert!(r1.escalation.is_some());
        let r2 = report_task(
            &bb,
            "T-1",
            "blocked",
            "Still blocked after consulting the explorer",
        )
        .unwrap();
        assert_eq!(r2.blocked_count, 2);
        let r3 = report_task(
            &bb,
            "T-1",
            "blocked",
            "Still blocked after consulting the architect",
        )
        .unwrap();
        assert_eq!(r3.blocked_count, 3);
        let backlog = fs::read_to_string(bb.join("backlog.yaml")).unwrap();
        assert!(!backlog.contains("BLOCKED"));
        let _ = fs::remove_dir_all(&repo);
    }

    use crate::harness::close::archive_blackboard;
    use crate::harness::delegate::build_delegate_user_message;

    fn task(
        id: &str,
        title: &str,
        status: crate::harness::backlog::BacklogStatus,
        depends_on: Vec<String>,
    ) -> crate::harness::backlog::BacklogTask {
        crate::harness::backlog::BacklogTask {
            id: id.into(),
            title: title.into(),
            description: format!("desc {id}"),
            oracle: format!("oracle {id}"),
            status,
            depends_on,
            covers: Vec::new(),
            notes: String::new(),
            history: Vec::new(),
            review: None,
        }
    }

    #[test]
    fn add_task_locked_without_architecture_approved() {
        let dir = temp_dir("lock");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        let err = crate::harness::control::add_task(&bb, "t", "", "", &[], &[], "").unwrap_err();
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
            crate::harness::ensure_blackboard_file(&bb, f).unwrap();
        }
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
        crate::harness::backlog::save_backlog(
            &bb,
            &[task(
                "T-1",
                "t",
                crate::harness::backlog::BacklogStatus::Pending,
                vec![],
            )],
        )
        .unwrap();
        assert!(bb.join("backlog.yaml").exists());
        assert!(bb.join("architecture.md").exists());

        let archive = archive_blackboard(&bb, "2024-06-01T12-00-00").unwrap();
        assert!(
            archive.join("backlog.yaml").exists(),
            "backlog.yaml archived"
        );
        assert!(
            archive.join("architecture.md").exists(),
            "architecture.md archived"
        );
        assert!(archive.join("state.yaml").exists(), "state.yaml archived");
        assert!(
            !bb.join("backlog.yaml").exists(),
            "backlog.yaml moved out of the root"
        );
        assert!(
            !bb.join("architecture.md").exists(),
            "architecture.md moved out of the root"
        );

        for name in crate::harness::state::BLACKBOARD_FILES {
            let from = archive.join(name);
            if from.exists() {
                fs::copy(&from, bb.join(name)).unwrap();
            }
        }
        let backlog_from = archive.join(crate::harness::backlog::BACKLOG_FILE);
        if backlog_from.exists() {
            fs::copy(
                &backlog_from,
                bb.join(crate::harness::backlog::BACKLOG_FILE),
            )
            .unwrap();
        }
        let state_from = archive.join("state.yaml");
        if state_from.exists() {
            fs::copy(&state_from, crate::harness::state::state_path(&bb)).unwrap();
        }
        assert!(bb.join("backlog.yaml").exists(), "backlog.yaml reloaded");
        assert!(
            bb.join("architecture.md").exists(),
            "architecture.md reloaded"
        );
        let tasks = crate::harness::backlog::load_backlog(&bb).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "T-1");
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

        let harness_root = root.join("harness");
        let bb = harness_root.join("repo"); // project_name = "repo"
        init_blackboard(&bb, "main").unwrap();
        crate::harness::backlog::save_backlog(
            &bb,
            &[
                task(
                    "T-1",
                    "task one",
                    crate::harness::backlog::BacklogStatus::Pending,
                    vec!["T-2".into()],
                ),
                task(
                    "T-2",
                    "task two",
                    crate::harness::backlog::BacklogStatus::Pending,
                    vec![],
                ),
                task(
                    "T-3",
                    "task three",
                    crate::harness::backlog::BacklogStatus::Done,
                    vec![],
                ),
            ],
        )
        .unwrap();

        let _guard = cwd_guard();
        let prev_harness = std::env::var("PENPEN_HARNESS_DIR").ok();
        unsafe { std::env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&repo).unwrap();

        let err = build_delegate_user_message("dispatch_dev", &serde_json::json!({})).unwrap_err();
        assert!(err.to_string().contains("task_id"), "got: {err}");
        // There is no free-form field: only the `task_id` counts.
        let err = build_delegate_user_message(
            "dispatch_dev",
            &serde_json::json!({"instructions": "do X"}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("task_id"), "got: {err}");
        let err =
            build_delegate_user_message("dispatch_dev", &serde_json::json!({"task_id": "T-99"}))
                .unwrap_err();
        assert!(err.to_string().contains("T-99"), "got: {err}");
        let err = build_delegate_user_message("ask_fixer", &serde_json::json!({"task_id": "T-3"}))
            .unwrap_err();
        assert!(err.to_string().contains("done"), "got: {err}");
        let err =
            build_delegate_user_message("dispatch_dev", &serde_json::json!({"task_id": "T-1"}))
                .unwrap_err();
        assert!(err.to_string().contains("T-2"), "got: {err}");
        let msg =
            build_delegate_user_message("dispatch_dev", &serde_json::json!({"task_id": "T-2"}))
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
        let msg = build_delegate_user_message("ask_fixer", &serde_json::json!({"task_id": "T-2"}))
            .unwrap();
        assert!(msg.contains("T-2"), "ask_fixer same validation: {msg}");

        let _ = std::env::set_current_dir(cwd);
        match prev_harness {
            Some(v) => unsafe { std::env::set_var("PENPEN_HARNESS_DIR", v) },
            None => unsafe { std::env::remove_var("PENPEN_HARNESS_DIR") },
        }
        drop(_guard);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn phase_transitions_table() {
        let repo = temp_git_repo("transitions");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);
        write_body(&bb, "specs.yaml", "objectives: []\n").unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        write_body(&bb, "architecture.md", "# A\n").unwrap();
        finish_architecture(&bb).unwrap();
        crate::harness::backlog::save_backlog(
            &bb,
            &[task(
                "T-1",
                "t",
                crate::harness::backlog::BacklogStatus::Pending,
                vec![],
            )],
        )
        .unwrap();
        update_state_typed(&bb, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::state::set_active_phase(&bb, "exec").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);
        crate::harness::ensure_blackboard_file(&bb, "review.md").unwrap();
        finish_review(&bb, "APPROVED").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn integration_phase1_to_phase4_specs_then_backlog_coverage() {
        use crate::harness::specs::{add_spec, read_specs};
        let repo = temp_git_repo("specs-to-exec");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);

        let id1 = add_spec(&bb, "objective one", "g1", "w1", "t1", &[]).unwrap();
        let id2 = add_spec(&bb, "objective two", "g2", "w2", "t2", &[]).unwrap();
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
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);

        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
        finish_architecture(&bb).unwrap();
        assert_eq!(fm_val(&bb, "architecture.md", "status"), "APPROVED");
        let mut prompter = MockPrompter;
        let v = eval_control_tool_in(
            &bb,
            &mut prompter,
            "add_task",
            &serde_json::json!({"title": "implement both objectives", "oracle": "cargo test green", "covers": ["OBJ-1", "OBJ-2"]}),
        ).unwrap();
        assert_eq!(v["task_id"], "T-1");
        assert_eq!(v["covers"], serde_json::json!(["OBJ-1", "OBJ-2"]));

        let transitions = crate::harness::control::finish_backlog(&bb).unwrap();
        assert!(transitions.is_empty(), "no automatic transition returned");
        assert_eq!(fm_val(&bb, "backlog.yaml", "status"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::state::set_active_phase(&bb, "exec").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn finish_backlog_refuses_and_lists_uncovered_objectives() {
        use crate::harness::specs::add_spec;
        let repo = temp_git_repo("uncov-list");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        add_spec(&bb, "covered", "g", "w", "t", &[]).unwrap();
        add_spec(&bb, "not covered", "g", "w", "t", &[]).unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
        finish_architecture(&bb).unwrap();
        let mut prompter = MockPrompter;
        eval_control_tool_in(
            &bb,
            &mut prompter,
            "add_task",
            &serde_json::json!({"title": "partial task", "covers": ["OBJ-1"]}),
        )
        .unwrap();
        let err = crate::harness::control::finish_backlog(&bb).unwrap_err();
        assert!(
            err.to_string().contains("OBJ-2"),
            "uncovered OBJ-2 expected in the error: {err}"
        );
        assert!(
            !err.to_string().contains("OBJ-1,"),
            "OBJ-1 is covered and must not be listed: {err}"
        );
        assert_ne!(fm_val(&bb, "backlog.yaml", "status"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn migration_legacy_blackboard() {
        let dir = temp_dir("legacy");
        fs::write(
            dir.join("specs.md"),
            "---\nstatus: LOCKED\n---\n# Specs legacy\n",
        )
        .unwrap();
        fs::write(
            dir.join("plan.md"),
            "---\nstatus: APPROVED\n---\n# Plan legacy\n",
        )
        .unwrap();
        fs::write(dir.join("backlog.yaml"), "tasks: []\n").unwrap();

        let state = crate::harness::state::load_state(&dir).unwrap();

        assert!(
            !dir.join("specs.md").exists(),
            "legacy specs.md must be archived"
        );
        assert!(
            dir.join("specs.md.pre-migration").exists(),
            "specs.md.pre-migration archive expected"
        );
        assert!(
            dir.join("specs.yaml").exists(),
            "specs.yaml must be rebuilt"
        );
        assert!(
            !dir.join("plan.md").exists(),
            "legacy plan.md must be archived"
        );
        assert!(
            dir.join("plan.md.pre-migration").exists(),
            "plan.md.pre-migration archive expected"
        );
        assert!(
            dir.join("backlog.yaml").exists(),
            "existing backlog.yaml kept"
        );
        assert_eq!(
            fs::read_to_string(dir.join("backlog.yaml")).unwrap(),
            "tasks: []\n"
        );
        assert_eq!(
            state
                .backlog
                .as_ref()
                .and_then(|s| s.verdict)
                .map(|v| format!("{v:?}")),
            Some("Pending".to_string()),
            "plan.md migration sets backlog PENDING: {state:?}"
        );
        let _ = crate::harness::state::load_state(&dir).unwrap();
        assert!(dir.join("specs.md.pre-migration").exists());
        assert!(dir.join("plan.md.pre-migration").exists());
        assert!(dir.join("specs.yaml").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
