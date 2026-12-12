//! Closing the pipeline after the review: merge, go back to the specs or abandon, then
//! archive the blackboard.

use crate::harness::state::{
    BLACKBOARD_FILES, Verdict, read_state_file, simple_state, update_state_typed,
};
use crate::harness::{PENPEN_BRANCH, timestamp};

use anyhow::{Context, Result, bail};
use std::fs::create_dir_all;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    MergeAndClose,
    BackToSpecs,
    Abandon,
}

/// In the order the menu shows them.
pub fn verdict_options(verdict: Verdict) -> Vec<CloseAction> {
    match verdict {
        Verdict::Approved => vec![
            CloseAction::MergeAndClose,
            CloseAction::BackToSpecs,
            CloseAction::Abandon,
        ],
        Verdict::ChangesRequested => vec![
            CloseAction::BackToSpecs,
            CloseAction::MergeAndClose,
            CloseAction::Abandon,
        ],
        _ => vec![],
    }
}

pub fn close_action_label(action: CloseAction) -> &'static str {
    match action {
        CloseAction::MergeAndClose => "Merge `penpen` into the base branch and close",
        CloseAction::BackToSpecs => "Go back to Phase 1 (:specs) with review.md",
        CloseAction::Abandon => "Abandon and exit to :chat",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseOutcome {
    MergedAndArchived {
        archive: PathBuf,
    },
    /// `specs.yaml` is a draft again and the later gates are reset; `review.md` is kept.
    BackToPhase1,
    AbandonedAndArchived {
        archive: PathBuf,
    },
}

pub fn apply_close_action(dir: &Path, action: CloseAction) -> Result<CloseOutcome> {
    let fm = read_state_file(dir, "specs.yaml")?;
    let base_branch = fm
        .iter()
        .find(|(k, _)| k == "base_branch")
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "main".to_string());

    match action {
        CloseAction::BackToSpecs => {
            update_state_typed(dir, "specs.yaml", &[("status", "DRAFT")])?;
            update_state_typed(
                dir,
                "audit.md",
                &[("verdict", "PENDING"), ("gate", "PENDING")],
            )?;
            update_state_typed(dir, "backlog.yaml", &[("status", "DRAFT")])?;
            // An approved review would still mean the end of the pipeline.
            update_state_typed(dir, "review.md", &[("verdict", "PENDING")])?;
            Ok(CloseOutcome::BackToPhase1)
        }
        CloseAction::MergeAndClose => {
            merge_penpen_into_base(&base_branch)?;
            let archive = archive_blackboard(dir, &timestamp())?;
            Ok(CloseOutcome::MergedAndArchived { archive })
        }
        CloseAction::Abandon => {
            delete_penpen_branch(&base_branch)?;
            let archive = archive_blackboard(dir, &timestamp())?;
            Ok(CloseOutcome::AbandonedAndArchived { archive })
        }
    }
}

/// A conflict aborts the merge: it is never resolved automatically.
pub fn merge_penpen_into_base(base_branch: &str) -> Result<()> {
    git(&["checkout", base_branch])?;
    let (ok, _, stderr) = git(&[
        "merge",
        "--no-ff",
        PENPEN_BRANCH,
        "-m",
        &format!("Merge branch '{PENPEN_BRANCH}' into {base_branch}"),
    ])
    .map_err(|e| e.context("merge"))?;
    if !ok {
        let _ = git(&["merge", "--abort"]);
        bail!(
            "Conflict while merging `{PENPEN_BRANCH}` into `{base_branch}`: merge cancelled (`git merge --abort`), no automatic resolution. Resolve the conflict manually. Details: {}",
            stderr.trim()
        );
    }
    Ok(())
}

pub fn delete_penpen_branch(base_branch: &str) -> Result<()> {
    git(&["checkout", base_branch])?;
    let (ok, _, stderr) = git(&["branch", "-D", PENPEN_BRANCH])?;
    if !ok {
        bail!(
            "Failed to delete branch `{PENPEN_BRANCH}`: {}",
            stderr.trim()
        );
    }
    Ok(())
}

pub fn archive_blackboard(dir: &Path, ts: &str) -> Result<PathBuf> {
    let dest = dir.join("archive").join(ts);
    create_dir_all(&dest).with_context(|| format!("Unable to create `{}`", dest.display()))?;
    if !dir.join("specs.yaml").exists() {
        bail!(
            "Blackboard file `specs.yaml` missing in `{}`: unable to archive",
            dir.display()
        );
    }
    for name in BLACKBOARD_FILES {
        let src = dir.join(name);
        if src.exists() {
            std::fs::rename(&src, dest.join(name))
                .with_context(|| format!("Unable to move `{name}` to archive"))?;
        }
    }
    let backlog_src = dir.join(crate::harness::backlog::BACKLOG_FILE);
    if backlog_src.exists() {
        std::fs::rename(
            &backlog_src,
            dest.join(crate::harness::backlog::BACKLOG_FILE),
        )
        .with_context(|| "Unable to move `backlog.yaml` to archive".to_string())?;
    }
    let state_src = crate::harness::state::state_path(dir);
    if state_src.exists() {
        std::fs::rename(&state_src, dest.join("state.yaml"))
            .with_context(|| "Unable to move `state.yaml` to archive".to_string())?;
    }
    let activity_src = dir.join(crate::harness::activity::ACTIVITY_FILE);
    if activity_src.exists() {
        std::fs::rename(
            &activity_src,
            dest.join(crate::harness::activity::ACTIVITY_FILE),
        )
        .with_context(|| "Unable to move `activity.csv` to archive".to_string())?;
    }
    Ok(dest)
}

pub fn blackboard_root_is_empty(dir: &Path) -> bool {
    BLACKBOARD_FILES.iter().all(|n| !dir.join(n).exists())
        && !dir.join(crate::harness::backlog::BACKLOG_FILE).exists()
        && !dir.join(crate::harness::activity::ACTIVITY_FILE).exists()
}

pub fn current_review_verdict(dir: &Path) -> Result<Verdict> {
    Ok(simple_state(dir, "review.md")?
        .verdict
        .unwrap_or(Verdict::Pending))
}

fn git(args: &[&str]) -> Result<(bool, String, String)> {
    crate::utils::run_command_with_output("git", args, None)
        .with_context(|| format!("Unable to run `git {}`", args.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::{
        CloseAction, CloseOutcome, PENPEN_BRANCH, Path, apply_close_action, archive_blackboard,
        merge_penpen_into_base, read_state_file, update_state_typed,
    };
    use crate::harness::state::{Phase, current_phase, write_blackboard_file};
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-close-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_bb(dir: &Path, base_branch: &str) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            &format!("status: LOCKED\nbase_branch: {base_branch}"),
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
        write_blackboard_file(dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
    }

    fn git_in(dir: &Path, args: &[&str]) -> (bool, String) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git must be runnable");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string()
                + String::from_utf8_lossy(&out.stderr).trim(),
        )
    }

    fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::harness::CWD_TEST_LOCK.lock().unwrap();
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(dir).unwrap();
        let out = f();
        env::set_current_dir(cwd).unwrap();
        out
    }

    #[test]
    fn going_back_to_the_specs_reopens_phase_1_and_keeps_the_review() {
        for verdict in ["APPROVED", "CHANGES_REQUESTED"] {
            let dir = temp_dir(&format!("back-to-specs-{verdict}"));
            init_bb(&dir, "main");
            update_state_typed(&dir, "review.md", &[("verdict", verdict)]).unwrap();
            let out = apply_close_action(&dir, CloseAction::BackToSpecs).unwrap();
            assert_eq!(out, CloseOutcome::BackToPhase1);
            assert_eq!(current_phase(&dir).unwrap(), Phase::Phase1Spec, "{verdict}");
            for (file, key, value) in [
                ("specs.yaml", "status", "DRAFT"),
                ("audit.md", "verdict", "PENDING"),
                ("audit.md", "gate", "PENDING"),
                ("backlog.yaml", "status", "DRAFT"),
            ] {
                let state = read_state_file(&dir, file).unwrap();
                assert!(
                    state.contains(&(key.into(), value.into())),
                    "{file} {state:?}"
                );
            }
            assert!(dir.join("review.md").exists());
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn merge_conflict_aborts_cleanly_without_auto_resolution() {
        let repo = temp_dir("merge-conflict");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "test@example.com"]);
        git_in(&repo, &["config", "user.name", "Test"]);
        fs::write(repo.join("f.txt"), "main\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);
        git_in(&repo, &["checkout", "-b", PENPEN_BRANCH]);
        fs::write(repo.join("f.txt"), "penpen\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "penpen"]);
        git_in(&repo, &["checkout", "main"]);
        fs::write(repo.join("f.txt"), "main2\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "main2"]);

        let err = with_cwd(&repo, || merge_penpen_into_base("main"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Conflict"),
            "expected an explicit message: {err}"
        );
        let (ok, status) = git_in(&repo, &["status", "--porcelain"]);
        assert!(ok);
        assert!(!status.contains("UU"), "merge not cancelled: {status}");
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn archive_blackboard_fails_if_specs_missing() {
        let dir = temp_dir("archive-no-specs");
        init_bb(&dir, "main");
        fs::remove_file(dir.join("specs.yaml")).unwrap();
        assert!(archive_blackboard(&dir, "2024-01-01T00-00-00").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
