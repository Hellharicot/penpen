//! CODE-mode checks tied to the board: task success commands, deliverable acceptance
//! commands, and phase-aware `get_git_diff`.
use crate::base::icons::WORKING;
use crate::base::{AbortSignal, dimmed_text};
use crate::domain::config::settings::Settings;
use crate::domain::ui_port::{confirm, say, show};
use crate::infra::harness::board::backlog::{BacklogTask, Deliverable};
use crate::infra::tools::checking::run_checking_command;
use crate::infra::tools::command_policy::{CommandPolicy, Plan};
use crate::infra::tools::command_runner::Job;
pub use crate::infra::tools::shell::{Decision, decide, get_git_diff_in, touches_git_branch};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use std::path::Path;

/// Runs the success command of a task: tests, or a command that only reads, such as
/// `! grep old src`. `None` if only the user can allow it.
pub async fn run_success_command(
    settings: &Settings,
    project: &Path,
    task: &BacklogTask,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    run_success_command_in(settings, project, task, vec![], abort_signal).await
}

/// Runs the success command of a task in `project` with extra environment variables
/// (for example `CARGO_TARGET_DIR` inside an isolated snapshot copy).
pub async fn run_success_command_in(
    settings: &Settings,
    project: &Path,
    task: &BacklogTask,
    env: Vec<(String, String)>,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    let line = task.success_command();
    let plan = CommandPolicy::new(&settings.harness.read(), project)
        .and_then(|v| v.with_dotfiles().check(line));
    let Ok(mut plan) = plan else {
        return Ok(None);
    };
    if !env.is_empty() {
        plan.env = env;
    }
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
            let result = run_checking_command(settings, job, None, abort_signal).await?;
            match result["exit_code"] == 0 {
                true => say!(Done, "`{line}` passes."),
                false => say!(Failed, "`{line}` fails."),
            }
            Ok(result)
        }
    }
}

/// As `run_acceptance_command`, in a copy of the branch, with its `env`. `None` if only the
/// user can allow the command.
pub async fn run_acceptance_in_copy(
    settings: &Settings,
    copy: &Path,
    env: Vec<(String, String)>,
    deliverable: &Deliverable,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    let line = deliverable.acceptance_command();
    let decision = decide(&settings.harness.read(), copy, "run_oracle", line);
    let Decision::Run(mut plan) = decision else {
        return Ok(None);
    };
    plan.env = env;
    let what = format!("{} as a whole", deliverable.id);
    let result = run_check(settings, &what, line, plan, abort_signal).await?;
    Ok(Some(result))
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
    let result = run_checking_command(settings, Job::Plan(plan), None, abort_signal).await?;
    match result["exit_code"] == 0 {
        true => say!(Done, "`{line}` passes."),
        false => say!(Failed, "`{line}` fails."),
    }
    Ok(result)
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

pub fn eval_git_diff(
    settings: &Settings,
    arguments: &Value,
    final_review_active: bool,
) -> Result<Value> {
    let cwd = std::env::current_dir().context("Unable to read current directory")?;
    let max_chars = settings.tools.read().max_tool_output_chars;
    let file = arguments.get("file").and_then(|v| v.as_str());
    let from_line = arguments["from_line"].as_u64().unwrap_or(1) as usize;
    let base = diff_base_for_current_phase(final_review_active);
    get_git_diff_in(&cwd, file, &base, from_line, max_chars)
}

/// `HEAD` while tasks are running. During the review of a deliverable, what changed since it
/// started. During the final review, what changed since the base branch, or since the last
/// final review when there was one.
fn diff_base_for_current_phase(final_review_active: bool) -> String {
    if let Ok(dir) = crate::infra::harness::workspace::project::project_harness_dir() {
        return diff_base_in(&dir, final_review_active);
    }
    "HEAD".to_string()
}

fn diff_base_in(dir: &std::path::Path, final_review_active: bool) -> String {
    use crate::infra::harness::board::state::{Phase, current_phase, spec_state};
    if let Ok(Some(id)) = crate::infra::harness::board::run::reviewing_deliverable(dir)
        && let Ok(run) = crate::infra::harness::board::run::deliverable_run(dir, &id)
        && !run.base.is_empty()
    {
        return run.base;
    }
    if final_review_active
        && let Ok(base) = crate::infra::harness::board::run::final_review_base(dir)
        && !base.is_empty()
    {
        return base;
    }
    let in_final_review =
        final_review_active || matches!(current_phase(dir), Ok(Phase::Phase5Review));
    if in_final_review {
        return spec_state(dir)
            .ok()
            .and_then(|spec| spec.base_branch)
            .unwrap_or_else(|| "HEAD".to_string());
    }
    "HEAD".to_string()
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::{Settings, json, verify_task};
    #[cfg(unix)]
    use crate::infra::harness::board::backlog::PlannedTask;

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
            let task = json!({"id": "T-1", "title": "t", "oracle": oracle});
            let task = serde_json::from_value::<PlannedTask>(task).unwrap().into();
            let refusal = verify_task(&settings, &std::env::temp_dir(), &task, None).await;
            assert_eq!(refusal.unwrap().is_none(), is_done, "{oracle}");
        }
    }

    #[test]
    fn diff_base_uses_base_branch_during_final_review_even_when_active_phase_is_specs() {
        let dir = std::env::temp_dir().join(format!("penpen-diff-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("state.json"),
            r#"{"active_phase": "specs", "specs": {"status": "APPROVED", "base_branch": "dev"}}"#,
        )
        .unwrap();
        let without_flag = super::diff_base_in(&dir, false);
        let with_flag = super::diff_base_in(&dir, true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(without_flag, "HEAD");
        assert_eq!(with_flag, "dev");
    }
}
