use super::runner::{Job, normalize_shell_line, run};
use crate::domain::config::settings::HarnessSettings;
use crate::infra::tools::command_policy::CommandPolicy;

use serde_json::Value;

use std::time::{Duration, Instant};

/// `sh -c` stands for any oracle command, with the exit code it is given.
async fn run_line(line: &str, timeout_secs: u64) -> Value {
    let settings = HarnessSettings {
        test_commands: vec!["sh -c".into()],
        read_commands: vec!["seq".into(), "tr".into()],
        ..Default::default()
    };
    let policy = CommandPolicy::new(&settings, &std::env::temp_dir()).unwrap();
    let plan = policy.check(line).unwrap();
    let timeout = Duration::from_secs(timeout_secs);
    run(Job::Plan(plan), timeout, 1000, None).await.unwrap()
}

#[tokio::test]
async fn nothing_hides_the_failure_of_an_oracle_command() {
    for (line, expected) in [
        ("sh -c 'exit 0'", 0),
        ("sh -c 'exit 3'", 3),
        ("sh -c 'exit 3' | tail -5", 3),
        ("sh -c 'exit 3' || true", 3),
        ("sh -c 'exit 3'; echo done", 3),
        ("sh -c 'exit 0' && sh -c 'exit 4'", 4),
        ("false && sh -c 'exit 0'", 1),
        ("sh -c 'echo ok' | grep FAILED", 0),
        ("sh -c 'echo ok'; echo a | grep b", 0),
        ("cat no-such-file || sh -c 'exit 0'", 0),
    ] {
        assert_eq!(run_line(line, 5).await["exit_code"], expected, "{line}");
    }
}

#[tokio::test]
async fn what_must_also_hold_counts_with_the_tests() {
    for (line, expected) in [
        ("sh -c 'exit 0' | tail -5 && false", 1),
        ("sh -c 'exit 0' | tail -5 && ! false", 0),
        ("sh -c 'exit 0' && ! true", 1),
        ("sh -c 'exit 3' && ! false", 3),
        ("sh -c 'exit 0' && false || true", 0),
        // The second check did not run.
        ("sh -c 'echo a' | grep b && ! false", 1),
        ("sh -c 'exit 0' && false; echo done", 1),
        ("! true", 1),
        ("! false", 0),
        ("! false && echo a | grep b", 1),
    ] {
        assert_eq!(run_line(line, 5).await["exit_code"], expected, "{line}");
    }
}

#[tokio::test]
async fn lines_run_as_in_a_shell() {
    for (line, expected) in [
        ("seq 3 | sort -r | head -2", "3\n2\n"),
        ("false && echo a || echo b", "b\n"),
        ("true || echo a && echo b", "b\n"),
        ("false; echo a", "a\n"),
        ("! false && echo a", "a\n"),
        ("! true || echo b", "b\n"),
        ("sh -c 'echo a; echo b >&2' 2>/dev/null", "a\n"),
        ("sh -c 'echo b >&2' 2>&1 | tr b c", "c\n"),
        ("echo a >&2 | tr a b", "a\n"),
    ] {
        assert_eq!(run_line(line, 5).await["output"], expected, "{line}");
    }
}

#[tokio::test]
#[expect(
    unsafe_code,
    reason = "sets test-only env var for command runner check"
)]
async fn only_approved_commands_get_the_keys() {
    // SAFETY: no other test reads this variable.
    unsafe { std::env::set_var("PENPEN_RUNNER_API_KEY", "secret") };
    let line = "echo \"[$PENPEN_RUNNER_API_KEY]\"";
    let listed = run_line(&format!("sh -c '{line}'"), 5).await;
    let job = Job::Approved {
        line: line.into(),
        cwd: std::env::temp_dir(),
        env: vec![],
    };
    let approved = run(job, Duration::from_secs(5), 1000, None).await.unwrap();
    // SAFETY: as above.
    unsafe { std::env::remove_var("PENPEN_RUNNER_API_KEY") };
    assert_eq!(listed["output"], "[]\n");
    assert_eq!(approved["output"], "[secret]\n");
}

#[tokio::test]
async fn each_command_has_its_exit_code() {
    let result = run_line("sh -c 'exit 3' && echo a", 5).await;
    assert_eq!(result["commands"][0]["exit_code"], 3);
    assert_eq!(result["commands"][1]["skipped"], true);
}

#[tokio::test]
async fn long_output_does_not_block_and_keeps_both_ends() {
    let result = run_line("seq 200000", 20).await;
    assert_eq!(result["timed_out"], false);
    let output = result["output"].as_str().unwrap();
    assert!(output.starts_with("1\n2\n"), "{output}");
    assert!(output.ends_with("\n200000\n"), "{output}");
    assert!(output.len() < 1200);
}

#[tokio::test]
async fn a_timeout_stops_everything_that_was_started() {
    let file = std::env::temp_dir().join(format!("penpen-timeout-{}", std::process::id()));
    let line = format!(
        "sh -c '(sleep 2; touch {}) & sleep 30' | tail",
        file.display()
    );
    let start = Instant::now();
    let result = run_line(&line, 1).await;
    assert_eq!(result["timed_out"], true);
    assert_ne!(result["exit_code"], 0);
    assert!(start.elapsed() < Duration::from_millis(1900));
    std::thread::sleep(Duration::from_secs(2));
    assert!(!file.exists(), "a child survived the timeout");
}

/// Where the tests have a terminal, a command that touches it must not be suspended.
#[tokio::test]
async fn commands_have_no_terminal() {
    let line = "sh -c 'stty sane < /dev/tty && echo found || echo none' 2>/dev/null | tail";
    let result = run_line(line, 5).await;
    assert_eq!(result["timed_out"], false);
    assert_eq!(result["output"], "none\n");
}

#[tokio::test]
async fn a_timeout_stops_what_a_finished_command_left() {
    let file = std::env::temp_dir().join(format!("penpen-left-{}", std::process::id()));
    let line = format!(
        "sh -c 'sleep 30' | sh -c '(sleep 2; touch {}) & exit 0'",
        file.display()
    );
    assert_eq!(run_line(&line, 1).await["timed_out"], true);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!file.exists(), "a child survived the timeout");
}

#[tokio::test]
async fn a_command_nobody_waits_for_is_stopped() {
    let file = std::env::temp_dir().join(format!("penpen-dropped-{}", std::process::id()));
    let line = format!("sh -c 'sleep 1; touch {}'", file.display());
    let run = run_line(&line, 10);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), run)
            .await
            .is_err()
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!file.exists(), "the command went on");
}

#[tokio::test]
async fn a_program_left_in_the_background_does_not_hold_the_result() {
    let start = Instant::now();
    let result = run_line("sh -c 'sleep 5 & echo a'", 10).await;
    assert_eq!(result["output"], "a\n");
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn a_missing_program_is_a_failure() {
    let settings = HarnessSettings {
        test_commands: vec!["penpen-no-such-program".into()],
        ..Default::default()
    };
    let policy = CommandPolicy::new(&settings, &std::env::temp_dir()).unwrap();
    let plan = policy.check("penpen-no-such-program | tail").unwrap();
    let result = run(Job::Plan(plan), Duration::from_secs(5), 1000, None).await;
    assert_eq!(result.unwrap()["exit_code"], 127);
}

#[tokio::test]
async fn an_approved_line_is_run_by_the_shell() {
    let job = Job::Approved {
        line: "echo $((1 + 2))".into(),
        cwd: std::env::temp_dir(),
        env: vec![],
    };
    let result = run(job, Duration::from_secs(5), 1000, None).await.unwrap();
    assert_eq!(result["output"], "3\n");
}

#[test]
fn normalizes_bash_pipestatus_for_zsh_only() {
    assert_eq!(
        normalize_shell_line("zsh", "cargo test | tail; exit ${PIPESTATUS[0]}".into()),
        "cargo test | tail; exit ${pipestatus[1]}"
    );
    assert_eq!(
        normalize_shell_line("zsh", "echo ${PIPESTATUS[1]} ${PIPESTATUS[0]}".into()),
        "echo ${pipestatus[2]} ${pipestatus[1]}"
    );
    assert_eq!(
        normalize_shell_line("bash", "exit ${PIPESTATUS[0]}".into()),
        "exit ${PIPESTATUS[0]}"
    );
}
