//! The tools that run commands. `run_read` and `run_oracle` run those that
//! `command_policy` accepts; the user decides for `run_write`, and for `run_oracle` when a
//! command is not listed. Also `get_git_diff`.
use super::backlog::BacklogTask;
use super::command_policy::{CommandPolicy, Plan};
use super::command_runner::{self, Job};
use super::sandbox::{self, checks::Checks};
use crate::client::FunctionDeclaration;
use crate::config::settings::{HarnessSettings, Settings};
use crate::function::truncate_tool_output_with;
use crate::utils::{AbortSignal, dimmed_text, git_command};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use std::path::Path;
use std::time::Duration;

pub const ORACLE_TOOLS: [&str; 4] = ["run_read", "run_write", "run_oracle", "get_git_diff"];

pub fn is_oracle_tool(name: &str) -> bool {
    ORACLE_TOOLS.contains(&name)
}

pub const SANDBOX_LIMITS: &str = "It ran without the network, with Git read-only and nothing \
                                  outside of the project.";
const MAX_LISTED_FILES: usize = 20;

#[derive(Debug)]
pub enum Decision {
    Run(Plan),
    /// Only the user can allow it. Says why it does not run on its own.
    Ask(String),
    Refuse(String),
}

/// `run_read` never asks, so the roles that only read cannot get anything else approved.
pub fn decide(
    settings: &HarnessSettings,
    project: &Path,
    tool: &str,
    line: &str,
    has_sandbox: bool,
) -> Decision {
    let checked = match CommandPolicy::new(settings, project) {
        Ok(policy) => policy.check(line),
        Err(reason) => return Decision::Refuse(reason),
    };
    match (tool, checked) {
        ("run_read", Ok(plan)) if !plan.has_oracle() => Decision::Run(plan),
        ("run_oracle", Ok(plan)) if plan.has_oracle() => Decision::Run(plan),
        // Such as tests that update their snapshots: `run_oracle` would throw them away.
        ("run_write", Ok(plan)) if has_sandbox && plan.needs_sandbox() => {
            Decision::Ask("it keeps what a listed command writes".into())
        }
        (_, Ok(plan)) => {
            let right_tool = if plan.has_oracle() {
                "run_oracle"
            } else {
                "run_read"
            };
            Decision::Refuse(format!("use `{right_tool}`, which runs it without asking"))
        }
        ("run_read", Err(reason)) => Decision::Refuse(reason),
        (_, Err(_)) if line.trim().is_empty() => Decision::Refuse("the command is empty".into()),
        (_, Err(reason)) => Decision::Ask(reason),
    }
}

/// Whether this is one of the `test_commands` of the user. Any check is when they list none.
pub fn is_listed_check(settings: &HarnessSettings, project: &Path, line: &str) -> bool {
    settings.test_commands.is_empty()
        || CommandPolicy::new(settings, project)
            .and_then(|v| v.check(line))
            .is_ok_and(|v| v.has_oracle())
}

/// Runs listed commands, in the sandbox where there is one. `sandbox` is then in the result
/// when they fail.
pub async fn run_listed(
    settings: &Settings,
    project: &Path,
    mut plan: Plan,
    timeout_secs: Option<u64>,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    if !plan.needs_sandbox() {
        return run_command(settings, Job::Plan(plan), timeout_secs, abort_signal).await;
    }
    let project = project.to_path_buf();
    let (plan, checks) = spawn_blocking(move || {
        let mut checks = Checks::new(&project)?;
        if let Some(checks) = &mut checks {
            checks.wrap(&mut plan)?;
        }
        anyhow::Ok((plan, checks))
    })
    .await??;
    let mut output = run_command(settings, Job::Plan(plan), timeout_secs, abort_signal).await?;
    let Some(checks) = checks else {
        return Ok(output);
    };
    let is_complete = output["timed_out"] == false;
    let outcome = spawn_blocking(move || checks.finish(is_complete)).await??;
    if output["exit_code"] != 0 {
        output["sandbox"] = SANDBOX_LIMITS.into();
    }
    if !outcome.written.is_empty() {
        output["changes"] = json!(outcome.written);
    }
    if !outcome.thrown_away.is_empty() {
        let files = outcome.thrown_away.iter().take(MAX_LISTED_FILES);
        output["thrown_away"] = json!({
            "files": files.collect::<Vec<_>>(),
            "hint": "Run the same command with `run_write` if the project needs them.",
        });
    }
    Ok(output)
}

pub async fn run_command(
    settings: &Settings,
    job: Job,
    timeout_secs: Option<u64>,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let max_timeout = settings.harness.read().oracle_timeout_secs;
    let max_chars = settings.tools.read().max_tool_output_chars;
    let timeout = timeout_secs.unwrap_or(max_timeout).min(max_timeout).max(1);
    command_runner::run(job, Duration::from_secs(timeout), max_chars, abort_signal).await
}

/// Runs the success command of a task: tests, or a command that only reads, such as
/// `! grep old src`. `None` if only the user can allow it.
pub async fn run_success_command(
    settings: &Settings,
    project: &Path,
    task: &BacklogTask,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    let line = task.success_command();
    let plan = CommandPolicy::new(&settings.harness.read(), project).and_then(|v| v.check(line));
    let Ok(plan) = plan else {
        return Ok(None);
    };
    run_check(settings, project, &task.id, line, plan, abort_signal)
        .await
        .map(Some)
}

async fn run_check(
    settings: &Settings,
    project: &Path,
    what: &str,
    line: &str,
    plan: Plan,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    println!("{}", dimmed_text(&format!(">> checking {what}: {line}")));
    let result = run_listed(settings, project, plan, None, abort_signal).await?;
    match result["exit_code"] == 0 {
        true => println!("✓ `{line}` passes."),
        false => println!("✗ `{line}` fails."),
    }
    if result["sandbox"].is_string() {
        let hint = "   It ran in the sandbox. If it needs the network, or more of this machine, \
                    list it in `outside_sandbox` (config.yaml).";
        println!("{}", dimmed_text(hint));
    }
    Ok(result)
}

/// Runs all the `test_commands` as they are listed, so on the whole project. Returns why the
/// branch cannot be approved, if so.
pub async fn verify_branch(
    settings: &Settings,
    project: &Path,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    let lines = settings.harness.read().test_commands.clone();
    for line in lines {
        let plan = CommandPolicy::new(&settings.harness.read(), project)
            .and_then(|v| v.check(&line))
            .map_err(|reason| anyhow!("Unable to check the branch with `{line}`: {reason}"))?;
        let signal = abort_signal.clone();
        let result = run_check(settings, project, "the branch", &line, plan, signal).await?;
        if result["exit_code"] != 0 {
            return Ok(Some(json!({
                "error": format!(
                    "not approved: `{line}` fails, and must pass on the whole branch. Say what \
                     fails in `review.md` and finish with `CHANGES_REQUESTED`: the user can still \
                     decide to merge."
                ),
                "result": result,
            })));
        }
    }
    Ok(None)
}

/// Returns why the task is not done, if so. Trusts the report when there is no check.
pub async fn verify_task(
    settings: &Settings,
    project: &Path,
    task: &BacklogTask,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    let result = run_success_command(settings, project, task, abort_signal).await?;
    Ok(result.filter(|v| v["exit_code"] != 0).map(|result| {
        json!({
            "error": format!(
                "{} is not done: its success command `{}` fails. Fix it and report again, or \
                 report it as `blocked` with the cause. If the command itself is wrong, say so: \
                 only the user can accept another one.",
                task.id,
                task.success_command()
            ),
            "result": result,
        })
    }))
}

/// Tells the agents which commands the user listed, so they need not guess.
pub fn describe_listed_commands(functions: &mut [FunctionDeclaration], settings: &HarnessSettings) {
    for function in functions {
        describe_sandbox(function, sandbox::is_available());
        let listed = match function.name.as_str() {
            "run_read" if settings.read_commands.is_empty() => continue,
            "run_read" => format!("Also allowed: {}.", settings.read_commands.join(", ")),
            "run_oracle" if settings.test_commands.is_empty() => "None is listed.".to_string(),
            "run_oracle" => {
                let listed = format!("Listed: {}.", settings.test_commands.join(", "));
                match settings.outside_sandbox.is_empty() || !sandbox::is_available() {
                    true => listed,
                    false => format!(
                        "{listed} These already run outside of the sandbox: {}.",
                        settings.outside_sandbox.join(", ")
                    ),
                }
            }
            _ => continue,
        };
        function.description = format!("{} {listed}", function.description.trim_end());
    }
}

fn describe_sandbox(function: &mut FunctionDeclaration, is_available: bool) {
    let note = match (function.name.as_str(), is_available) {
        ("run_write", true) => {
            "It runs in a sandbox: no network, no Git writes, and nothing outside of the project. \
             The user then sees the diff and accepts it or not, so do one thing at a time. Files \
             that Git ignores may be left out."
        }
        ("run_oracle", true) => {
            "It runs in a sandbox, without the network. What it writes is thrown away, but for lock \
             files: to keep it, such as snapshots of tests, use `run_write`."
        }
        ("run_write", false) => "The user is asked to allow it every time.",
        ("run_oracle", false) => "The user is asked to allow those that are not listed.",
        _ => return,
    };
    function.description = format!("{} {note}", function.description.trim_end());
    if !is_available && let Some(properties) = &mut function.parameters.properties {
        properties.shift_remove("outside_sandbox");
    }
}

pub fn eval_git_diff(settings: &Settings, arguments: &Value) -> Result<Value> {
    let cwd = std::env::current_dir().context("Unable to read current directory")?;
    let max_chars = settings.tools.read().max_tool_output_chars;
    let file = arguments.get("file").and_then(|v| v.as_str());
    get_git_diff_in(&cwd, file, &diff_base_for_current_phase(), max_chars)
}

/// Keeps the diff inside the repository.
pub fn validate_diff_file(file: &str) -> Result<()> {
    if file.trim().is_empty() {
        bail!("Parameter `file` for get_git_diff must not be empty");
    }
    let p = Path::new(file);
    if p.is_absolute() {
        bail!(
            "Parameter `file` for get_git_diff must be a relative path inside the repository (got absolute path `{file}`)"
        );
    }
    if file.split(['/', '\\']).any(|seg| seg == "..") {
        bail!("Parameter `file` for get_git_diff must not contain `..` (got `{file}`)");
    }
    Ok(())
}

pub fn get_git_diff_in(
    cwd: &Path,
    file: Option<&str>,
    base: &str,
    max_output_chars: usize,
) -> Result<Value> {
    let mut args: Vec<&str> = vec!["diff", base];
    if let Some(file) = file {
        validate_diff_file(file)?;
        args.push("--");
        args.push(file);
    }
    let (ok, stdout, stderr) = git_in(cwd, &args)?;
    if !ok {
        bail!("`git diff {base}` failed: {}", stderr.trim());
    }
    Ok(json!({
        "base": base,
        "diff": truncate_tool_output_with(stdout, max_output_chars),
    }))
}

fn git_in(cwd: &Path, args: &[&str]) -> Result<(bool, String, String)> {
    let output = git_command()
        .args(args)
        .current_dir(cwd)
        .output()
        .context("Unable to run `git`")?;
    let status = output.status;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Ok((status.success(), stdout, stderr))
}

/// `HEAD` while tasks are running; the base branch for the final review.
fn diff_base_for_current_phase() -> String {
    use crate::harness::state::{Phase, current_phase, spec_state};
    let base = crate::harness::project_harness_dir()
        .ok()
        .and_then(|dir| spec_state(&dir).ok())
        .and_then(|spec| spec.base_branch);
    match crate::harness::project_harness_dir()
        .ok()
        .map(|d| current_phase(&d))
    {
        Some(Ok(Phase::Phase5Review)) => base.unwrap_or_else(|| "HEAD".to_string()),
        _ => "HEAD".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Decision, HarnessSettings, Settings, decide, get_git_diff_in, git_in, json, verify_branch,
        verify_task,
    };
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-oracle-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn each_tool_decides_for_listed_and_unlisted_commands() {
        let settings = HarnessSettings {
            test_commands: vec!["cargo test".into(), "cargo run".into()],
            outside_sandbox: vec!["cargo run".into()],
            ..Default::default()
        };
        let project = std::env::temp_dir();
        let decision_with =
            |tool, line, has_sandbox| match decide(&settings, &project, tool, line, has_sandbox) {
                Decision::Run(_) => "run",
                Decision::Ask(_) => "ask",
                Decision::Refuse(_) => "refuse",
            };
        let decision = |tool, line| decision_with(tool, line, false);
        // It can then keep what the command writes.
        assert_eq!(decision_with("run_write", "cargo test", true), "ask");
        assert_eq!(decision_with("run_write", "cargo run", true), "refuse");
        assert_eq!(decision_with("run_write", "ls", true), "refuse");
        for (line, read, oracle, write) in [
            ("ls", "run", "refuse", "refuse"),
            ("cargo test", "refuse", "run", "refuse"),
            ("cargo test | tail", "refuse", "run", "refuse"),
            ("cargo publish", "refuse", "ask", "ask"),
            ("ls && rm x", "refuse", "ask", "ask"),
            ("", "refuse", "refuse", "refuse"),
        ] {
            assert_eq!(decision("run_read", line), read, "run_read {line}");
            assert_eq!(decision("run_oracle", line), oracle, "run_oracle {line}");
            assert_eq!(decision("run_write", line), write, "run_write {line}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_listed_success_command_decides_whether_a_task_is_done() {
        let settings = Settings::default();
        settings.harness.write().test_commands = vec!["sh -c".into()];
        for (oracle, is_done) in [
            ("sh -c 'exit 0'", true),
            ("sh -c 'exit 1'", false),
            ("`sh -c 'exit 1'`", false),
            ("sh -c 'exit 1' | cat", false),
            ("sh -c 'exit 0' && false", false),
            ("false", false),
            ("! false", true),
            // Not listed, or not a command: the report is trusted.
            ("make check", true),
            ("The parser accepts empty files", true),
            ("", true),
        ] {
            let yaml = json!({"id": "T-1", "title": "t", "status": "pending", "oracle": oracle});
            let task = serde_json::from_value(yaml).unwrap();
            let refusal = verify_task(&settings, &std::env::temp_dir(), &task, None).await;
            assert_eq!(refusal.unwrap().is_none(), is_done, "{oracle}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn every_listed_test_command_must_pass_on_the_branch() {
        for (commands, failing) in [
            (vec![], None),
            (vec!["sh -c 'exit 0'"], None),
            (vec!["sh -c 'exit 0'", "sh -c 'exit 3'"], Some("exit 3")),
            (vec!["penpen-no-such-program"], Some("no-such-program")),
        ] {
            let settings = Settings::default();
            settings.harness.write().test_commands =
                commands.iter().map(|v| v.to_string()).collect();
            let refusal = verify_branch(&settings, &std::env::temp_dir(), None).await;
            let error = refusal.unwrap().map(|v| v["error"].to_string());
            match failing {
                Some(name) => assert!(error.unwrap().contains(name), "{commands:?}"),
                None => assert_eq!(error, None, "{commands:?}"),
            }
        }
    }

    #[test]
    fn get_git_diff_on_temp_repo() {
        let dir = temp_dir("git");
        let git = |args: &[&str]| git_in(&dir, args).unwrap();
        assert!(git(&["init"]).0);
        assert!(git(&["config", "user.email", "test@example.com"]).0);
        assert!(git(&["config", "user.name", "Test"]).0);
        fs::write(dir.join("a.txt"), "hello\n").unwrap();
        assert!(git(&["add", "a.txt"]).0);
        assert!(git(&["commit", "-m", "init"]).0);
        fs::write(dir.join("a.txt"), "hello world\n").unwrap();
        let out = get_git_diff_in(&dir, None, "HEAD", 12_000).unwrap();
        let diff = out["diff"].as_str().unwrap();
        assert!(diff.contains("hello world"), "diff: {diff}");
        let out2 = get_git_diff_in(&dir, Some("a.txt"), "HEAD", 12_000).unwrap();
        assert!(out2["diff"].as_str().unwrap().contains("hello world"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_git_diff_rejects_parent_traversal() {
        let dir = temp_dir("git-escape");
        assert!(get_git_diff_in(&dir, Some("../x"), "HEAD", 12_000).is_err());
        assert!(get_git_diff_in(&dir, Some("a/../../x"), "HEAD", 12_000).is_err());
        assert!(get_git_diff_in(&dir, Some("..\\x"), "HEAD", 12_000).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_git_diff_rejects_absolute_path() {
        let dir = temp_dir("git-abs");
        assert!(get_git_diff_in(&dir, Some("/etc/passwd"), "HEAD", 12_000).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
