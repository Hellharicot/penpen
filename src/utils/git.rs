use super::run_command_with_output;

use anyhow::{Context, Result};

pub fn git(args: &[&str]) -> Result<(bool, String, String)> {
    run_command_with_output("git", args, None)
        .with_context(|| format!("Unable to run `git {}`", args.join(" ")))
}

/// Branche courante, ou chaîne vide en cas d'erreur.
pub fn current_branch() -> Result<String> {
    let (ok, stdout, _) = git(&["branch", "--show-current"])?;
    Ok(if ok {
        stdout.trim().to_string()
    } else {
        String::new()
    })
}
