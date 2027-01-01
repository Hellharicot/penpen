//! Commands that check the work: to run tests and run none is a failure.
use super::command_runner::Job;
use super::shell::run_command;
use crate::base::AbortSignal;
use crate::domain::config::settings::Settings;
use crate::infra::storage::private_variables;

use anyhow::Result;
use serde_json::Value;

/// The exit code of pytest when it collects no test.
const NO_TESTS_RAN: i64 = 5;

/// As `run_command`, but applies `tools.toml`'s `command_env` and fails when the command was to
/// run tests and ran none.
pub async fn run_checking_command(
    settings: &Settings,
    mut job: Job,
    timeout_secs: Option<u64>,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    apply_command_env(settings, &mut job);
    let mut result = run_command(settings, job, timeout_secs, abort_signal).await?;
    fail_without_tests(&mut result);
    Ok(result)
}

fn apply_command_env(settings: &Settings, job: &mut Job) {
    let command_env = settings.harness.read().command_env.clone();
    if command_env.is_empty() {
        return;
    }
    let private = private_variables();
    let extra: Vec<(String, String)> = command_env
        .into_iter()
        .filter(|(name, _)| {
            !name.is_empty() && !name.ends_with("_API_KEY") && !private.iter().any(|p| p == name)
        })
        .collect();
    if extra.is_empty() {
        return;
    }
    match job {
        Job::Plan(plan) => {
            let mut merged = extra;
            merged.extend(std::mem::take(&mut plan.env));
            plan.env = merged;
        }
        Job::Approved { env, .. } => {
            let mut merged = extra;
            merged.extend(std::mem::take(env));
            *env = merged;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_command_env_prepends_defaults_and_skips_private_names() {
        let settings = Settings::default();
        {
            let mut harness = settings.harness.write();
            harness
                .command_env
                .insert("CARGO_BUILD_JOBS".into(), "2".into());
            harness
                .command_env
                .insert("PENPEN_TEST_OVERRIDE".into(), "from-config".into());
            harness
                .command_env
                .insert("MISTRAL_API_KEY".into(), "should-not-leak".into());
            harness.command_env.insert("".into(), "ignored".into());
        }
        let mut job = Job::Approved {
            line: "echo ok".into(),
            cwd: std::path::PathBuf::from("."),
            env: vec![("PENPEN_TEST_OVERRIDE".into(), "from-harness".into())],
        };
        apply_command_env(&settings, &mut job);
        let Job::Approved { env, .. } = job else {
            panic!("expected Approved job");
        };
        assert_eq!(
            env,
            vec![
                ("CARGO_BUILD_JOBS".into(), "2".into()),
                ("PENPEN_TEST_OVERRIDE".into(), "from-config".into()),
                ("PENPEN_TEST_OVERRIDE".into(), "from-harness".into()),
            ]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_checking_command_passes_command_env_and_lets_explicit_env_win() {
        let settings = Settings::default();
        {
            let mut harness = settings.harness.write();
            harness
                .command_env
                .insert("PENPEN_CMD_ENV_A".into(), "from-config".into());
            harness
                .command_env
                .insert("PENPEN_CMD_ENV_B".into(), "from-config".into());
        }
        let job = Job::Approved {
            line: "printf '%s|%s' \"$PENPEN_CMD_ENV_A\" \"$PENPEN_CMD_ENV_B\"".into(),
            cwd: std::env::temp_dir(),
            env: vec![("PENPEN_CMD_ENV_B".into(), "from-harness".into())],
        };
        let out = run_checking_command(&settings, job, Some(10), None)
            .await
            .unwrap();
        assert_eq!(out["exit_code"], 0);
        assert_eq!(out["output"], "from-config|from-harness");
    }
}
