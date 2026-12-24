//! Runs the commands of the agents, with their output, a time limit and CTRL+C.
use super::command_policy::{Joint, Pipeline, Plan, Step, Stream};
use super::dotfiles;
use super::reading_git::reading_git;
use crate::base::{AbortSignal, PRIVATE_FOLDER, wait_abort_signal};
use crate::infra::storage::private_variables;
use crate::infra::sys::{SAFE_GIT, SHELL};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use std::collections::VecDeque;
use std::io::{PipeReader, PipeWriter, Read, Write, pipe};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

fn strip_private_env(command: &mut Command) {
    for name in private_variables() {
        command.env_remove(name);
    }
}
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// For programs left in the background, which keep the output open.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);
const NOT_STARTED: i32 = 127;

pub enum Job {
    /// Checked: run without a shell.
    Plan(Plan),
    /// Approved by the user: run as written, by their shell.
    Approved {
        line: String,
        cwd: PathBuf,
        env: Vec<(String, String)>,
    },
}

/// Stops the command when the caller stops waiting for it, for whatever reason.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Runs the job in the background. CTRL+C stops it.
pub async fn run(
    job: Job,
    timeout: Duration,
    max_chars: usize,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    run_cancellable(abort_signal, move |cancelled| {
        run_blocking(job, timeout, max_chars, cancelled)
    })
    .await
}

/// Runs blocking work in the background. It must return soon after its flag is set, which
/// CTRL+C does, and so does a caller that stops waiting.
pub async fn run_cancellable<T: Send + 'static>(
    abort_signal: Option<AbortSignal>,
    work: impl FnOnce(&AtomicBool) -> Result<T> + Send + 'static,
) -> Result<T> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let _guard = CancelOnDrop(cancelled.clone());
    let flag = cancelled.clone();
    let mut task = tokio::task::spawn_blocking(move || work(&flag));
    let aborted = async {
        match &abort_signal {
            Some(signal) => wait_abort_signal(signal).await,
            None => std::future::pending().await,
        }
    };
    let is_design = super::slot::current_slot() == 0;
    tokio::select! {
        result = &mut task => result.context("The command runner failed")?,
        _ = aborted => {
            cancelled.store(true, Ordering::SeqCst);
            let _ = task.await;
            bail!("Command interrupted")
        }
        _ = tokio::signal::ctrl_c(), if is_design => {
            cancelled.store(true, Ordering::SeqCst);
            if let Some(signal) = abort_signal {
                signal.set_ctrlc();
            }
            let _ = task.await;
            bail!("Command interrupted (CTRL+C)")
        }
    }
}

fn run_blocking(
    job: Job,
    timeout: Duration,
    max_chars: usize,
    cancelled: &AtomicBool,
) -> Result<Value> {
    let (reader, sink) = pipe().context("Unable to create a pipe")?;
    let (output, output_done) = collect_output(reader, max_chars);
    let (plan, is_approved) = match job {
        Job::Plan(plan) => (plan, false),
        Job::Approved { line, cwd, env } => (shell_plan(line, cwd, env), true),
    };
    let mut runner = Runner {
        plan: &plan,
        sink,
        is_approved,
        deadline: Instant::now() + timeout,
        cancelled,
        stopped: false,
    };
    let codes = runner.run_all()?;
    let timed_out = runner.stopped;
    drop(runner);
    let _ = output_done.recv_timeout(OUTPUT_GRACE);

    let mut result = json!({
        "exit_code": if timed_out { -1 } else { exit_code(&plan, &codes) },
        "timed_out": timed_out,
        "timeout_secs": timeout.as_secs(),
        "output": output.lock().unwrap().text(),
    });
    let steps = plan.pipelines.iter().flat_map(|v| &v.commands);
    let commands: Vec<Value> = steps
        .zip(codes.iter().flatten())
        .map(|(step, code)| match code {
            Some(code) => json!({"command": step.argv.join(" "), "exit_code": code}),
            None => json!({"command": step.argv.join(" "), "skipped": true}),
        })
        .collect();
    if commands.len() > 1 {
        result["commands"] = commands.into();
    }
    Ok(result)
}

/// Translates bash-only `${PIPESTATUS[n]}` into zsh's 1-based `${pipestatus[n+1]}` when
/// running under `zsh`, avoiding `bad substitution` on LLM-generated oracle commands.
fn normalize_shell_line(shell_name: &str, line: String) -> String {
    if shell_name != "zsh" || !line.contains("${PIPESTATUS[") {
        return line;
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line.as_str();
    while let Some(pos) = rest.find("${PIPESTATUS[") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "${PIPESTATUS[".len()..];
        if let Some(close) = after.find("]}") {
            let idx_str = &after[..close];
            if let Ok(idx) = idx_str.trim().parse::<usize>() {
                out.push_str(&format!("${{pipestatus[{}]}}", idx + 1));
                rest = &after[close + 2..];
                continue;
            }
        }
        out.push_str("${PIPESTATUS[");
        rest = after;
    }
    out.push_str(rest);
    out
}

fn shell_plan(line: String, cwd: PathBuf, env: Vec<(String, String)>) -> Plan {
    let line = normalize_shell_line(&SHELL.name, line);
    let step = Step {
        argv: vec![SHELL.cmd.clone(), SHELL.arg.clone(), line],
        stdout: Stream::Out,
        stderr: Stream::Err,
        is_oracle: false,
        is_reading_git: false,
        hides_dotfiles: false,
    };
    Plan {
        cwd,
        env,
        pipelines: vec![Pipeline {
            joint: Joint::Always,
            is_negated: false,
            commands: vec![step],
        }],
    }
}

impl Job {
    /// Approved where no one is at a terminal, maybe by a rule of an editor. So it gets no key
    /// of PenPen and no terminal, and it can be stopped with what it started.
    pub fn unattended(line: String, cwd: PathBuf) -> Self {
        Self::Plan(shell_plan(line, cwd, vec![]))
    }
}

/// The exit code of each command, `None` when it did not run.
type Codes = Vec<Vec<Option<i32>>>;

/// With oracle commands, each must run and succeed, wherever it is in the line: neither
/// `| tail`, `|| true` nor not running at all can pass for a success. What is joined to them
/// by `&&` is a check too, but what only filters their output, or follows `;`, is not.
fn exit_code(plan: &Plan, codes: &Codes) -> i32 {
    let ran: Vec<_> = plan.pipelines.iter().zip(codes).collect();
    if !plan.has_oracle() {
        let last = ran.iter().rev().find_map(|(v, codes)| status(v, codes));
        return last.unwrap_or_default();
    }
    if let Some(code) = ran.iter().find_map(|(v, codes)| oracle_failure(v, codes)) {
        return code;
    }
    ran.chunk_by(|_, (next, _)| next.joint != Joint::Always)
        .filter(|chain| chain.iter().any(|(v, _)| v.has_oracle()))
        .filter_map(|chain| {
            // Its filters only matter when they kept the rest of the chain from running.
            let only_filters = chain.last()?.0.has_oracle() && chain.last()?.1[0].is_some();
            match only_filters {
                true => None,
                false => chain.iter().rev().find_map(|(v, codes)| status(v, codes)),
            }
        })
        .find(|code| *code != 0)
        .unwrap_or_default()
}

/// As a shell sees it: that of the last command. `None` when it did not run.
fn status(pipeline: &Pipeline<Step>, codes: &[Option<i32>]) -> Option<i32> {
    let code = (*codes.last()?)?;
    Some(match pipeline.is_negated {
        true => i32::from(code == 0),
        false => code,
    })
}

fn oracle_failure(pipeline: &Pipeline<Step>, codes: &[Option<i32>]) -> Option<i32> {
    let steps = pipeline.commands.iter().zip(codes);
    steps
        .filter(|(step, _)| step.is_oracle)
        .map(|(_, code)| code.unwrap_or(1))
        .find(|code| *code != 0)
}

struct Runner<'a> {
    plan: &'a Plan,
    sink: PipeWriter,
    /// By the user, who may have to give it a password: it keeps the terminal. See `detach`,
    /// for the others. Stopping these also stops what they started.
    is_approved: bool,
    deadline: Instant,
    cancelled: &'a AtomicBool,
    stopped: bool,
}

impl Runner<'_> {
    fn run_all(&mut self) -> Result<Codes> {
        let mut codes = vec![];
        let mut is_ok = true;
        for pipeline in &self.plan.pipelines {
            let is_due = match pipeline.joint {
                Joint::Always => true,
                Joint::IfOk => is_ok,
                Joint::IfFailed => !is_ok,
            };
            if self.stopped || !is_due {
                codes.push(vec![None; pipeline.commands.len()]);
                continue;
            }
            let ran = self.run_pipeline(&pipeline.commands)?;
            let ran: Vec<_> = ran.into_iter().map(Some).collect();
            is_ok = status(pipeline, &ran) == Some(0) && oracle_failure(pipeline, &ran).is_none();
            codes.push(ran);
        }
        Ok(codes)
    }

    fn run_pipeline(&mut self, steps: &[Step]) -> Result<Vec<i32>> {
        let mut children: Vec<Option<Child>> = vec![];
        let mut input = Stdio::null();
        for (i, step) in steps.iter().enumerate() {
            let (next_input, stdout) = if i + 1 == steps.len() {
                (Stdio::null(), self.sink.try_clone()?)
            } else {
                let (reader, writer) = pipe()?;
                (reader.into(), writer)
            };
            let stdio = |stream| -> Result<Stdio> {
                Ok(match stream {
                    Stream::Out => stdout.try_clone()?.into(),
                    Stream::Err => self.sink.try_clone()?.into(),
                    Stream::Null => Stdio::null(),
                })
            };
            let mut command = match self.command(step) {
                Ok(command) => command,
                Err(err) => {
                    // As a command that could not start.
                    let _ = writeln!(self.sink, "{}: not run: {err:#}", step.argv[0]);
                    children.push(None);
                    input = next_input;
                    continue;
                }
            };
            if !self.is_approved {
                strip_private_env(&mut command);
            }
            command
                .envs(self.plan.env.iter().map(|(name, value)| (name, value)))
                .stdin(std::mem::replace(&mut input, next_input))
                .stdout(stdio(step.stdout)?)
                .stderr(stdio(step.stderr)?);
            #[cfg(unix)]
            if !self.is_approved {
                detach(&mut command);
            }
            children.push(match command.spawn() {
                Ok(child) => Some(child),
                Err(err) => {
                    let _ = writeln!(self.sink, "{}: {err}", step.argv[0]);
                    None
                }
            });
        }
        self.wait(children)
    }

    fn command(&self, step: &Step) -> Result<Command> {
        let cwd = &self.plan.cwd;
        if step.is_reading_git {
            let args: Vec<&str> = step.argv[1..].iter().map(String::as_str).collect();
            return reading_git(cwd, &args, step.hides_dotfiles);
        }
        let mut argv = step.argv.clone();
        match step.hides_dotfiles {
            // Which include the folder of PenPen.
            true => dotfiles::leave_out(&mut argv),
            false => skip_private_folder(&mut argv, &step.argv),
        }
        if step.argv[0] == "git" {
            argv.splice(1..1, SAFE_GIT.map(String::from));
        }
        let mut command = Command::new(&argv[0]);
        command.args(&argv[1..]).current_dir(cwd);
        Ok(command)
    }

    fn wait(&mut self, mut children: Vec<Option<Child>>) -> Result<Vec<i32>> {
        loop {
            let mut is_running = false;
            for child in children.iter_mut().flatten() {
                is_running |= !has_exited(child)?;
            }
            if !is_running {
                break;
            }
            if Instant::now() >= self.deadline || self.cancelled.load(Ordering::SeqCst) {
                self.stopped = true;
                self.kill(&mut children);
                break;
            }
            thread::sleep(POLL_INTERVAL);
        }
        // What tests leave running would hold its ports, and could write once they are checked.
        if !self.stopped && self.plan.has_oracle() {
            self.kill(&mut children);
        }
        children
            .iter_mut()
            .map(|child| match child {
                Some(child) => Ok(status_code(child.wait()?)),
                None => Ok(NOT_STARTED),
            })
            .collect()
    }

    #[cfg_attr(
        unix,
        expect(
            unsafe_code,
            reason = "kills detached child process group via libc::kill"
        )
    )]
    fn kill(&self, children: &mut [Option<Child>]) {
        #[cfg(unix)]
        if !self.is_approved {
            for child in children.iter().flatten() {
                // SAFETY: only sends a signal. The child has not been waited for, so its id
                // still names the group that `detach` created.
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            }
        }
        for child in children.iter_mut().flatten() {
            let _ = child.kill();
        }
    }
}

/// What searches a whole folder would find the conversations of all the agents there.
fn skip_private_folder(argv: &mut Vec<String>, program: &[String]) {
    match program[0].as_str() {
        "grep" => argv.insert(1, format!("--exclude-dir={PRIVATE_FOLDER}")),
        "rg" => {
            // Last, as the last glob wins.
            let options = program.iter().position(|v| v == "--");
            let end = options.unwrap_or(argv.len());
            argv.insert(end, format!("--glob=!{PRIVATE_FOLDER}"));
        }
        "find" => dotfiles::prune_find(argv, false),
        _ => {}
    }
}

#[cfg(unix)]
pub use crate::infra::sys::detach;

/// Leaves the child to be waited for, so that its id is not given to another process.
#[cfg(unix)]
#[expect(unsafe_code, reason = "checks child exit status via libc::waitid")]
fn has_exited(child: &mut Child) -> Result<bool> {
    // SAFETY: `info` is a plain structure that `waitid` fills. Its pid stays 0 when the
    // child is still running.
    let (status, pid) = unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        let status = libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, flags);
        (status, info.si_pid())
    };
    match status {
        0 => Ok(pid != 0),
        _ => Err(std::io::Error::last_os_error()).context("Unable to check a command"),
    }
}

#[cfg(not(unix))]
fn has_exited(child: &mut Child) -> Result<bool> {
    Ok(child.try_wait()?.is_some())
}

fn status_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(-1)
}

/// Reads while the command runs: it would block once the pipe is full.
fn collect_output(
    mut reader: PipeReader,
    max_chars: usize,
) -> (Arc<Mutex<Output>>, mpsc::Receiver<()>) {
    let output = Arc::new(Mutex::new(Output::new(max_chars)));
    let (done, output_done) = mpsc::channel();
    let shared = output.clone();
    thread::spawn(move || {
        let mut buffer = [0; 8192];
        while let Ok(len @ 1..) = reader.read(&mut buffer) {
            shared.lock().unwrap().push(&buffer[..len]);
        }
        let _ = done.send(());
    });
    (output, output_done)
}

/// The start and the end of the output: test runners print their summary last.
struct Output {
    start: Vec<u8>,
    end: VecDeque<u8>,
    omitted: usize,
    half: usize,
}

impl Output {
    fn new(max: usize) -> Self {
        Self {
            start: vec![],
            end: VecDeque::new(),
            omitted: 0,
            half: max.div_ceil(2),
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let free = self.half - self.start.len();
        let (start, rest) = bytes.split_at(free.min(bytes.len()));
        self.start.extend(start);
        self.end.extend(rest);
        let excess = self.end.len().saturating_sub(self.half);
        self.end.drain(..excess);
        self.omitted += excess;
    }

    fn text(&self) -> String {
        let end: Vec<u8> = self.end.iter().copied().collect();
        if self.omitted == 0 {
            return String::from_utf8_lossy(&[&self.start[..], &end].concat()).into_owned();
        }
        format!(
            "{}\n\n[TRUNCATED: {} bytes omitted here]\n\n{}",
            String::from_utf8_lossy(&self.start),
            self.omitted,
            String::from_utf8_lossy(&end)
        )
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::command_policy::CommandPolicy;
    use super::{Job, run};
    use crate::domain::config::settings::HarnessSettings;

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
            super::normalize_shell_line("zsh", "cargo test | tail; exit ${PIPESTATUS[0]}".into()),
            "cargo test | tail; exit ${pipestatus[1]}"
        );
        assert_eq!(
            super::normalize_shell_line("zsh", "echo ${PIPESTATUS[1]} ${PIPESTATUS[0]}".into()),
            "echo ${pipestatus[2]} ${pipestatus[1]}"
        );
        assert_eq!(
            super::normalize_shell_line("bash", "exit ${PIPESTATUS[0]}".into()),
            "exit ${PIPESTATUS[0]}"
        );
    }
}
