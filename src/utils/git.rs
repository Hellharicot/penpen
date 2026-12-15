use super::run_command_with_output;

use anyhow::{Context, Result};

use std::path::Path;
use std::process::Command;

/// For a project where agents write. A folder laid out like a repository has its own
/// settings, which run programs: without the first option, Git would use those of any such
/// folder. The second is a program that Git runs whenever it looks at the files.
pub const SAFE_GIT: [&str; 4] = [
    "-c",
    "safe.bareRepository=explicit",
    "-c",
    "core.fsmonitor=",
];

pub fn git_command() -> Command {
    let mut command = Command::new("git");
    command.args(SAFE_GIT);
    command
}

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
