//! Pipeline close (Phase 5) & archiving.
//!
//! - `review.md` verdict (`APPROVED` / `CHANGES_REQUESTED`) + selection list
//!   with 3 options per verdict:
//!   - `APPROVED`: merge & close / go back to `:specs` / abandon;
//!   - `CHANGES_REQUESTED`: go back to `:specs` / force the merge /
//!     abandon.
//!
//!   Merging `penpen` -> `base_branch` produces a merge commit; on
//!   conflict, clean abort + explicit message, never an automatic
//!   resolution.
//! - Archiving on close: the active files are moved to
//!   `archive/<timestamp>/`.
//!
//! No function in this module makes an LLM call.

use crate::harness::state::{
    BLACKBOARD_FILES, Verdict, read_state_file, simple_state, update_state_typed,
};
use crate::harness::{PENPEN_BRANCH, timestamp};

use anyhow::{Context, Result, bail};
use std::fs::create_dir_all;
use std::path::{Path, PathBuf};

// --- Phase 5 verdict & close options ---

/// Close action chosen in the selection list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Merge `penpen` into `base_branch`, archive, exit to :chat.
    MergeAndClose,
    /// Go back to Phase 1 (`:specs`), keeping `review.md`.
    BackToSpecs,
    /// Delete the `penpen` branch, archive, exit to :chat.
    Abandon,
}

/// The 3 options of the selection list for a given verdict.
/// The order matches the menu display order.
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

/// Label shown in the selection list for an action.
pub fn close_action_label(action: CloseAction) -> &'static str {
    match action {
        CloseAction::MergeAndClose => "Merge `penpen` into the base branch and close",
        CloseAction::BackToSpecs => "Go back to Phase 1 (:specs) with review.md",
        CloseAction::Abandon => "Abandon and exit to :chat",
    }
}

/// Result of applying a close action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseOutcome {
    /// Merge done (or forced), blackboard archived, back to CHAT mode.
    MergedAndArchived { archive: PathBuf },
    /// Back to Phase 1: `specs.yaml` set back to DRAFT, downstream gates reset,
    /// `review.md` kept.
    BackToPhase1,
    /// `penpen` branch deleted, blackboard archived, back to CHAT mode.
    AbandonedAndArchived { archive: PathBuf },
}

/// Applies a close action to the blackboard `dir`.
///
/// `base_branch` is read from `state.yaml` (key `specs.base_branch`,
/// falling back to `main`). Makes no LLM call.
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
            // Back to :specs (Phase 1), review.md kept.
            update_state_typed(dir, "specs.yaml", &[("status", "DRAFT")])?;
            update_state_typed(
                dir,
                "audit.md",
                &[("verdict", "PENDING"), ("gate", "PENDING")],
            )?;
            update_state_typed(dir, "backlog.yaml", &[("status", "DRAFT")])?;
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

/// Merges `penpen` -> `base_branch` with a merge commit.
/// On conflict: `git merge --abort` + explicit error, never an
/// automatic resolution.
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
        // Clean abort + explicit message.
        let _ = git(&["merge", "--abort"]);
        bail!(
            "Conflict while merging `{PENPEN_BRANCH}` into `{base_branch}`: merge cancelled (`git merge --abort`), no automatic resolution. Resolve the conflict manually. Details: {}",
            stderr.trim()
        );
    }
    Ok(())
}

/// Deletes the `penpen` branch after switching back to `base_branch`.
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

// --- Archiving on close ---

/// Moves the active files of the blackboard `dir` to
/// `dir/archive/<ts>/` (only existing files are archived).
/// Returns the path of the created archive.
/// Error if `specs.yaml` is missing at the root.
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
    // backlog.yaml is archived with the blackboard.
    let backlog_src = dir.join(crate::harness::backlog::BACKLOG_FILE);
    if backlog_src.exists() {
        std::fs::rename(
            &backlog_src,
            dest.join(crate::harness::backlog::BACKLOG_FILE),
        )
        .with_context(|| "Unable to move `backlog.yaml` to archive".to_string())?;
    }
    // state.yaml is archived with the blackboard.
    let state_src = crate::harness::state::state_path(dir);
    if state_src.exists() {
        std::fs::rename(&state_src, dest.join("state.yaml"))
            .with_context(|| "Unable to move `state.yaml` to archive".to_string())?;
    }
    // activity.csv is archived with the blackboard.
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

/// `true` if the root of the blackboard `dir` no longer contains any of
/// the active files.
pub fn blackboard_root_is_empty(dir: &Path) -> bool {
    BLACKBOARD_FILES.iter().all(|n| !dir.join(n).exists())
        && !dir.join(crate::harness::backlog::BACKLOG_FILE).exists()
        && !dir.join(crate::harness::activity::ACTIVITY_FILE).exists()
}

/// Current verdict of `review` in `state.yaml` (directory `dir`).
pub fn current_review_verdict(dir: &Path) -> Result<Verdict> {
    Ok(simple_state(dir, "review.md")?
        .verdict
        .unwrap_or(Verdict::Pending))
}

// --- Local git helpers (avoids exposing the harness's private `git`) ---

fn git(args: &[&str]) -> Result<(bool, String, String)> {
    crate::utils::run_command_with_output("git", args, None)
        .with_context(|| format!("Unable to run `git {}`", args.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::{
        CloseAction, CloseOutcome, PENPEN_BRANCH, Path, Verdict, apply_close_action,
        archive_blackboard, blackboard_root_is_empty, current_review_verdict,
        merge_penpen_into_base, read_state_file, update_state_typed, verdict_options,
    };
    use crate::harness::state::write_blackboard_file;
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

    /// Runs `f` with the current cwd temporarily replaced by `dir`
    /// (serialized by a global mutex: parallel tests do not clobber each other).
    fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::harness::CWD_TEST_LOCK.lock().unwrap();
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(dir).unwrap();
        let out = f();
        env::set_current_dir(cwd).unwrap();
        out
    }

    /// Creates a temporary git repository with a `main` branch and a `penpen`
    /// branch containing one extra commit on a separate file
    /// (no possible conflict with `main`).
    fn temp_git_repo(tag: &str) -> PathBuf {
        let dir = temp_dir(tag);
        git_in(&dir, &["init", "-b", "main"]);
        git_in(&dir, &["config", "user.email", "test@example.com"]);
        git_in(&dir, &["config", "user.name", "Test"]);
        fs::write(dir.join("base.txt"), "base\n").unwrap();
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-m", "base"]);
        git_in(&dir, &["checkout", "-b", PENPEN_BRANCH]);
        fs::write(dir.join("penpen.txt"), "penpen\n").unwrap();
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-m", "penpen work"]);
        dir
    }

    // --- Verdict & close actions ---

    #[test]
    fn verdict_options_three_per_final_verdict() {
        let approved = verdict_options(Verdict::Approved);
        assert_eq!(approved.len(), 3);
        assert_eq!(approved[0], CloseAction::MergeAndClose);
        assert_eq!(approved[1], CloseAction::BackToSpecs);
        assert_eq!(approved[2], CloseAction::Abandon);

        let changes = verdict_options(Verdict::ChangesRequested);
        assert_eq!(changes.len(), 3);
        // CHANGES_REQUESTED -> option 1 = back to :specs.
        assert_eq!(changes[0], CloseAction::BackToSpecs);
        assert_eq!(changes[1], CloseAction::MergeAndClose);
        assert_eq!(changes[2], CloseAction::Abandon);

        assert!(verdict_options(Verdict::Pending).is_empty());
    }

    #[test]
    fn close_action_back_to_specs_resets_gates_and_keeps_review() {
        let dir = temp_dir("back-to-specs");
        init_bb(&dir, "main");
        update_state_typed(&dir, "review.md", &[("verdict", "CHANGES_REQUESTED")]).unwrap();
        let out = apply_close_action(&dir, CloseAction::BackToSpecs).unwrap();
        assert_eq!(out, CloseOutcome::BackToPhase1);
        let specs = read_state_file(&dir, "specs.yaml").unwrap();
        let audit = read_state_file(&dir, "audit.md").unwrap();
        let backlog = read_state_file(&dir, "backlog.yaml").unwrap();
        let review = read_state_file(&dir, "review.md").unwrap();
        assert!(specs.contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(
            audit.contains(&("verdict".to_string(), "PENDING".to_string()))
                && audit.contains(&("gate".to_string(), "PENDING".to_string()))
        );
        assert!(backlog.contains(&("status".to_string(), "DRAFT".to_string())));
        // review kept and readable in state.yaml.
        assert!(review.contains(&("verdict".to_string(), "CHANGES_REQUESTED".to_string())));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_penpen_into_base_creates_merge_commit() {
        let repo = temp_git_repo("merge-ok");
        with_cwd(&repo, || merge_penpen_into_base("main")).unwrap();
        let (ok, log) = git_in(&repo, &["log", "--merges", "--oneline", "main"]);
        assert!(ok && !log.is_empty(), "expected a merge commit: {log}");
        assert!(repo.join("penpen.txt").exists(), "penpen content merged");
        let _ = fs::remove_dir_all(&repo);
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
        assert!(err.contains("Conflict"), "expected an explicit message: {err}");
        // Clean abort: no merge in progress anymore.
        let (ok, status) = git_in(&repo, &["status", "--porcelain"]);
        assert!(ok);
        assert!(!status.contains("UU"), "merge not cancelled: {status}");
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn abandon_deletes_penpen_branch_and_archives() {
        let repo = temp_git_repo("abandon");
        let bb = repo.join("bb");
        fs::create_dir_all(&bb).unwrap();
        init_bb(&bb, "main");

        let out = with_cwd(&repo, || apply_close_action(&bb, CloseAction::Abandon));
        match out.unwrap() {
            CloseOutcome::AbandonedAndArchived { archive } => {
                assert!(archive.starts_with(bb.join("archive")));
                assert!(archive.join("specs.yaml").exists());
            }
            other => panic!("expected AbandonedAndArchived, got {other:?}"),
        }
        let (ok, _) = git_in(
            &repo,
            &["show-ref", "--verify", "--quiet", "refs/heads/penpen"],
        );
        assert!(!ok, "the penpen branch must be deleted");
        assert!(blackboard_root_is_empty(&bb));
        let _ = fs::remove_dir_all(&repo);
    }

    // --- Archiving ---

    #[test]
    fn archive_blackboard_moves_existing_files_and_empties_root() {
        // Only existing files are archived.
        let dir = temp_dir("archive");
        init_bb(&dir, "main");
        fs::remove_file(dir.join("backlog.yaml")).unwrap();
        fs::remove_file(dir.join("review.md")).unwrap();
        let dest = archive_blackboard(&dir, "2024-01-01T00-00-00").unwrap();
        assert_eq!(dest, dir.join("archive").join("2024-01-01T00-00-00"));
        assert!(dest.join("specs.yaml").exists());
        assert!(dest.join("audit.md").exists());
        assert!(
            dest.join("state.yaml").exists(),
            "state.yaml archived with the blackboard"
        );
        assert!(
            !dest.join("backlog.yaml").exists(),
            "backlog.yaml missing -> not archived"
        );
        assert!(blackboard_root_is_empty(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_blackboard_fails_if_specs_missing() {
        let dir = temp_dir("archive-no-specs");
        init_bb(&dir, "main");
        fs::remove_file(dir.join("specs.yaml")).unwrap();
        assert!(archive_blackboard(&dir, "2024-01-01T00-00-00").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn current_review_verdict_reads_state() {
        let dir = temp_dir("review-verdict");
        init_bb(&dir, "main");
        assert_eq!(current_review_verdict(&dir).unwrap(), Verdict::Pending);
        update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")]).unwrap();
        assert_eq!(current_review_verdict(&dir).unwrap(), Verdict::Approved);
        let _ = fs::remove_dir_all(&dir);
    }
}
