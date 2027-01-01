//! Whether the code compiles, or whatever the user's `check_commands` say, before a commit.
//! The commands go with the extensions of the changed files, so that no language is special.
use crate::base::AbortSignal;
use crate::domain::client::FunctionDeclaration;
use crate::domain::config::settings::{HarnessSettings, Settings};
use crate::infra::sys::git_in_folder;
use crate::infra::tools::command_policy::CommandPolicy;
use crate::infra::tools::command_runner::Job;
use crate::infra::tools::shell::run_command;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use std::path::Path;

/// What the commands said. They stop at the first that fails.
pub struct CodeCheck {
    pub commands: Vec<String>,
    /// The output of the last command, when it failed.
    pub failure: Option<Value>,
}

impl CodeCheck {
    /// For the developer.
    pub fn describe(&self) -> Value {
        let last = self.commands.last();
        match (&self.failure, last) {
            (Some(result), Some(command)) => json!({"command": command, "result": result}),
            (_, None) => json!({"status": "nothing to check: no changed file has a command"}),
            _ => json!({"status": "passed", "commands": self.commands}),
        }
    }
}

#[cfg(all(test, unix))]
pub async fn check_code(
    settings: &Settings,
    project: &Path,
    abort_signal: Option<AbortSignal>,
) -> Result<CodeCheck> {
    check_code_in(settings, project, vec![], abort_signal).await
}

/// Checks what is changed and not committed yet in `project`, with extra process env (such as
/// `CARGO_TARGET_DIR` for a tester copy).
pub async fn check_code_in(
    settings: &Settings,
    project: &Path,
    env: Vec<(String, String)>,
    abort_signal: Option<AbortSignal>,
) -> Result<CodeCheck> {
    let harness = settings.harness.read().clone();
    let mut check = CodeCheck {
        commands: vec![],
        failure: None,
    };
    if harness.check_commands.is_empty() {
        return Ok(check);
    }
    for command in commands_for(&harness, &changed_files(project)?) {
        let mut checked = plan(&harness, project, &command)?;
        checked.env = env.clone();
        let job = Job::Plan(checked);
        let result = run_command(settings, job, None, abort_signal.clone()).await?;
        check.commands.push(command);
        if result["exit_code"] != 0 {
            check.failure = Some(result);
            break;
        }
    }
    Ok(check)
}

/// The user listed it, so it runs as a listed test command: without a shell or the API keys.
fn plan(
    harness: &HarnessSettings,
    project: &Path,
    command: &str,
) -> Result<crate::infra::tools::command_policy::Plan> {
    let trusted = HarnessSettings {
        test_commands: vec![command.to_string()],
        ..harness.clone()
    };
    let checked =
        CommandPolicy::new(&trusted, project).and_then(|v| v.with_dotfiles().check(command));
    match checked {
        Ok(plan) => Ok(plan),
        Err(reason) => bail!("`{command}`, in `check_commands` (tools.toml), cannot run: {reason}"),
    }
}

/// Each once, in the order of the settings.
fn commands_for(harness: &HarnessSettings, files: &[String]) -> Vec<String> {
    let mut commands: Vec<String> = vec![];
    for (extension, command) in &harness.check_commands {
        let extension = extension.trim_start_matches('.');
        let is_changed = files.iter().any(|v| {
            let found = Path::new(v).extension().and_then(|v| v.to_str());
            found == Some(extension)
        });
        let command = command.trim();
        if is_changed && !command.is_empty() && !commands.iter().any(|v| v == command) {
            commands.push(command.to_string());
        }
    }
    commands
}

/// Also those that are deleted: what used them may not compile.
fn changed_files(project: &Path) -> Result<Vec<String>> {
    let mut files = vec![];
    for args in [
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--relative",
            "-z",
            "HEAD",
        ][..],
        &["ls-files", "--others", "--exclude-standard", "-z"],
    ] {
        let (ok, names) = git_in_folder(project, args)?;
        if !ok {
            bail!("`git {}` failed, so the changed files are unknown", args[0]);
        }
        let names = names.split('\0').filter(|v| !v.is_empty());
        files.extend(names.map(str::to_string));
    }
    Ok(files)
}

/// Only offers `run_check` when it has something to run, and says what.
pub fn describe_check_tool(functions: &mut Vec<FunctionDeclaration>, harness: &HarnessSettings) {
    if harness.check_commands.is_empty() {
        functions.retain(|v| v.name != "run_check");
        return;
    }
    let commands: Vec<String> = harness
        .check_commands
        .iter()
        .map(|(extension, command)| {
            format!("`{command}` for .{}", extension.trim_start_matches('.'))
        })
        .collect();
    for function in functions.iter_mut().filter(|v| v.name == "run_check") {
        let description = function.description.trim_end();
        function.description = format!("{description} Here: {}.", commands.join(", "));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{check_code, commands_for};
    use crate::domain::config::settings::{HarnessSettings, Settings};
    use crate::infra::sys::git_in_folder;

    use std::fs;

    #[test]
    fn commands_go_with_the_changed_files() {
        let harness = HarnessSettings {
            check_commands: [("rs", "cargo check"), ("ts", "tsc"), (".tsx", "tsc")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
            ..Default::default()
        };
        let files = |names: &[&str]| names.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        for (changed, expected) in [
            (&["src/a.rs", "b.rs"][..], &["cargo check"][..]),
            (&["a.ts", "b.tsx"], &["tsc"]),
            (&["b.tsx", "a.rs"], &["cargo check", "tsc"]),
            (&["README.md", "rs"], &[]),
        ] {
            assert_eq!(commands_for(&harness, &files(changed)), expected);
        }
    }

    #[tokio::test]
    async fn only_uncommitted_changes_are_checked() {
        let dir = std::env::temp_dir().join(format!("penpen-code-check-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| assert!(git_in_folder(&dir, args).unwrap().0, "{args:?}");
        fs::write(dir.join("a.foo"), "good\n").unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "x",
        ]);

        let settings = Settings::default();
        fs::write(dir.join("a.foo"), "bad\n").unwrap();
        let check = check_code(&settings, &dir, None).await.unwrap();
        assert!(
            check.commands.is_empty() && check.failure.is_none(),
            "not set"
        );

        settings.harness.write().check_commands =
            [("foo".to_string(), "grep -q good a.foo".to_string())].into();
        let check = check_code(&settings, &dir, None).await.unwrap();
        assert_eq!(check.failure.unwrap()["exit_code"], 1);

        fs::write(dir.join("a.foo"), "good\n").unwrap();
        let check = check_code(&settings, &dir, None).await.unwrap();
        assert!(check.commands.is_empty(), "nothing is changed");

        // A new file counts too.
        fs::write(dir.join("b.foo"), "new\n").unwrap();
        let check = check_code(&settings, &dir, None).await.unwrap();
        assert!(check.failure.is_none() && check.commands.len() == 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
