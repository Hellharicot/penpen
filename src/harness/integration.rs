//! Integration tests of the full harness, Phase 1→5.
//!
//! Scenario on a temporary Git repository: bootstrap (`init_blackboard`),
//! Phase 1 (specs LOCKED), Phase 2 (audit GO + gate APPROVED), Phase 3
//! (backlog APPROVED), Phase 4 (`report_task` done with a commit, then
//! `finish_execution`), Phase 5 (review APPROVED, then close with merge +
//! archiving). Each phase checks the state block and the phase deduction; the
//! end checks the final state (merge commit + archived blackboard).
//!
//! Git test constraint: no `std::env::set_current_dir` outside the mutex (it
//! would conflict with the mutexed `with_cwd` of `crate::harness::close`), so
//! the tests use a shared global mutex and absolute paths (`git -C`).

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

    /// **Global** mutex shared with all the other Git test modules
    /// (`crate::harness::close`, `crate::harness::control`, `crate::harness`):
    /// every `set_current_dir` in the tests goes through this same mutex, so
    /// parallel tests cannot interleave.
    fn cwd_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::harness::CWD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `f` (returning a `Result`) in the cwd `dir`, with retries.
    ///
    /// The cwd is process-wide, so a dedicated thread cannot isolate it: `f` runs
    /// in the calling thread under `CWD_TEST_LOCK`, and the cwd is restored
    /// **before** the mutex is released.
    #[allow(dead_code)]
    fn in_thread_cwd<T>(dir: PathBuf, f: impl Fn() -> anyhow::Result<T>) -> anyhow::Result<T> {
        with_cwd(&dir, f)
    }

    /// Runs `f` (returning a `Result`) with the current cwd temporarily replaced
    /// by `dir`. The `CWD_TEST_LOCK` mutex is acquired here. On failure (another
    /// test changed the process-wide cwd in the meantime), it **retries** up to
    /// 20 times with a short delay.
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

    /// One `with_cwd` attempt (mutex + chdir + restore).
    /// The cwd is **forced** to `dir` right before `f`.
    fn with_cwd_once<T>(dir: &Path, f: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
        let _guard = cwd_guard();
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(dir).unwrap();
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let restore = if cwd.exists() { cwd } else { dir.to_path_buf() };
        let _ = std::env::set_current_dir(restore);
        out.unwrap()
    }

    /// `git -C <dir> <args>` (absolute path, never changes the cwd).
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

    /// Temporary Git repository: `main` branch (base) + `penpen` branch created
    /// from `main` (initial harness state after bootstrap).
    /// **Does not take the mutex** (it never changes the cwd).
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

    /// Mock prompter for the blocking tools (no real REPL).
    struct MockPrompter;
    impl UserPrompter for MockPrompter {
        fn prompt(&mut self, _question: &str) -> anyhow::Result<String> {
            Ok("mock answer".to_string())
        }
    }

    /// Runs `f` (returning a `Result`) in the cwd `dir` (global mutex, cwd
    /// restored before release).
    #[allow(dead_code)]
    fn with_cwd_retry<T>(dir: &Path, f: impl Fn() -> anyhow::Result<T>) -> anyhow::Result<T> {
        in_thread_cwd(dir.to_path_buf(), f)
    }

    /// Full Phase 1→5 scenario, closed by merge + archiving.
    /// Every Git operation that depends on the cwd goes through `with_cwd` (mutex
    /// acquired/released for each block).
    #[test]
    fn full_pipeline_phase1_to_phase5_merge_and_archive() {
        let repo = temp_git_repo("full");
        let bb = repo.join("blackboard");

        // --- Bootstrap: blackboard initialized (specs.yaml only), penpen is the current branch ---
        init_blackboard(&bb, "main").unwrap();
        assert!(bb.join("specs.yaml").exists());
        assert!(state_path(&bb).exists(), "state.yaml created at init");
        assert!(
            !bb.join("audit.md").exists(),
            "audit.md not created yet"
        );
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);
        assert_eq!(fm_val(&bb, "specs.yaml", "status"), "DRAFT");
        assert_eq!(fm_val(&bb, "specs.yaml", "base_branch"), "main");

        // --- Phase 1: spec written (body), then LOCKED as `:audit` does ---
        write_body(&bb, "specs.yaml", "objectives: []\n").unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        assert_eq!(fm_val(&bb, "specs.yaml", "status"), "LOCKED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);

        // --- Phase 2: audit.md created on entering the phase ---
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        let transitions = finish_audit(&bb, "GO").unwrap();
        // No automatic transition (empty list).
        assert!(transitions.is_empty());
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(fm_val(&bb, "audit.md", "verdict"), "GO");
        assert_eq!(fm_val(&bb, "audit.md", "gate"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        // --- Phase 3: backlog.yaml + architecture.md created on entry ---
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        // Full Phase 3 chain: architecture APPROVED (set by finish_architecture)
        // before finish_backlog.
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        write_body(
            &bb,
            "architecture.md",
            "# Architecture\n\nKey decisions.\n",
        )
        .unwrap();
        finish_architecture(&bb).unwrap();
        assert_eq!(fm_val(&bb, "architecture.md", "status"), "APPROVED");
        // Tasks live in backlog.yaml.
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
        // Phase 4 was not explicitly started: still in Phase 3.
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        // Manual entry into Phase 4 (`:exec`): fix.md is created and the backlog is
        // APPROVED. The effects of `apply_phase_command("exec")` are applied
        // directly to `bb`.
        crate::harness::ensure_blackboard_file(&bb, "fix.md").unwrap();
        update_state_typed(&bb, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        crate::harness::state::set_active_phase(&bb, "exec").unwrap();
        assert!(bb.join("fix.md").exists());
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);

        // --- Phase 4: tasks done (commit only if dirty) ---
        // The blackboard is inside the repository: commit it to get a clean tree.
        // `mark_task_done` then modifies `backlog.yaml` (tracked) -> the tree is
        // dirty again -> the commit happens.
        with_cwd(&repo, || -> anyhow::Result<()> {
            git_in(&repo, &["add", "-A"]);
            git_in(&repo, &["commit", "-m", "chore: blackboard"]);
            Ok(())
        })
        .unwrap();
        // T-1: mark_task_done modifies backlog.yaml (tracked) -> commit created.
        let tasks_before = crate::harness::backlog::load_backlog(&bb).unwrap();
        assert!(
            tasks_before
                .iter()
                .any(|t| t.id == "T-1"
                    && t.status == crate::harness::backlog::BacklogStatus::Pending),
            "T-1 must be pending"
        );
        let r = with_cwd(&repo, || report_task(&bb, "T-1", "done", "Implement backlog task T-1"))
            .unwrap_or_else(|e| panic!("T-1 done: {e}"));
        assert!(
            r.committed,
            "commit expected (backlog.yaml modified by mark_task_done): {r:?}"
        );
        // T-2: mark_task_done modifies backlog.yaml -> commit created.
        let r = with_cwd(&repo, || report_task(&bb, "T-2", "done", "Add unit tests for task T-2"))
            .unwrap_or_else(|e| panic!("T-2 done: {e}"));
        assert!(r.committed, "commit expected (backlog.yaml modified): {r:?}");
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

        // finish_execution requires every task to be done AND Phase 4 to have been
        // started (fix.md exists).
        let transitions = finish_execution(&bb).unwrap();
        // No automatic transition (empty list).
        assert!(transitions.is_empty());
        // current_phase stays at Phase 4 (truth table) while review is PENDING.
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);

        // --- Phase 5: review.md created on entering the phase ---
        crate::harness::ensure_blackboard_file(&bb, "review.md").unwrap();
        let transitions = finish_review(&bb, "APPROVED").unwrap();
        // No automatic transition (empty list).
        assert!(transitions.is_empty());
        assert_eq!(fm_val(&bb, "review.md", "verdict"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);

        // --- Close: merge penpen -> main + archiving ---
        // The merge runs via `with_cwd` (cwd = repo). `merge_penpen_into_base`
        // does `checkout main` + `merge --no-ff penpen` internally.
        // The blackboard is inside the repository: commit it first so that the
        // working tree is clean.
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
        // The merge happened: `main` contains every commit of `penpen` (the
        // --no-ff merge commit has both parents, so `penpen..main` only counts the
        // merge commit itself).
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
        // Blackboard archived: no files left at the root.
        assert!(!bb.join("specs.yaml").exists(), "specs.yaml archived");

        let _ = fs::remove_dir_all(&repo);
    }

    /// Close variant: abandon (penpen branch deleted + archiving).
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
        // Done task in backlog.yaml.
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

    /// Blocking tools through a mock REPL (no network call, no --serve).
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

    /// `report_task` blocked: escalation #1/#2/#3 (global RAM counter).
    /// No Git repository needed (blocked does not commit), so no cwd mutex.
    #[test]
    fn report_task_blocked_escalation_levels() {
        let repo = temp_dir("blocked");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        // Task in backlog.yaml.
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
        let r2 = report_task(&bb, "T-1", "blocked", "Still blocked after consulting the explorer").unwrap();
        assert_eq!(r2.blocked_count, 2);
        let r3 = report_task(&bb, "T-1", "blocked", "Still blocked after consulting the architect").unwrap();
        assert_eq!(r3.blocked_count, 3);
        // backlog.yaml contains no BLOCKED marker (the counter is RAM-only).
        let backlog = fs::read_to_string(bb.join("backlog.yaml")).unwrap();
        assert!(!backlog.contains("BLOCKED"));
        let _ = fs::remove_dir_all(&repo);
    }

    // =====================================================================
    // Integration tests: Phase 3 / backlog / delegation / archive.
    // =====================================================================

    use crate::harness::assets::{
        HARNESS_ROLES, HARNESS_TOOLS, filter_tools_for_role, harness_role_tool_cap,
    };
    use crate::harness::close::archive_blackboard;
    use crate::harness::delegate::build_delegate_user_message;

    /// Helper: creates a complete backlog task.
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

    /// Full Phase 3 scenario (mocked delegation): planner → dispatch_backlogger →
    /// finish_architecture → add_task → backlog APPROVED → Phase 4. The
    /// `dispatch_backlogger` delegation is mocked (no LLM call): this checks the
    /// chain of locks on the harness side.
    #[test]
    fn phase3_full_chain_planner_to_phase4() {
        let repo = temp_git_repo("p3");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        // Phase 1 → 2 → 3.
        write_body(&bb, "specs.yaml", "objectives: []\n").unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        // Entering Phase 3: architecture.md + backlog.yaml created.
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();

        // (mock) 1st step: architecture.md is written, simulated by write_body +
        // finish_architecture.
        write_body(&bb, "architecture.md", "# Architecture\n\nDecisions.\n").unwrap();
        finish_architecture(&bb).unwrap();
        assert_eq!(fm_val(&bb, "architecture.md", "status"), "APPROVED");

        // (mock) dispatch_backlogger delegation: add_task one by one.
        let mut prompter = MockPrompter;
        let v = eval_control_tool_in(
            &bb,
            &mut prompter,
            "add_task",
            &serde_json::json!({"title": "implement X", "oracle": "cargo test green"}),
        )
        .unwrap();
        assert_eq!(v["task_id"], "T-1");
        let v = eval_control_tool_in(
            &bb,
            &mut prompter,
            "add_task",
            &serde_json::json!({"title": "test X", "depends_on": ["T-1"]}),
        )
        .unwrap();
        assert_eq!(v["task_id"], "T-2");

        // backlog APPROVED: locks OK (specs LOCKED + architecture APPROVED +
        // non-empty backlog) → Phase 4 can be started.
        update_state_typed(&bb, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        assert_eq!(fm_val(&bb, "backlog.yaml", "status"), "APPROVED");
        // Phase 4 was not explicitly started: still in Phase 3.
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::state::set_active_phase(&bb, "exec").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);
        let _ = fs::remove_dir_all(&repo);
    }

    /// `add_task` is locked without `architecture: APPROVED` → explicit error on
    /// the harness side.
    #[test]
    fn add_task_locked_without_architecture_approved() {
        let dir = temp_dir("lock");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        // architecture.md exists but is empty / not approved.
        let err = crate::harness::control::add_task(&bb, "t", "", "", &[], &[], "").unwrap_err();
        assert!(
            err.to_string().contains("architecture: APPROVED"),
            "explicit error expected, got: {err}"
        );
        // Same refusal through the control tool.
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

    /// Archive/`:reload` of backlog.yaml + architecture.md: `archive_blackboard`
    /// moves both with the blackboard, and copying from the archive (same logic as
    /// `:reload`) restores them at the root.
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

        // Archiving (same code as close).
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

        // `:reload`: copy from the archive to the root (same loop as
        // reload_archive, without the interactive REPL).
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

    /// `activity.csv` is archived with the blackboard and restored on `:reload`
    /// (dedicated block, like backlog.yaml/state.yaml).
    #[test]
    fn archive_and_reload_activity_csv() {
        let dir = temp_dir("activity-arch");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::activity::append_activity(
            &bb,
            1000,
            "Phase 1 (Spec)",
            "specifier",
            "llm_round",
            "",
            "round 0",
            "m1",
            10,
            2,
            5,
            17,
            0.001,
        )
        .unwrap();
        crate::harness::activity::append_activity(
            &bb,
            1000,
            "Phase 1 (Spec)",
            "specifier",
            "tool_call",
            "add_spec",
            "{}",
            "",
            0,
            0,
            0,
            0,
            0.0,
        )
        .unwrap();
        assert!(bb.join("activity.csv").exists());

        // Archiving: activity.csv is moved with the blackboard.
        let archive = archive_blackboard(&bb, "2024-06-02T12-00-00").unwrap();
        assert!(
            archive.join("activity.csv").exists(),
            "activity.csv archived"
        );
        assert!(
            !bb.join("activity.csv").exists(),
            "activity.csv moved out of the root"
        );

        // `:reload`: copy from the archive to the root.
        fs::copy(archive.join("activity.csv"), bb.join("activity.csv")).unwrap();
        let content = fs::read_to_string(bb.join("activity.csv")).unwrap();
        assert!(content.starts_with(crate::harness::activity::ACTIVITY_HEADER));
        assert!(content.contains("llm_round") && content.contains("tool_call"));
        assert!(
            content.contains("10,2,5,17,0.001000"),
            "usage logged: {content}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// `llm_round` with mock usage: checks the format of the row (tokens + cost)
    /// written by the instrumentation.
    #[test]
    fn llm_round_row_with_usage() {
        let dir = temp_dir("activity-llm");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::activity::append_activity(
            &bb,
            1000,
            "Phase 4 (Exec)",
            "dev",
            "llm_round",
            "",
            "round 3",
            "dev-model",
            120,
            20,
            30,
            170,
            0.0021,
        )
        .unwrap();
        let tail = crate::harness::activity::read_activity_tail(&bb, 10).unwrap();
        let row = tail.lines().last().unwrap();
        assert!(row.contains(",llm_round,"), "llm_round event: {row}");
        assert!(
            row.ends_with(",120,20,30,170,0.002100"),
            "usage+cost: {row}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// Split review: review.md = global e2e verdict; per-task review in
    /// backlog.yaml[].review via update_task.
    #[test]
    fn split_review_update_task_vs_e2e() {
        let dir = temp_dir("split");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "review.md").unwrap();
        crate::harness::backlog::save_backlog(
            &bb,
            &[
                task(
                    "T-1",
                    "a",
                    crate::harness::backlog::BacklogStatus::Done,
                    vec![],
                ),
                task(
                    "T-2",
                    "b",
                    crate::harness::backlog::BacklogStatus::Pending,
                    vec![],
                ),
            ],
        )
        .unwrap();
        // Per-task review (backlog.yaml[].review) via update_task.
        crate::harness::backlog::update_task(
            &bb,
            "T-1",
            None,
            None,
            Some("OK, clean code"),
            None,
            None,
        )
        .unwrap();
        let tasks = crate::harness::backlog::load_backlog(&bb).unwrap();
        assert_eq!(tasks[0].review.as_deref(), Some("OK, clean code"));
        assert!(tasks[1].review.is_none());
        // review.md stays the global e2e verdict (independent of the tasks).
        finish_review(&bb, "APPROVED").unwrap();
        assert_eq!(fm_val(&bb, "review.md", "verdict"), "APPROVED");
        // The e2e verdict did not leak into the tasks' review field.
        let tasks = crate::harness::backlog::load_backlog(&bb).unwrap();
        assert_eq!(tasks[0].review.as_deref(), Some("OK, clean code"));
        assert!(tasks[1].review.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    /// dispatch_dev/ask_fixer: missing / unknown / non-pending task_id or
    /// unresolved depends_on → error on the harness side; the context is built
    /// from backlog.yaml (no `instructions` field).
    /// Tested through `build_delegate_user_message` with an isolated
    /// PENPEN_HARNESS_DIR + project cwd under CWD_TEST_LOCK.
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

        // Global mutex + env var + project cwd (project_harness_dir reads the cwd).
        let _guard = cwd_guard();
        let prev_harness = std::env::var("PENPEN_HARNESS_DIR").ok();
        unsafe { std::env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&repo).unwrap();

        // Missing task_id → explicit error.
        let err = build_delegate_user_message("dispatch_dev", &serde_json::json!({})).unwrap_err();
        assert!(err.to_string().contains("task_id"), "got: {err}");
        // `instructions` field ignored (no free-form field) → missing task_id.
        let err = build_delegate_user_message(
            "dispatch_dev",
            &serde_json::json!({"instructions": "do X"}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("task_id"), "got: {err}");
        // Unknown task_id → error.
        let err =
            build_delegate_user_message("dispatch_dev", &serde_json::json!({"task_id": "T-99"}))
                .unwrap_err();
        assert!(err.to_string().contains("T-99"), "got: {err}");
        // Non-pending task_id (done) → error.
        let err = build_delegate_user_message("ask_fixer", &serde_json::json!({"task_id": "T-3"}))
            .unwrap_err();
        assert!(err.to_string().contains("done"), "got: {err}");
        // Unresolved depends_on → error.
        let err =
            build_delegate_user_message("dispatch_dev", &serde_json::json!({"task_id": "T-1"}))
                .unwrap_err();
        assert!(err.to_string().contains("T-2"), "got: {err}");
        // Valid task_id (pending, deps resolved) → context from backlog.yaml.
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

    /// dev/fixer do not have `read_tasks` (fail-closed ISP matrix).
    #[test]
    fn dev_fixer_without_read_tasks() {
        for role in ["dev", "fixer"] {
            let cap = harness_role_tool_cap(role);
            assert!(
                !cap.contains(&"read_tasks"),
                "read_tasks must be absent for {role}"
            );
            // The fail-closed filter never exposes it again.
            let mut requested: Vec<&str> = HARNESS_TOOLS.to_vec();
            requested.push("read_tasks");
            assert!(!filter_tools_for_role(role, &requested).contains(&"read_tasks"));
        }
        // Only specifier, backlogger and lead have read_tasks.
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_tasks");
            assert_eq!(
                has,
                role == "specifier" || role == "backlogger" || role == "lead",
                "read_tasks for {role}"
            );
        }
    }

    /// ISP matrix: checks the key invariants again (the full exhaustive test lives
    /// in crate::harness::assets).
    #[test]
    fn isp_matrix_key_invariants() {
        assert_eq!(HARNESS_TOOLS.len(), 39);
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            // read_architecture for every role EXCEPT auditor.
            assert_eq!(
                cap.contains(&"read_architecture"),
                role != "auditor",
                "read_architecture for {role}"
            );
            // write_architecture: planner only.
            assert_eq!(cap.contains(&"write_architecture"), role == "planner");
            // read_plan is not in HARNESS_TOOLS: no cap may contain it.
            assert!(
                !HARNESS_TOOLS.contains(&"read_plan"),
                "read_plan must not be in HARNESS_TOOLS"
            );
            assert!(!cap.contains(&"read_plan"), "read_plan must be absent for {role}");
            // add_task: backlogger only.
            assert_eq!(cap.contains(&"add_task"), role == "backlogger");
            // Delegation is never exposed to non-pilots.
            for t in [
                "ask_explorer",
                "dispatch_backlogger",
                "ask_tester",
                "ask_fixer",
                "dispatch_dev",
            ] {
                let expected = match t {
                    "dispatch_backlogger" => role == "planner",
                    "ask_fixer" | "dispatch_dev" => role == "lead",
                    "ask_explorer" => matches!(role, "auditor" | "planner" | "lead"),
                    "ask_tester" => role == "reviewer",
                    _ => false,
                };
                assert_eq!(cap.contains(&t), expected, "{t} for {role}");
            }
        }
    }

    // =====================================================================
    // Global regression tests.
    // =====================================================================

    /// ISP matrix of 10 roles x 39 tools is up to date: every tool in
    /// HARNESS_TOOLS has a valid embedded schema and every role has a consistent
    /// cap (fail-closed: no tool outside the cap).
    #[test]
    fn isp_matrix_10_roles_x_39_tools_up_to_date() {
        assert_eq!(HARNESS_ROLES.len(), 10);
        assert_eq!(HARNESS_TOOLS.len(), 39);
        for tool in HARNESS_TOOLS {
            assert!(
                crate::harness::assets::harness_tool_schema(tool).is_some_and(|s| !s.is_empty()),
                "tool {tool} has no embedded schema"
            );
        }
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            for tool in HARNESS_TOOLS {
                if cap.contains(&tool) {
                    // Every exposed tool must be a valid native tool.
                    assert!(HARNESS_TOOLS.contains(&tool));
                }
            }
            // Fail-closed: the filter never returns anything outside the cap.
            let all: Vec<&str> = HARNESS_TOOLS.to_vec();
            let kept = filter_tools_for_role(role, &all);
            assert_eq!(kept, cap, "filter != cap for {role}");
        }
    }

    /// BLACKBOARD = 5 files (specs, audit, review, fix, architecture);
    /// explorations live in the `explorations/` directory.
    #[test]
    fn blackboard_has_5_files() {
        assert_eq!(crate::harness::state::BLACKBOARD_FILES.len(), 5);
        assert_eq!(
            crate::harness::state::BLACKBOARD_FILES,
            [
                "specs.yaml",
                "audit.md",
                "review.md",
                "fix.md",
                "architecture.md"
            ]
        );
    }

    /// Full Phase 3 integration scenario with `finish_backlog` and `specs.yaml`:
    /// persist_specs_yaml (OBJ-1) → add_task covering OBJ-1 → finish_backlog sets
    /// backlog: APPROVED → Phase 4.
    #[test]
    fn phase3_finish_backlog_with_specs_yaml_coverage() {
        use crate::harness::specs::{SpecObjective, SpecsYaml, persist_specs_yaml};
        let repo = temp_git_repo("specs-cov");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        // Phase 1 → 2 → 3.
        write_body(&bb, "specs.yaml", "objectives: []\n").unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        // Entering Phase 3.
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        // specs.yaml with one objective, OBJ-1.
        persist_specs_yaml(
            &bb,
            &SpecsYaml {
                objectives: vec![SpecObjective {
                    id: "OBJ-1".into(),
                    title: "objective X".into(),
                    given: String::new(),
                    when: String::new(),
                    then: String::new(),
                    covers: Vec::new(),
                }],
                next_id: 2,
            },
        )
        .unwrap();
        // Architecture approved.
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
        finish_architecture(&bb).unwrap();
        // Task covering OBJ-1.
        let mut prompter = MockPrompter;
        let v = eval_control_tool_in(
            &bb,
            &mut prompter,
            "add_task",
            &serde_json::json!({"title": "implement X", "oracle": "cargo test green", "covers": ["OBJ-1"]}),
        ).unwrap();
        assert_eq!(v["task_id"], "T-1");
        // finish_backlog: all locks OK + OBJ-1 covered → APPROVED.
        let transitions = crate::harness::control::finish_backlog(&bb).unwrap();
        assert!(
            transitions.is_empty(),
            "no automatic transition returned"
        );
        assert_eq!(fm_val(&bb, "backlog.yaml", "status"), "APPROVED");
        // Phase 4 not started: Phase 3; after active_phase=exec: Phase 4.
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::state::set_active_phase(&bb, "exec").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);
        let _ = fs::remove_dir_all(&repo);
    }

    /// finish_backlog refuses if a specs.yaml objective is not covered by any task
    /// (`covers` field).
    #[test]
    fn finish_backlog_rejects_uncovered_specs_yaml_objective() {
        use crate::harness::specs::{SpecObjective, SpecsYaml, persist_specs_yaml};
        let repo = temp_git_repo("uncov");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        write_body(&bb, "specs.yaml", "objectives: []\n").unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        crate::harness::backlog::ensure_backlog_file(&bb).unwrap();
        persist_specs_yaml(
            &bb,
            &SpecsYaml {
                objectives: vec![SpecObjective {
                    id: "OBJ-9".into(),
                    title: "not covered".into(),
                    given: String::new(),
                    when: String::new(),
                    then: String::new(),
                    covers: Vec::new(),
                }],
                next_id: 10,
            },
        )
        .unwrap();
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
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
        let err = crate::harness::control::finish_backlog(&bb).unwrap_err();
        assert!(
            err.to_string().contains("OBJ-9"),
            "uncovered objective expected: {err}"
        );
        // The backlog status was not set to APPROVED.
        assert_ne!(fm_val(&bb, "backlog.yaml", "status"), "APPROVED");
        let _ = fs::remove_dir_all(&repo);
    }

    /// Phase transitions: current_phase truth table over the 5 phases +
    /// EndOfPipeline.
    #[test]
    fn phase_transitions_table() {
        let repo = temp_git_repo("transitions");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        // Initial Phase 1.
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);
        // specs LOCKED → Phase 2.
        write_body(&bb, "specs.yaml", "objectives: []\n").unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);
        // gate APPROVED → Phase 3.
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        // backlog APPROVED + architecture APPROVED + tasks → Phase 4 can be started.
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
        // Phase 4 not started: Phase 3; after active_phase=exec: Phase 4.
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::state::set_active_phase(&bb, "exec").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);
        // review APPROVED → EndOfPipeline.
        crate::harness::ensure_blackboard_file(&bb, "review.md").unwrap();
        finish_review(&bb, "APPROVED").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);
        let _ = fs::remove_dir_all(&repo);
    }

    /// End-to-end integration Phase 1→3→4: the specifier adds two specs
    /// (`add_spec` x2 → `OBJ-1`, `OBJ-2`) and reads them back (`read_specs`),
    /// Phase 3 adds one `add_task` task covering both objectives, then
    /// `finish_backlog` approves (coverage OK) and the phase moves to 4.
    #[test]
    fn integration_phase1_to_phase4_specs_then_backlog_coverage() {
        use crate::harness::specs::{add_spec, read_specs};
        let repo = temp_git_repo("specs-to-exec");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);

        // --- Phase 1: specifier add_spec x2 -> read_specs ---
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
        // Specs LOCKED -> Phase 2.
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);

        // --- Phase 2: audit GO + gate APPROVED -> Phase 3 ---
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        // --- Phase 3: architecture APPROVED, then add_task covers [OBJ-1, OBJ-2] ---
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

        // finish_backlog: coverage OK -> APPROVED -> Phase 4.
        let transitions = crate::harness::control::finish_backlog(&bb).unwrap();
        assert!(
            transitions.is_empty(),
            "no automatic transition returned"
        );
        assert_eq!(fm_val(&bb, "backlog.yaml", "status"), "APPROVED");
        // Phase 4 not started: Phase 3; after active_phase=exec: Phase 4.
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        crate::harness::state::set_active_phase(&bb, "exec").unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);
        let _ = fs::remove_dir_all(&repo);
    }

    /// Phase 3: `finish_backlog` refuses if a specs.yaml objective (`OBJ-2`) is not
    /// covered by any task, and the error lists the OBJ-x not covered.
    #[test]
    fn finish_backlog_refuses_and_lists_uncovered_objectives() {
        use crate::harness::specs::add_spec;
        let repo = temp_git_repo("uncov-list");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        // Phase 1: two specs.
        add_spec(&bb, "covered", "g", "w", "t", &[]).unwrap();
        add_spec(&bb, "not covered", "g", "w", "t", &[]).unwrap();
        update_state_typed(&bb, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        // Phase 2 -> 3.
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);
        // Phase 3: architecture APPROVED + task covering only OBJ-1.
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
        // finish_backlog refuses and lists OBJ-2.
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

    /// Migration of a legacy blackboard: `specs.md` archived as
    /// `specs.md.pre-migration` + `specs.yaml` rebuilt, `plan.md` archived as
    /// `plan.md.pre-migration`, existing backlog kept.
    #[test]
    fn migration_legacy_blackboard() {
        let dir = temp_dir("legacy");
        // Legacy blackboard: specs.md + plan.md + backlog.yaml exist.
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

        // Loading the state triggers the one-shot migrations.
        let state = crate::harness::state::load_state(&dir).unwrap();

        // specs.md -> specs.md.pre-migration + specs.yaml rebuilt.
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
        // plan.md -> plan.md.pre-migration.
        assert!(
            !dir.join("plan.md").exists(),
            "legacy plan.md must be archived"
        );
        assert!(
            dir.join("plan.md.pre-migration").exists(),
            "plan.md.pre-migration archive expected"
        );
        // Existing backlog kept.
        assert!(
            dir.join("backlog.yaml").exists(),
            "existing backlog.yaml kept"
        );
        assert_eq!(
            fs::read_to_string(dir.join("backlog.yaml")).unwrap(),
            "tasks: []\n"
        );
        // The migrated state sets backlog PENDING (legacy plan migration).
        assert_eq!(
            state
                .backlog
                .as_ref()
                .and_then(|s| s.verdict)
                .map(|v| format!("{v:?}")),
            Some("Pending".to_string()),
            "plan.md migration sets backlog PENDING: {state:?}"
        );
        // Idempotence: on a second load, nothing changes.
        let _ = crate::harness::state::load_state(&dir).unwrap();
        assert!(dir.join("specs.md.pre-migration").exists());
        assert!(dir.join("plan.md.pre-migration").exists());
        assert!(dir.join("specs.yaml").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
