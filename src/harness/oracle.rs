//! The tools that run commands. `run_read` and `run_oracle` run those that
//! `command_policy` accepts; the user decides for `run_write`, and for `run_oracle` when a
//! command is not listed. Also `get_git_diff`.
use super::backlog::{BacklogTask, Deliverable};
use super::command_policy::{CommandPolicy, Plan, TRY_LISTED};
use super::command_runner::{self, Job};
use crate::client::FunctionDeclaration;
use crate::config::settings::{HarnessSettings, Settings};
use crate::function::truncate_tool_output_with;
use crate::harness::reading_git::reading_git;
#[cfg(test)]
use crate::utils::git_command;
use crate::utils::icons::WORKING;
use crate::utils::ui::{say, show};
use crate::utils::{AbortSignal, confirm, dimmed_text};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use std::path::Path;
use std::time::Duration;

pub const ORACLE_TOOLS: [&str; 4] = ["run_read", "run_write", "run_oracle", "get_git_diff"];

pub fn is_oracle_tool(name: &str) -> bool {
    ORACLE_TOOLS.contains(&name)
}

#[derive(Debug)]
pub enum Decision {
    Run(Plan),
    /// Only the user can allow it. Says why it does not run on its own.
    Ask(String),
    Refuse(String),
}

/// `run_read` never asks, so the roles that only read cannot get anything else approved.
pub fn decide(settings: &HarnessSettings, project: &Path, tool: &str, line: &str) -> Decision {
    let checked = match CommandPolicy::new(settings, project) {
        Ok(policy) => policy.check(line),
        Err(reason) => return Decision::Refuse(reason),
    };
    match (tool, checked) {
        ("run_read", Ok(plan)) if !plan.has_oracle() => Decision::Run(plan),
        ("run_oracle", Ok(plan)) if plan.has_oracle() => Decision::Run(plan),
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
        (_, Err(reason)) => Decision::Ask(reason.replace(TRY_LISTED, "")),
    }
}

/// Whether this is one of the `test_commands` of the user. Any check is when they list none.
/// Also recognizes approved shell lines (e.g. `ENV=1 cargo test ...` or pipelines with shell
/// variables) when one of their segments directly invokes a listed test command.
pub fn is_listed_check(settings: &HarnessSettings, project: &Path, line: &str) -> bool {
    if settings.test_commands.is_empty() {
        return true;
    }
    if CommandPolicy::new(settings, project)
        .and_then(|v| v.check(line))
        .is_ok_and(|v| v.has_oracle())
    {
        return true;
    }
    let listed_prefixes: Vec<Vec<String>> = settings
        .test_commands
        .iter()
        .map(|cmd| tokenize_shell_words(cmd))
        .filter(|words| !words.is_empty())
        .collect();
    if listed_prefixes.is_empty() {
        return false;
    }
    for segment in split_shell_segments(line) {
        let tokens = tokenize_shell_words(&segment);
        let mut i = 0;
        while i < tokens.len() && is_env_assignment(&tokens[i]) {
            i += 1;
        }
        let cmd = &tokens[i..];
        if listed_prefixes.iter().any(|prefix| {
            cmd.len() >= prefix.len()
                && prefix
                    .iter()
                    .enumerate()
                    .all(|(k, expected)| cmd[k] == *expected)
        }) {
            return true;
        }
    }
    false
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
    let plan = CommandPolicy::new(&settings.harness.read(), project)
        .and_then(|v| v.with_dotfiles().check(line));
    let Ok(plan) = plan else {
        return Ok(None);
    };
    run_check(settings, &task.id, line, plan, abort_signal)
        .await
        .map(Some)
}

/// Runs the acceptance command of a deliverable. One that the user did not list is run
/// only if they accept it, as for `run_oracle`. A refused or declined command fails, with
/// why in `output`.
pub async fn run_acceptance_command(
    settings: &Settings,
    project: &Path,
    deliverable: &Deliverable,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let line = deliverable.acceptance_command();
    let what = format!("{} as a whole", deliverable.id);
    let decision = decide(&settings.harness.read(), project, "run_oracle", line);
    match decision {
        Decision::Run(plan) => run_check(settings, &what, line, plan, abort_signal).await,
        Decision::Refuse(reason) => {
            say!(Failed, "`{line}` cannot run: {reason}.");
            Ok(json!({"exit_code": null, "output": format!("Not run: {reason}")}))
        }
        Decision::Ask(reason) => {
            let mode = settings.auto_mode();
            let touches_branch = touches_git_branch(line, None);
            let auto_allowed = mode.auto_approves_branch_commands()
                || (mode.auto_approves_tests() && !touches_branch);
            if auto_allowed {
                if touches_branch {
                    say!(
                        Warning,
                        "Auto-approved ({} — branch command): acceptance command `{line}`.",
                        mode.badge()
                    );
                } else {
                    say!(
                        Dim,
                        "Auto-approved ({}): acceptance command `{line}`.",
                        mode.badge()
                    );
                }
            } else {
                let question = format!(
                    "Run the acceptance command of {}: `{line}`? ({reason})",
                    deliverable.id
                );
                let answer = tokio::task::spawn_blocking(move || confirm(&question, true)).await;
                if !matches!(answer, Ok(Some(true))) {
                    let output = "Not run: the user declined it.";
                    return Ok(json!({"exit_code": null, "output": output}));
                }
            }
            show!(
                "{}",
                dimmed_text(&format!("  {WORKING} checking {what}: {line}"))
            );
            let job = Job::Approved {
                line: line.to_string(),
                cwd: project.to_path_buf(),
                env: vec![],
            };
            let result = run_command(settings, job, None, abort_signal).await?;
            match result["exit_code"] == 0 {
                true => say!(Done, "`{line}` passes."),
                false => say!(Failed, "`{line}` fails."),
            }
            Ok(result)
        }
    }
}

async fn run_check(
    settings: &Settings,
    what: &str,
    line: &str,
    plan: Plan,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    show!(
        "{}",
        dimmed_text(&format!("  {WORKING} checking {what}: {line}"))
    );
    let result = run_command(settings, Job::Plan(plan), None, abort_signal).await?;
    match result["exit_code"] == 0 {
        true => say!(Done, "`{line}` passes."),
        false => say!(Failed, "`{line}` fails."),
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
            .and_then(|v| v.with_dotfiles().check(&line))
            .map_err(|reason| anyhow!("Unable to check the branch with `{line}`: {reason}"))?;
        let signal = abort_signal.clone();
        let result = run_check(settings, "the branch", &line, plan, signal).await?;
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
        describe_asking(function);
        let listed = match function.name.as_str() {
            "run_read" if settings.read_commands.is_empty() => continue,
            "run_read" => format!("Also allowed: {}.", settings.read_commands.join(", ")),
            "run_oracle" if settings.test_commands.is_empty() => "None is listed.".to_string(),
            "run_oracle" => format!("Listed: {}.", settings.test_commands.join(", ")),
            "add_deliverable" | "update_deliverable" if !settings.commit_scopes.is_empty() => {
                let scopes = settings.commit_scopes.join(", ");
                format!("The project allows only these scopes: {scopes}, or none.")
            }
            _ => continue,
        };
        function.description = format!("{} {listed}", function.description.trim_end());
    }
}

fn describe_asking(function: &mut FunctionDeclaration) {
    if function.name == "run_oracle" {
        let note = "The user is asked to allow those that are not listed.";
        function.description = format!("{} {note}", function.description.trim_end());
    }
}

pub fn eval_git_diff(settings: &Settings, arguments: &Value) -> Result<Value> {
    let cwd = std::env::current_dir().context("Unable to read current directory")?;
    let max_chars = settings.tools.read().max_tool_output_chars;
    let file = arguments.get("file").and_then(|v| v.as_str());
    let from_line = arguments["from_line"].as_u64().unwrap_or(1) as usize;
    let base = diff_base_for_current_phase();
    get_git_diff_in(&cwd, file, &base, from_line, max_chars)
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
    from_line: usize,
    max_output_chars: usize,
) -> Result<Value> {
    let mut paths = vec![];
    if let Some(file) = file {
        validate_diff_file(file)?;
        paths = vec!["--", file];
    }
    let diff = |options: &[&str]| -> Result<String> {
        let args = [&["diff"][..], options, &[base][..], &paths[..]].concat();
        // The review sees all that changed, dotfiles included.
        let output = reading_git(cwd, &args, false)?
            .output()
            .context("Unable to run `git`")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("`git diff {base}` failed: {}", stderr.trim());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let whole = diff(&[])?;
    let lines: Vec<&str> = whole.split_inclusive('\n').collect();
    let start = from_line.saturating_sub(1);
    if start > 0 && start >= lines.len() {
        let count = lines.len();
        bail!(
            "The diff has {count} lines: give a `from_line` up to {count}, or none to start over"
        );
    }
    let mut end = start;
    let mut chars = 0;
    while let Some(line) = lines.get(end) {
        chars += line.chars().count();
        if chars > max_output_chars && end > start {
            break;
        }
        end += 1;
    }
    let part = lines[start..end].concat();
    let mut output = json!({
        "base": base,
        "diff": truncate_tool_output_with(part, max_output_chars),
    });
    if end < lines.len() {
        let names = diff(&["--name-only", "-z"])?;
        let names: Vec<&str> = names.split('\0').filter(|v| !v.is_empty()).collect();
        let rest = lines[end..].iter();
        let not_started = rest.filter(|v| v.starts_with("diff --git ")).count();
        let after = &names[names.len().saturating_sub(not_started)..];
        output["lines"] = format!("{}-{end} of {}", start + 1, lines.len()).into();
        output["next_line"] = (end + 1).into();
        output["files_after"] = json!(after);
        output["next"] = format!(
            "The diff goes on: call again with `from_line` {} to read on, or with `file` to go \
             straight to one of `files_after`.",
            end + 1
        )
        .into();
    }
    Ok(output)
}

#[cfg(test)]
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
/// During the review of a deliverable, what changed since it started. During the final
/// review, what changed since the base branch.
fn diff_base_for_current_phase() -> String {
    use crate::harness::state::{Phase, current_phase, spec_state};
    if let Ok(dir) = crate::harness::project_harness_dir()
        && let Ok(Some(id)) = crate::harness::run::reviewing_deliverable(&dir)
        && let Ok(run) = crate::harness::run::deliverable_run(&dir, &id)
        && !run.base.is_empty()
    {
        return run.base;
    }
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

/// True when `line` contains `git` and names `branch` as a distinct token.
pub fn names_branch(line: &str, branch: &str) -> bool {
    let is_separator = |c: char| !(c.is_alphanumeric() || "-_./".contains(c));
    line.contains("git") && line.split(is_separator).any(|v| v == branch)
}

/// True when `line` explicitly touches a git branch (either naming `base_branch` in a git
/// command, or invoking a branch-mutating git subcommand such as `checkout`, `switch`,
/// `branch`, `merge`, `rebase`, `reset`, `push`, `pull`, `cherry-pick`, `revert`,
/// `update-ref`, `symbolic-ref`, `worktree`, or mutating `tag`).
pub fn touches_git_branch(line: &str, base_branch: Option<&str>) -> bool {
    for segment in split_shell_segments(line) {
        let tokens = tokenize_shell_words(&segment);
        if segment_touches_git_branch(&tokens, base_branch) {
            return true;
        }
    }
    false
}

fn split_shell_segments(line: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            current.push(c);
            continue;
        }
        if in_double {
            if c == '\\' {
                current.push(c);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                continue;
            }
            if c == '"' {
                in_double = false;
            }
            current.push(c);
            continue;
        }
        match c {
            '\\' => {
                current.push(c);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '\'' => {
                in_single = true;
                current.push(c);
            }
            '"' => {
                in_double = true;
                current.push(c);
            }
            ';' | '\n' => {
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
            }
            '&' | '|' => {
                if chars.peek() == Some(&c) {
                    chars.next();
                }
                if !current.trim().is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    segments
}

fn tokenize_shell_words(segment: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = segment.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_word = false;
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                current.push(c);
            }
            continue;
        }
        if in_double {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            } else if c == '"' {
                in_double = false;
            } else {
                current.push(c);
            }
            continue;
        }
        match c {
            '\\' => {
                has_word = true;
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '\'' => {
                has_word = true;
                in_single = true;
            }
            '"' => {
                has_word = true;
                in_double = true;
            }
            c if c.is_whitespace() => {
                if has_word {
                    words.push(std::mem::take(&mut current));
                    has_word = false;
                }
            }
            _ => {
                has_word = true;
                current.push(c);
            }
        }
    }
    if has_word {
        words.push(current);
    }
    words
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.chars().next().unwrap().is_ascii_digit()
}

fn segment_touches_git_branch(tokens: &[String], base_branch: Option<&str>) -> bool {
    let mut i = 0;
    while i < tokens.len() {
        if is_env_assignment(&tokens[i]) {
            i += 1;
            continue;
        }
        if matches!(tokens[i].as_str(), "env" | "command" | "exec" | "sudo") {
            i += 1;
            while i < tokens.len() && tokens[i].starts_with('-') {
                i += 1;
            }
            continue;
        }
        break;
    }
    let Some(prog) = tokens.get(i) else {
        return false;
    };
    let bin = prog.rsplit('/').next().unwrap_or(prog);
    if bin != "git" {
        return false;
    }
    i += 1;
    // Skip git global options before the subcommand.
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok == "--" {
            i += 1;
            break;
        }
        if matches!(
            tok,
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix" | "--config-env"
        ) {
            i += 2;
            continue;
        }
        if tok.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    let Some(sub) = tokens.get(i).map(String::as_str) else {
        return false;
    };
    let rest = &tokens[i + 1..];
    if let Some(branch) = base_branch
        && !matches!(sub, "status" | "log" | "diff" | "show" | "blame" | "ls-files" | "ls-tree" | "rev-parse")
        && rest.iter().any(|tok| {
            tok == branch
                || tok.rsplit_once(':').is_some_and(|(_, rhs)| rhs == branch)
        })
    {
        return true;
    }
    match sub {
        "checkout"
        | "switch"
        | "merge"
        | "rebase"
        | "reset"
        | "push"
        | "pull"
        | "cherry-pick"
        | "revert"
        | "update-ref"
        | "symbolic-ref"
        | "worktree" => true,
        "branch" => !is_readonly_git_branch(rest),
        "tag" => !is_readonly_git_tag(rest),
        _ => false,
    }
}

fn is_readonly_git_branch(args: &[String]) -> bool {
    for arg in args {
        match arg.as_str() {
            "-a" | "--all" | "-r" | "--remotes" | "-v" | "-vv" | "--verbose" | "-l" | "--list"
            | "--show-current" | "--merged" | "--no-merged" => {}
            _ => return false,
        }
    }
    true
}

fn is_readonly_git_tag(args: &[String]) -> bool {
    if args.is_empty() {
        return true;
    }
    args.iter()
        .any(|a| matches!(a.as_str(), "-l" | "--list" | "-v" | "--verify"))
        && !args
            .iter()
            .any(|a| matches!(a.as_str(), "-d" | "--delete" | "-f" | "--force" | "-a" | "-s"))
}

#[cfg(test)]
mod tests {
    use super::{Decision, HarnessSettings, decide, get_git_diff_in, git_in};
    #[cfg(unix)]
    use super::{Settings, json, verify_branch, verify_task};
    #[cfg(unix)]
    use crate::harness::backlog::PlannedTask;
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
            test_commands: vec!["cargo test".into()],
            ..Default::default()
        };
        let decision = |tool, line| match decide(&settings, &std::env::temp_dir(), tool, line) {
            Decision::Run(_) => "run",
            Decision::Ask(_) => "ask",
            Decision::Refuse(_) => "refuse",
        };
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
            let yaml = json!({"id": "T-1", "title": "t", "oracle": oracle});
            let task = serde_json::from_value::<PlannedTask>(yaml).unwrap().into();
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
        let out = get_git_diff_in(&dir, None, "HEAD", 1, 12_000).unwrap();
        let diff = out["diff"].as_str().unwrap();
        assert!(diff.contains("hello world"), "diff: {diff}");
        let out2 = get_git_diff_in(&dir, Some("a.txt"), "HEAD", 1, 12_000).unwrap();
        assert!(out2["diff"].as_str().unwrap().contains("hello world"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_git_diff_rejects_parent_traversal() {
        let dir = temp_dir("git-escape");
        assert!(get_git_diff_in(&dir, Some("../x"), "HEAD", 1, 12_000).is_err());
        assert!(get_git_diff_in(&dir, Some("a/../../x"), "HEAD", 1, 12_000).is_err());
        assert!(get_git_diff_in(&dir, Some("..\\x"), "HEAD", 1, 12_000).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_git_diff_rejects_absolute_path() {
        let dir = temp_dir("git-abs");
        assert!(get_git_diff_in(&dir, Some("/etc/passwd"), "HEAD", 1, 12_000).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn touches_git_branch_detects_branch_mutations_and_allows_safe_commands() {
        use super::touches_git_branch;

        for cmd in [
            "git checkout main",
            "git switch -c feat",
            "git branch new-branch",
            "git branch -D old",
            "git merge penpen",
            "git rebase main",
            "git reset --hard HEAD~1",
            "git push origin main",
            "git pull",
            "git cherry-pick abc123",
            "git update-ref refs/heads/main HEAD",
            "git symbolic-ref HEAD refs/heads/main",
            "cargo test && git push",
            "FOO=1 git -C sub checkout dev",
            "git tag v1.0",
        ] {
            assert!(touches_git_branch(cmd, Some("main")), "expected branch-touching: {cmd}");
        }

        for cmd in [
            "cargo test",
            "cargo clippy && cargo test",
            "git status --short",
            "git log --oneline -5",
            "git diff HEAD",
            "git branch",
            "git branch -a --list",
            "git tag -l",
            r#"echo "git merge main""#,
        ] {
            assert!(!touches_git_branch(cmd, Some("main")), "expected safe: {cmd}");
        }
    }

    #[test]
    fn is_listed_check_recognizes_env_prefixed_and_piped_test_commands() {
        let settings = HarnessSettings {
            test_commands: vec!["cargo test".into()],
            ..Default::default()
        };
        let dir = std::env::temp_dir();
        assert!(super::is_listed_check(&settings, &dir, "cargo test"));
        assert!(super::is_listed_check(&settings, &dir, "RUST_LOG=debug cargo test --lib"));
        assert!(super::is_listed_check(
            &settings,
            &dir,
            "cargo test --lib | tail -20; exit ${PIPESTATUS[0]}"
        ));
        assert!(!super::is_listed_check(&settings, &dir, "bash -c true"));
        assert!(!super::is_listed_check(&settings, &dir, "echo cargo test"));
    }
}
