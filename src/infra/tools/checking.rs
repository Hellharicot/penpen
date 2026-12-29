//! Commands that check the work: to run tests and run none is a failure.
use super::command_runner::Job;
use super::shell::run_command;
use crate::base::AbortSignal;
use crate::domain::config::settings::Settings;

use anyhow::Result;
use serde_json::Value;

/// The exit code of pytest when it collects no test.
const NO_TESTS_RAN: i64 = 5;

/// As `run_command`, but fails when the command was to run tests and ran none.
pub async fn run_checking_command(
    settings: &Settings,
    job: Job,
    timeout_secs: Option<u64>,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let mut result = run_command(settings, job, timeout_secs, abort_signal).await?;
    fail_without_tests(&mut result);
    Ok(result)
}

fn fail_without_tests(result: &mut Value) {
    let Some(commands) = result["no_tests_ran"].as_array() else {
        return;
    };
    let commands: Vec<String> = commands
        .iter()
        .filter_map(Value::as_str)
        .map(|v| format!("`{v}`"))
        .collect();
    // First, as long outputs are cut at their end.
    let output = format!(
        "No test ran with {}, so nothing was checked and this fails: the name or filter matches \
         no test, or there is none yet. Use the name of an existing test, or write the test: \
         then its file is among those to change, and the task is not already done.\n\n{}",
        commands.join(", "),
        result["output"].as_str().unwrap_or_default()
    );
    result["output"] = output.into();
    if result["exit_code"] == 0 {
        result["exit_code"] = NO_TESTS_RAN.into();
    }
}
