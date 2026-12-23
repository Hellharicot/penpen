use crate::base::abort_signal::AbortSignal;
use crate::base::common::{IS_STDIN_TERMINAL, get_env_name, temp_file};
use log::debug;

use std::process::{Command, Stdio};
use std::time::Duration;
use std::{collections::HashMap, env, ffi::OsStr, path::Path};

use anyhow::{Context, Result, anyhow, bail};
use std::sync::LazyLock;

pub static SHELL: LazyLock<Shell> = LazyLock::new(detect_shell);

pub struct Shell {
    pub name: String,
    pub cmd: String,
    pub arg: String,
}

impl Shell {
    pub fn new(name: &str, cmd: &str, arg: &str) -> Self {
        Self {
            name: name.to_string(),
            cmd: cmd.to_string(),
            arg: arg.to_string(),
        }
    }
}

pub fn detect_shell() -> Shell {
    let cmd = env::var(get_env_name("shell")).ok().or_else(|| {
        if cfg!(windows) {
            if let Ok(ps_module_path) = env::var("PSModulePath") {
                let ps_module_path = ps_module_path.to_lowercase();
                if ps_module_path.starts_with(r"c:\users") {
                    if ps_module_path.contains(r"\powershell\7\") {
                        return Some("pwsh.exe".to_string());
                    } else {
                        return Some("powershell.exe".to_string());
                    }
                }
            }
            None
        } else {
            env::var("SHELL").ok()
        }
    });
    let name = cmd
        .as_ref()
        .and_then(|v| Path::new(v).file_stem().and_then(|v| v.to_str()))
        .map(|v| {
            if v == "nu" {
                "nushell".into()
            } else {
                v.to_lowercase()
            }
        });
    let (cmd, name) = match (cmd.as_deref(), name.as_deref()) {
        (Some(cmd), Some(name)) => (cmd, name),
        _ => {
            if cfg!(windows) {
                ("cmd.exe", "cmd")
            } else {
                ("/bin/sh", "sh")
            }
        }
    };
    let shell_arg = match name {
        "powershel" => "-Command",
        "cmd" => "/C",
        _ => "-c",
    };
    Shell::new(name, cmd, shell_arg)
}

pub fn run_command<T: AsRef<OsStr>>(
    cmd: &str,
    args: &[T],
    envs: Option<HashMap<String, String>>,
) -> Result<i32> {
    crate::domain::ui_port::suspend_external(|| {
        let status = Command::new(cmd)
            .args(args.iter())
            .envs(envs.unwrap_or_default())
            .status()?;
        Ok(status.code().unwrap_or_default())
    })
}

/// Gives the command its own session, which has no terminal. A process group is not enough:
/// the system suspends a background group that touches the terminal, as some test suites
/// do, and the command then hangs until its timeout.
#[cfg(unix)]
#[expect(unsafe_code, reason = "calls libc::setsid in pre_exec hook")]
pub fn detach(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is safe to call between `fork` and `exec`.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        })
    };
}

/// With no input, no output and no terminal. The signal stops it, with what it started.
#[cfg_attr(
    unix,
    expect(
        unsafe_code,
        reason = "kills detached child process group via libc::kill"
    )
)]
pub fn run_unattended<T: AsRef<OsStr>>(
    cmd: &str,
    args: &[T],
    envs: HashMap<String, String>,
    cwd: &Path,
    signal: &AbortSignal,
) -> Result<i32> {
    let mut command = Command::new(cmd);
    command
        .args(args.iter())
        .envs(envs)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    detach(&mut command);
    let mut child = command.spawn()?;
    loop {
        if signal.aborted() {
            #[cfg(unix)]
            // SAFETY: only sends a signal. The child has not been waited for, so its id still
            // names the group that `detach` created.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL)
            };
            let _ = child.kill();
            child.wait()?;
            bail!("the user interrupted it");
        }
        if let Some(status) = child.try_wait()? {
            return Ok(status.code().unwrap_or(-1));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// For a project where agents write. A folder laid out like a repository has its own
/// settings, which run programs: without the first option, Git would use those of any such
/// folder. The second is a program that Git runs whenever it looks at the files.
pub const SAFE_GIT: [&str; 4] = [
    "-c",
    "safe.bareRepository=explicit",
    "-c",
    "core.fsmonitor=",
];

pub fn git_command() -> Command {
    let mut command = Command::new("git");
    command.args(SAFE_GIT);
    command
}

pub fn run_command_with_output<T: AsRef<OsStr>>(
    cmd: &str,
    args: &[T],
    envs: Option<HashMap<String, String>>,
) -> Result<(bool, String, String)> {
    let mut command = match cmd {
        "git" => git_command(),
        _ => Command::new(cmd),
    };
    let output = command
        .args(args.iter())
        .envs(envs.unwrap_or_default())
        .output()?;
    let status = output.status;
    let stdout = std::str::from_utf8(&output.stdout).context("Invalid UTF-8 in stdout")?;
    let stderr = std::str::from_utf8(&output.stderr).context("Invalid UTF-8 in stderr")?;
    Ok((status.success(), stdout.to_string(), stderr.to_string()))
}

/// Split shell-like command string into arguments (quotes + backslash escapes).
fn shell_split(s: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_cur = false;
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '\\' if !in_single => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    has_cur = true;
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if has_cur {
                    args.push(std::mem::take(&mut cur));
                    has_cur = false;
                }
            }
            c => {
                cur.push(c);
                has_cur = true;
            }
        }
    }
    if in_single || in_double {
        bail!("Unterminated quote in `{s}`");
    }
    if has_cur {
        args.push(cur);
    }
    Ok(args)
}

/// Join arguments back into a shell-like command string (for display only).
fn shell_join(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.chars()
                .any(|c| c.is_whitespace() || c == '"' || c == '\'')
            {
                format!("'{}'", a.replace('\'', "'\\''"))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn run_loader_command(path: &str, extension: &str, loader_command: &str) -> Result<String> {
    let cmd_args = shell_split(loader_command)
        .with_context(|| anyhow!("Invalid document loader '{extension}': `{loader_command}`"))?;
    let mut use_stdout = true;
    let outpath = temp_file("-output-", "").display().to_string();
    let cmd_args: Vec<_> = cmd_args
        .into_iter()
        .map(|mut v| {
            if v.contains("$1") {
                v = v.replace("$1", path);
            }
            if v.contains("$2") {
                use_stdout = false;
                v = v.replace("$2", &outpath);
            }
            v
        })
        .collect();
    let cmd_eval = shell_join(&cmd_args);
    debug!("run `{cmd_eval}`");
    let (cmd, args) = cmd_args.split_at(1);
    let cmd = &cmd[0];
    if use_stdout {
        let (success, stdout, stderr) =
            run_command_with_output(cmd, args, None).with_context(|| {
                format!("Unable to run `{cmd_eval}`, Perhaps '{cmd}' is not installed?")
            })?;
        if !success {
            let err = if !stderr.is_empty() {
                stderr
            } else {
                format!("The command `{cmd_eval}` exited with non-zero.")
            };
            bail!("{err}")
        }
        Ok(stdout)
    } else {
        let status = run_command(cmd, args, None).with_context(|| {
            format!("Unable to run `{cmd_eval}`, Perhaps '{cmd}' is not installed?")
        })?;
        if status != 0 {
            bail!("The command `{cmd_eval}` exited with non-zero.")
        }
        let contents = std::fs::read_to_string(&outpath)
            .context("Failed to read file generated by the loader")?;
        Ok(contents)
    }
}

pub fn edit_file(editor: &str, path: &Path) -> Result<()> {
    if !*IS_STDIN_TERMINAL {
        let path = path.display();
        let warning = format!(
            "The input is not a terminal: if your editor needs one, edit '{path}' yourself."
        );
        crate::domain::ui_port::note(crate::domain::ui_port::Kind::Warning, &warning);
    }
    crate::domain::ui_port::suspend_external(|| {
        let mut child = Command::new(editor).arg(path).spawn()?;
        child.wait()?;
        Ok(())
    })
}
