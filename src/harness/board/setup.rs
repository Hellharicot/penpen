//! What a blackboard starts from, and what it remembers of the repository.
use crate::harness::board::specs::ensure_specs_file;
use crate::harness::board::state::{set_repo_fingerprint, set_state};
use crate::harness::workspace::git::repo_fingerprint;
use crate::harness::workspace::project;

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
