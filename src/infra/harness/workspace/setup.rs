//! Git- and project-aware setup and integrity checks for the CODE-mode harness workspace.
use crate::infra::harness::board::lock::WORKTREE;
use crate::infra::harness::board::specs::ensure_specs_file;
use crate::infra::harness::board::state::{set_repo_fingerprint, set_state, spec_state};
use crate::infra::harness::board::stories::ensure_stories_file;
use crate::infra::harness::workspace::git::{repo_fingerprint, workbench_branch};
use crate::infra::harness::workspace::project::{self, project_harness_dir};
use crate::infra::sys::current_branch;

use anyhow::{Context, Result, bail};

use std::fs::create_dir_all;
use std::path::Path;

/// Only creates `specs.toml` and `state.json`: the other files are created on entering
/// their phase.
pub fn init_blackboard(dir: &Path, base_branch: &str) -> Result<()> {
    if let Some(root) = project::root_of(dir) {
        project::keep_out_of_git(root)?;
    }
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    create_dir_all(dir.join("explorations"))
        .with_context(|| format!("Unable to create `{}`", dir.join("explorations").display()))?;
    ensure_specs_file(dir)?;
    ensure_stories_file(dir)?;
    set_state(
        dir,
        "specs.toml",
        &[("status", "DRAFT"), ("base_branch", base_branch)],
    )?;
    Ok(())
}

/// Records the repository as it is, to recognize it on resume.
pub fn remember_repo(dir: &Path) -> Result<()> {
    let fingerprint = repo_fingerprint()?;
    set_repo_fingerprint(dir, &fingerprint)
}

/// Remembers how the harness leaves the repository, to recognize it on resume. To be
/// called whenever control goes back to the user: the agents commit and edit files.
pub fn record_repo_state() {
    // A merge may have the worktree checked out on its parent branch. Skip this snapshot
    // rather than recording that transient HEAD; a later turn will record the workbench.
    let Ok(_worktree) = WORKTREE.try_write() else {
        return;
    };
    if let Ok(dir) = project_harness_dir()
        && dir.join("specs.toml").exists()
        && let Ok(fingerprint) = repo_fingerprint()
    {
        let _ = set_repo_fingerprint(&dir, &fingerprint);
    }
}

/// `.git` must exist, and a resumed session must be on its work branch.
pub fn ensure_git_integrity(harness_dir: &Path) -> Result<()> {
    let current = current_branch()?;
    verify_git_integrity(harness_dir, Path::new(".git"), &current)
}

/// The inputs are injected so that tests need not change the cwd.
pub(in crate::infra::harness) fn verify_git_integrity(
    harness_dir: &Path,
    git_dir: &Path,
    current: &str,
) -> Result<()> {
    if !git_dir.exists() {
        bail!(
            "No `.git` directory at the project root (current cwd): the harness requires a Git repository. Stopping."
        );
    }
    let specs = harness_dir.join("specs.toml");
    let parent = spec_state(harness_dir)
        .ok()
        .and_then(|v| v.base_branch)
        .unwrap_or_default();
    let expected = workbench_branch(&parent);
    if specs.exists() && current != expected {
        bail!(
            "Current branch `{current}` != expected branch `{expected}` (harness resume, `specs.toml` present in `{}`): resume refused to avoid any change on the wrong branch.",
            harness_dir.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::verify_git_integrity;
    use crate::base::timestamp;
    use std::env;
    use std::fs::{create_dir_all, write};

    const PENPEN_BRANCH: &str = "penpen/main";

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
        write(harness.join("specs.toml"), "next_id = 1\n").unwrap();
        let state = r#"{"specs": {"status": "DRAFT", "base_branch": "main"}}"#;
        write(harness.join("state.json"), state).unwrap();

        let err = verify_git_integrity(&harness, &git_dir, "main").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("main") && msg.contains(PENPEN_BRANCH),
            "expected branch mismatch error, got: {msg}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
