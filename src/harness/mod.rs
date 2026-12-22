//! The DEV orchestration harness: entering DEV mode, the Git branch it works on, the
//! phase commands.

pub mod agents;
pub mod board;
pub mod decision;
pub mod flow;
pub mod lane;
pub mod logs;
#[cfg(test)]
mod pipeline_tests;
pub mod sandbox;
pub mod workspace;

pub use crate::harness::board::setup::record_repo_state;
pub use crate::harness::flow::entry::enter_dev_mode;
pub use crate::harness::flow::phases::phase_kickoff;
pub use crate::harness::flow::pilot::set_dev_pilot;

/// Shared by every test that changes the cwd, which belongs to the whole process.
#[cfg(test)]
pub static CWD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::CWD_TEST_LOCK;
    use crate::harness::board::setup::ensure_blackboard_file;
    use crate::harness::board::setup::init_blackboard;
    use crate::harness::board::setup::verify_git_integrity;
    use crate::harness::board::state::read_state_file;
    use crate::harness::board::transitions::update_state_typed;
    use crate::harness::flow::entry::apply_orphan_session_choice;
    use crate::harness::workspace::git::repo_fingerprint;
    use crate::utils::timestamp;
    use anyhow::Result;
    use anyhow::bail;
    use std::fs::create_dir_all;
    use std::fs::write;
    use std::path::Path;
    use std::path::PathBuf;
    const PENPEN_BRANCH: &str = "penpen/main";
    use crate::utils::run_command_with_output;

    use std::env;

    /// `apply_phase_command` on an explicit directory, rather than one taken from a
    /// process-wide environment variable.
    fn apply_phase_command_in(dir: &Path, phase: &str) -> Result<()> {
        let specs = dir.join("specs.yaml");
        if !specs.exists() {
            bail!(
                "Blackboard not initialized (`{}` missing).",
                specs.display()
            );
        }
        let phase_files: &[&str] = match phase {
            "specs" => &[],
            "audit" => &["audit.md"],
            "plan" => &["backlog.yaml", "architecture.md"],
            "exec" => &[],
            "review" => &["review.md"],
            other => bail!("Unknown phase command `:{other}`"),
        };
        for f in phase_files {
            if f.ends_with(".yaml") {
                crate::harness::board::backlog::ensure_backlog_file(dir)?;
            } else {
                ensure_blackboard_file(dir, f)?;
            }
        }
        crate::harness::board::folders::clear_explorations(
            &crate::harness::flow::actor::capture(),
            dir,
        );
        let update = |file: &str, updates: &[(&str, &str)]| -> Result<()> {
            update_state_typed(&crate::harness::flow::actor::capture(), dir, file, updates)
        };
        let update_if_exists = |file: &str, updates: &[(&str, &str)]| -> Result<()> {
            if dir.join(file).exists() {
                update(file, updates)?;
            }
            Ok(())
        };
        match phase {
            "specs" => {
                update("specs.yaml", &[("status", "DRAFT")])?;
                update_if_exists("audit.md", &[("gate", "PENDING"), ("verdict", "PENDING")])?;
                update_if_exists("backlog.yaml", &[("status", "DRAFT")])?;
                update_if_exists("review.md", &[("verdict", "PENDING")])?;
            }
            "audit" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("audit.md", &[("verdict", "PENDING"), ("gate", "PENDING")])?;
            }
            "plan" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update_if_exists("audit.md", &[("gate", "APPROVED")])?;
                update("backlog.yaml", &[("status", "DRAFT")])?;
                update_if_exists("review.md", &[("verdict", "PENDING")])?;
            }
            "exec" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("backlog.yaml", &[("status", "APPROVED")])?;
            }
            "review" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("review.md", &[("verdict", "PENDING")])?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    #[test]
    fn apply_phase_command_audit_locks_spec_and_resets_audit() {
        let root = env::temp_dir().join(format!(
            "penpen-phase-test-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("bb");
        init_blackboard(&dir, "main").unwrap();

        apply_phase_command_in(&dir, "audit").unwrap();
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must be LOCKED: {spec_fm:?}"
        );
        let audit_fm = read_state_file(&dir, "audit.md").unwrap();
        assert!(
            audit_fm.contains(&("verdict".to_string(), "PENDING".to_string()))
                && audit_fm.contains(&("gate".to_string(), "PENDING".to_string()))
        );
        assert!(
            !dir.join("exploration.md").exists(),
            "exploration.md is not created (explorations/ directory instead)"
        );

        apply_phase_command_in(&dir, "plan").unwrap();
        assert!(
            dir.join("backlog.yaml").exists(),
            "backlog.yaml created in Phase 3"
        );
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must be LOCKED after the plan: {spec_fm:?}"
        );
        apply_phase_command_in(&dir, "exec").unwrap();
        let backlog_fm = read_state_file(&dir, "backlog.yaml").unwrap();
        assert!(
            backlog_fm.contains(&("status".to_string(), "APPROVED".to_string())),
            "backlog must be APPROVED: {backlog_fm:?}"
        );

        let expl = dir.join("explorations");
        std::fs::create_dir_all(&expl).unwrap();
        std::fs::write(expl.join("q1.md"), "answer").unwrap();
        apply_phase_command_in(&dir, "review").unwrap();
        assert!(expl.is_dir());
        assert_eq!(
            std::fs::read_dir(&expl).unwrap().count(),
            0,
            "explorations/ emptied on phase transition"
        );

        apply_phase_command_in(&dir, "review").unwrap();
        assert!(
            dir.join("review.md").exists(),
            "review.md created in Phase 5"
        );
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must stay LOCKED after the review: {spec_fm:?}"
        );
        apply_phase_command_in(&dir, "specs").unwrap();
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(spec_fm.contains(&("status".to_string(), "DRAFT".to_string())));
        let review_fm = read_state_file(&dir, "review.md").unwrap();
        assert!(review_fm.contains(&("verdict".to_string(), "PENDING".to_string())));

        let _ = std::fs::remove_dir_all(&root);
    }

    fn mk_penpen_repo(root: &Path, name: &str, file_content: &str) -> PathBuf {
        let repo = root.join(name);
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), file_content).unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);
        git_in(&[
            "-C",
            &repo.to_string_lossy(),
            "checkout",
            "-b",
            PENPEN_BRANCH,
        ]);
        write(repo.join("g.txt"), "penpen").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "penpen work"]);
        repo
    }

    #[test]
    fn repo_fingerprint_stable_when_base_branch_advances() {
        let root = env::temp_dir().join(format!(
            "penpen-fp-base-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp1, fp2) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let fp1 = repo_fingerprint().unwrap();
            git_in(&["-C", &repo.to_string_lossy(), "checkout", "main"]);
            write(repo.join("f.txt"), "b").unwrap();
            git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
            git_in(&[
                "-C",
                &repo.to_string_lossy(),
                "commit",
                "-m",
                "advance base",
            ]);
            git_in(&["-C", &repo.to_string_lossy(), "checkout", PENPEN_BRANCH]);
            let fp2 = repo_fingerprint().unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp1, fp2)
        };

        assert_eq!(
            fp1, fp2,
            "base-branch commit must not change the fingerprint"
        );
        assert!(!crate::harness::board::state::repo_changed(
            Some(&fp1),
            &fp2
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repo_fingerprint_differs_for_different_repo_dirs() {
        let root = env::temp_dir().join(format!(
            "penpen-fp-diff-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo_a = mk_penpen_repo(&root, "a", "a");
        let repo_b = mk_penpen_repo(&root, "b", "b");
        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp_a, fp_b) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo_a).unwrap();
            let fp_a = repo_fingerprint().unwrap();
            env::set_current_dir(&repo_b).unwrap();
            let fp_b = repo_fingerprint().unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp_a, fp_b)
        };

        assert_ne!(
            fp_a, fp_b,
            "different repo dirs must yield different fingerprints"
        );
        assert!(crate::harness::board::state::repo_changed(
            Some(&fp_a),
            &fp_b
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_an_explicit_no_unlocks_a_changed_document() {
        use crate::harness::board::state::{Status, record_checksum, spec_state};
        for (answer, expected) in [
            (Some(true), Status::Locked),
            (Some(false), Status::Draft),
            (None, Status::Locked),
        ] {
            let dir =
                env::temp_dir().join(format!("penpen-keep-{answer:?}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            init_blackboard(&dir, "main").unwrap();
            update_state_typed(
                &crate::harness::flow::actor::capture(),
                &dir,
                "specs.yaml",
                &[("status", "LOCKED")],
            )
            .unwrap();
            record_checksum(&dir, "specs.yaml").unwrap();
            write(dir.join("specs.yaml"), "objectives: []\n# changed\n").unwrap();

            let checked = crate::harness::flow::gate::check_blackboard_with(&dir, |_| answer);
            assert_eq!(
                spec_state(&dir).unwrap().status,
                Some(expected),
                "{answer:?}"
            );
            assert_eq!(checked.ok(), answer, "{answer:?}");
            let asks_again = !crate::harness::board::state::changed_files(&dir)
                .unwrap()
                .is_empty();
            assert_eq!(asks_again, answer.is_none(), "{answer:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn an_orphan_session_is_archived_deleted_or_left_alone() {
        for (choice, goes_on) in [
            (Some(0), true),
            (Some(1), true),
            (Some(2), false),
            (None, false),
        ] {
            let dir =
                env::temp_dir().join(format!("penpen-orphan-{choice:?}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            create_dir_all(dir.join("archive/older")).unwrap();
            write(dir.join("specs.yaml"), "objectives: []\n").unwrap();
            let result = apply_orphan_session_choice(&dir, choice).unwrap();
            assert_eq!(result.is_some(), goes_on, "{choice:?}");
            assert_eq!(dir.join("specs.yaml").exists(), !goes_on, "{choice:?}");
            let archives = std::fs::read_dir(dir.join("archive")).unwrap().count();
            assert_eq!(
                archives,
                if choice == Some(0) { 2 } else { 1 },
                "{choice:?}"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn ensure_git_integrity_fails_on_wrong_branch() {
        let root = env::temp_dir().join(format!(
            "penpen-gi-branch-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let git_dir = root.join(".git");
        create_dir_all(&git_dir).unwrap();
        let harness = root.join("harness");
        create_dir_all(&harness).unwrap();
        write(harness.join("specs.yaml"), "objectives: []\n").unwrap();
        let state = "specs:\n  status: DRAFT\n  base_branch: main\n";
        write(harness.join("state.yaml"), state).unwrap();

        let err = verify_git_integrity(&harness, &git_dir, "main").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("main") && msg.contains(PENPEN_BRANCH),
            "expected branch mismatch error, got: {msg}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pilot_api_parameters_follow_code_agents_on_reload() {
        use crate::config::settings::AgentSettings;

        let config = crate::chat::AppContext::default();
        config.settings.harness.write().agents.insert(
            "reviewer".to_string(),
            AgentSettings {
                model: Some("mock:review".to_string()),
                reasoning: Some(serde_json::json!("high")),
                temperature: Some(0.2),
                top_p: Some(0.8),
                ..Default::default()
            },
        );
        crate::harness::flow::pilot::load_pilot_agent_override(&config, "_reviewer");
        {
            let conversation = config.conversation.read();
            let state = crate::harness::flow::dev_state::dev_state(&conversation);
            assert_eq!(state.pilot_model.as_deref(), Some("mock:review"));
            assert_eq!(state.pilot_reasoning, Some(serde_json::json!("high")));
            assert_eq!(state.pilot_temperature, Some(0.2));
            assert_eq!(state.pilot_top_p, Some(0.8));
        }

        // A config reload replaces the shared harness settings; the next turn reloads its pilot.
        config
            .settings
            .harness
            .write()
            .agents
            .insert("reviewer".to_string(), AgentSettings::default());
        crate::harness::flow::pilot::load_pilot_agent_override(&config, "_reviewer");
        let conversation = config.conversation.read();
        let state = crate::harness::flow::dev_state::dev_state(&conversation);
        assert_eq!(state.pilot_model, None);
        assert_eq!(state.pilot_reasoning, None);
        assert_eq!(state.pilot_temperature, None);
        assert_eq!(state.pilot_top_p, None);
    }

    #[test]
    fn a_new_blackboard_starts_from_zero_without_blocking() {
        let config = crate::chat::AppContext::default();
        {
            let mut conversation = config.conversation.write();
            let usage = crate::chat::TokenUsage {
                input_tokens: 5,
                ..Default::default()
            };
            *crate::harness::flow::dev_state::dev_state_mut(&mut conversation)
                .usage
                .lock() = usage.clone();
            conversation.last_turn_usage = Some(usage);
        }
        let (done, is_done) = std::sync::mpsc::channel();
        let shared = config.clone();
        std::thread::spawn(move || {
            crate::harness::flow::pilot::start_afresh(&shared);
            let _ = done.send(());
        });
        let result = is_done.recv_timeout(std::time::Duration::from_secs(5));
        assert!(result.is_ok(), "it waits for a lock that it holds");
        let conversation = config.conversation.read();
        assert_eq!(
            crate::harness::flow::dev_state::dev_state(&conversation)
                .usage_snapshot()
                .input_tokens,
            0
        );
        assert!(conversation.last_turn_usage.is_none());
    }
}
