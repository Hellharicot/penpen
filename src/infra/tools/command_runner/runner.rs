use super::output::collect_output;
use super::watch::Watch;
use crate::base::{AbortSignal, PRIVATE_FOLDER, wait_abort_signal};
use crate::infra::storage::private_variables;
use crate::infra::sys::{SAFE_GIT, SHELL};
use crate::infra::tools::command_policy::{Joint, Pipeline, Plan, Step, Stream};
use crate::infra::tools::dotfiles;
use crate::infra::tools::reading_git::reading_git;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use std::io::{PipeWriter, Write, pipe};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// For programs left in the background, which keep the output open.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);
const NOT_STARTED: i32 = 127;

fn strip_private_env(command: &mut Command) {
    for name in private_variables() {
        command.env_remove(name);
    }
}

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
    let is_design = crate::infra::tools::slot::current_slot() == 0;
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
        without_tests: vec![],
    };
    let codes = runner.run_all()?;
    let timed_out = runner.stopped;
    let without_tests = std::mem::take(&mut runner.without_tests);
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
    if !timed_out && !without_tests.is_empty() {
        result["no_tests_ran"] = without_tests.into();
    }
    Ok(result)
}

/// Translates bash-only `${PIPESTATUS[n]}` into zsh's 1-based `${pipestatus[n+1]}` when
/// running under `zsh`, avoiding `bad substitution` on LLM-generated oracle commands.
pub(super) fn normalize_shell_line(shell_name: &str, line: String) -> String {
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
    // A filter may keep the empty summary of one binary and not that of the tests that ran.
    let counts_tests = !line.replace("||", "").contains('|');
    let step = Step {
        counts_tests,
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
    /// The commands that succeeded without running any of the tests they were to run.
    without_tests: Vec<String>,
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
        let mut watches = vec![];
        let mut input = Stdio::null();
        for (i, step) in steps.iter().enumerate() {
            let (next_input, stdout) = if i + 1 == steps.len() {
                (Stdio::null(), self.sink.try_clone()?)
            } else {
                let (reader, writer) = pipe()?;
                (reader.into(), writer)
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
            let (out, err, watch) = self.streams(step, stdout, i + 1 == steps.len())?;
            watches.extend(watch.map(|watch| (i, watch)));
            command
                .envs(self.plan.env.iter().map(|(name, value)| (name, value)))
                .stdin(std::mem::replace(&mut input, next_input))
                .stdout(out)
                .stderr(err);
            #[cfg(unix)]
            if !self.is_approved {
                crate::infra::sys::detach(&mut command);
            }
            children.push(match command.spawn() {
                Ok(child) => Some(child),
                Err(err) => {
                    let _ = writeln!(self.sink, "{}: {err}", step.argv[0]);
                    None
                }
            });
        }
        let codes = self.wait(children)?;
        for (i, watch) in watches {
            // Also waits for what it printed, which comes before that of the next command.
            if watch.has_no_test(OUTPUT_GRACE) && codes[i] == 0 {
                self.without_tests.push(shown(&steps[i]));
            }
        }
        Ok(codes)
    }

    /// Where `step` writes, through a watch when it may run tests.
    fn streams(
        &self,
        step: &Step,
        stdout: PipeWriter,
        is_last: bool,
    ) -> Result<(Stdio, Stdio, Option<Watch>)> {
        let destination = |stream| -> Result<Option<PipeWriter>> {
            Ok(match stream {
                Stream::Out => Some(stdout.try_clone()?),
                Stream::Err => Some(self.sink.try_clone()?),
                Stream::Null => None,
            })
        };
        let (out, err) = (destination(step.stdout)?, destination(step.stderr)?);
        if !step.counts_tests {
            let stdio = |to: Option<PipeWriter>| to.map_or_else(Stdio::null, Stdio::from);
            return Ok((stdio(out), stdio(err), None));
        }
        // One reader for what goes to one place, which keeps its order.
        let is_one_place = step.stdout == step.stderr
            || (is_last && step.stdout != Stream::Null && step.stderr != Stream::Null);
        let mut watch = Watch::new(shown(step).matches("cargo test").count() > 1);
        let watched_out = watch.stream(out)?;
        let watched_err = match is_one_place {
            true => watched_out.try_clone()?,
            false => watch.stream(err)?,
        };
        Ok((watched_out.into(), watched_err.into(), Some(watch)))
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
                Self::kill(self.is_approved, &mut children);
                break;
            }
            thread::sleep(POLL_INTERVAL);
        }
        // What tests leave running would hold its ports, and could write once they are checked.
        if !self.stopped && self.plan.has_oracle() {
            Self::kill(self.is_approved, &mut children);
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
    fn kill(_is_approved: bool, children: &mut [Option<Child>]) {
        #[cfg(unix)]
        if !_is_approved {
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

/// As it was written: for a shell, the line it was given.
fn shown(step: &Step) -> String {
    match step.is_oracle {
        true => step.argv.join(" "),
        false => step.argv.last().cloned().unwrap_or_default(),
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
