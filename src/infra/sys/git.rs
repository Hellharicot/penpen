use super::command::{git_command, run_command_with_output};

use anyhow::{Context, Result};

use std::path::Path;

pub fn git(args: &[&str]) -> Result<(bool, String, String)> {
    run_command_with_output("git", args, None)
        .with_context(|| format!("Unable to run `git {}`", args.join(" ")))
}

/// Whether it worked, and what it printed.
pub fn git_in_folder(folder: &Path, args: &[&str]) -> Result<(bool, String)> {
    let output = git_command()
        .args(args)
        .current_dir(folder)
        .output()
        .with_context(|| format!("Unable to run `git {}`", args.join(" ")))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok((output.status.success(), text))
}

pub fn current_branch() -> Result<String> {
    let (ok, stdout, _) = git(&["branch", "--show-current"])?;
    Ok(if ok {
        stdout.trim().to_string()
    } else {
        String::new()
    })
}

/// Returns the current `HEAD` commit hash, or an empty string when there is no commit.
pub fn head_commit() -> String {
    match git(&["rev-parse", "-q", "--verify", "HEAD"]) {
        Ok((true, commit, _)) => commit.trim().to_string(),
        _ => String::new(),
    }
}
