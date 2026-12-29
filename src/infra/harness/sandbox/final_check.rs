//! One of the `final_checks`, run as the oracles are.
use crate::base::AbortSignal;
use crate::base::icons::WORKING;
use crate::domain::config::settings::Settings;
use crate::domain::ui_port::say;
use crate::infra::tools::checking::run_checking_command;
use crate::infra::tools::command_policy::CommandPolicy;
use crate::infra::tools::command_runner::Job;

use anyhow::Result;

use std::path::Path;

/// The exit code of a program that could not start.
const NOT_STARTED: i64 = 127;
/// Of a long output, for the agents that correct it: compilers say the cause first, and test
/// runners last.
const OUTPUT_END_CHARS: usize = 3000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckResult {
    Passed,
    /// The code is to be corrected.
    Failed {
        why: String,
        output: String,
    },
    /// Only the user can do something about it.
    CannotRun {
        why: String,
    },
}

pub async fn run_final_check(
    settings: &Settings,
    project: &Path,
    line: &str,
    abort_signal: Option<AbortSignal>,
) -> Result<CheckResult> {
    let plan = CommandPolicy::new(&settings.harness.read(), project)
        .and_then(|policy| policy.with_dotfiles().check(line));
    let plan = match plan {
        Ok(plan) => plan,
        Err(reason) => {
            return Ok(CheckResult::CannotRun {
                why: format!("`{line}` cannot run: {reason}"),
            });
        }
    };
    say!(Dim, "  {WORKING} final check: {line}");
    let result = run_checking_command(settings, Job::Plan(plan), None, abort_signal).await?;
    let exit = result["exit_code"].as_i64().unwrap_or(-1);
    if exit == 0 {
        return Ok(CheckResult::Passed);
    }
    if result["timed_out"] == true {
        return Ok(CheckResult::CannotRun {
            why: format!(
                "`{line}` ran out of time after {} s: it hangs, or `code.oracle_timeout_secs` \
                 is too short",
                result["timeout_secs"]
            ),
        });
    }
    let why = if !result["no_tests_ran"].is_null() {
        format!("`{line}` ran no test")
    } else {
        format!("`{line}` exits {exit}")
    };
    Ok(match exit {
        NOT_STARTED => CheckResult::CannotRun {
            why: format!("`{line}` could not start"),
        },
        _ => CheckResult::Failed {
            why,
            output: both_ends(result["output"].as_str().unwrap_or_default().trim()),
        },
    })
}

fn both_ends(text: &str) -> String {
    let count = text.chars().count();
    if count <= 2 * OUTPUT_END_CHARS {
        return text.to_string();
    }
    let start: String = text.chars().take(OUTPUT_END_CHARS).collect();
    let end: String = text.chars().skip(count - OUTPUT_END_CHARS).collect();
    format!("{start}\n[...]\n{end}")
}
