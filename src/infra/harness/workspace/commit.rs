//! The commit of a task.
use crate::infra::harness::workspace::git::{
    CommitType, conventional_subject, is_git_dirty, repo_root,
};
use crate::infra::harness::workspace::project;
use crate::infra::sys::git;

use anyhow::{Result, bail};
use std::path::Path;

fn commit_working_tree(
    commit_type: CommitType,
    scope: &str,
    title: &str,
    body: &str,
    paths: Option<&[String]>,
) -> Result<bool> {
    if !is_git_dirty()? {
        return Ok(false);
    }
    let root = repo_root()?;
    if root.join(project::PRIVATE_FOLDER).exists() {
        project::keep_out_of_git(&root)?;
    }
    match paths {
        Some(paths) => {
            if paths.is_empty() {
                return Ok(false);
            }
            let mut add_args = vec!["--literal-pathspecs", "add", "-A", "--"];
            for path in paths {
                add_args.push(path.as_str());
            }
            let (ok, _, stderr) = git(&add_args)?;
            if !ok {
                bail!("Failed to stage trim paths: {stderr}");
            }
        }
        None => {
            git(&["add", "-A"])?;
        }
    }
    let subject = conventional_subject(commit_type, scope, title);
    let stamp = crate::infra::harness::workspace::stamp::Stamp {
        ai: String::new(),
        human: String::new(),
    };
    let body = stamp.sign(&textwrap::fill(body.trim(), 72));
    let mut args = vec!["commit", "-m", &subject];
    if !body.is_empty() {
        args.extend(["-m", &body]);
    }
    if let Some(paths) = paths {
        args.push("--");
        for path in paths {
            args.push(path.as_str());
        }
    }
    // Invalidate speculative traces whenever a Git commit advances HEAD / runs hooks.
    crate::infra::harness::board::lock::note_worktree_write();
    let (ok, _, stderr) = git(&args)?;
    if !ok {
        bail!("Automatic commit `{subject}` failed: {stderr}");
    }
    Ok(true)
}

/// The commit of a task, on the work branch: the type that the developer gave, and the
/// scope of its deliverable. The body is optional. It carries the signature according to
/// `code.commit_signature` and `code.commit_mascot`, without review or human lines yet.
pub fn git_commit_task(
    dir: &Path,
    task_id: &str,
    commit_type: CommitType,
    title: &str,
    body: &str,
) -> Result<bool> {
    let task = crate::infra::harness::board::backlog::read_task(dir, task_id)?;
    commit_working_tree(commit_type, &task_scope(dir, &task), title, body, None)
}

/// Commits only the specified test paths trimmed by `PenTrim` for a deliverable.
pub fn git_commit_trim(scope: &str, title: &str, body: &str, paths: &[String]) -> Result<bool> {
    commit_working_tree(CommitType::Test, scope, title, body, Some(paths))
}

/// The scope of the deliverable of `task`, for its commits.
pub fn task_scope(dir: &Path, task: &crate::infra::harness::board::backlog::BacklogTask) -> String {
    let deliverables =
        crate::infra::harness::board::backlog::load_deliverables(dir).unwrap_or_default();
    let found = deliverables.into_iter().find(|d| d.id == task.deliverable);
    found.map(|d| d.scope).unwrap_or_default()
}
