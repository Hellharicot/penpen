//! What a blackboard starts from, and what it remembers of the repository.
use crate::domain::harness::templates::blackboard_template;
use crate::infra::harness::board::specs::ensure_specs_file;
use crate::infra::harness::board::state::{set_repo_fingerprint, set_state};
use crate::infra::harness::workspace::git::repo_fingerprint;
use crate::infra::harness::workspace::git::workbench_branch;
use crate::infra::harness::workspace::project;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::sys::current_branch;
use anyhow::bail;
use std::fs::write;

use anyhow::{Context, Result};

use std::fs::create_dir_all;
use std::path::Path;

/// Only creates `specs.yaml` and `state.yaml`: the other files are created on entering
/// their phase.
pub fn init_blackboard(dir: &Path, base_branch: &str) -> Result<()> {
    if let Some(root) = project::root_of(dir) {
        project::keep_out_of_git(root)?;
    }
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    create_dir_all(dir.join("explorations"))
        .with_context(|| format!("Unable to create `{}`", dir.join("explorations").display()))?;
    ensure_specs_file(dir)?;
    set_state(
        dir,
        "specs.yaml",
        &[("status", "DRAFT"), ("base_branch", base_branch)],
    )?;
    Ok(())
}

/// Records the repository as it is, to recognize it on resume.
pub fn remember_repo(dir: &Path) -> Result<()> {
    let fingerprint = repo_fingerprint()?;
    set_repo_fingerprint(dir, &fingerprint)
}

pub fn ensure_blackboard_file(dir: &Path, file: &str) -> Result<bool> {
    let path = dir.join(file);
    if path.exists() {
        return Ok(false);
    }
    let Some(fm) = crate::infra::harness::board::state::default_state(file) else {
        bail!("No default state for `{file}`");
    };
    let template = file.strip_suffix(".md").unwrap_or(file);
    let content = blackboard_file_content(template, fm)?;
    write(&path, content).with_context(|| format!("Unable to write `{}`", path.display()))?;
    let pairs: Vec<(&str, &str)> = fm
        .lines()
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim(), v.trim())))
        .collect();
    crate::infra::harness::board::state::set_state(dir, file, &pairs)?;
    Ok(true)
}

pub fn blackboard_file_content(template_name: &str, _state: &str) -> Result<String> {
    let template = blackboard_template(template_name)
        .with_context(|| format!("Unknown blackboard template `{template_name}`"))?;
    Ok(strip_leading_delimiter(template).to_string())
}

fn strip_leading_delimiter(text: &str) -> &str {
    let trimmed = text.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---")
        && let Some(end) = rest.find("\n---")
    {
        return rest[end + 4..].trim_start_matches('\n');
    }
    trimmed
}

/// Remembers how the harness leaves the repository, to recognize it on resume. To be
/// called whenever control goes back to the user: the agents commit and edit files.
pub fn record_repo_state() {
    // A merge may have the worktree checked out on its parent branch. Skip this snapshot
    // rather than recording that transient HEAD; a later turn will record the workbench.
    let Ok(_worktree) = crate::infra::harness::board::lock::WORKTREE.try_lock() else {
        return;
    };
    if let Ok(dir) = project_harness_dir()
        && dir.join("specs.yaml").exists()
        && let Ok(fingerprint) = repo_fingerprint()
    {
        let _ = crate::infra::harness::board::state::set_repo_fingerprint(&dir, &fingerprint);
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
    let specs = harness_dir.join("specs.yaml");
    let parent = crate::infra::harness::board::state::spec_state(harness_dir)
        .ok()
        .and_then(|v| v.base_branch)
        .unwrap_or_default();
    let expected = workbench_branch(&parent);
    if specs.exists() && current != expected {
        bail!(
            "Current branch `{current}` != expected branch `{expected}` (harness resume, `specs.yaml` present in `{}`): resume refused to avoid any change on the wrong branch.",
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
}
