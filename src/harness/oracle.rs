//! Native shell and diff tools of the harness:
//!
//! - `run_read`: read-only shell command (ls, rg, cat, git status/log/diff…),
//!   run WITHOUT user authorization;
//! - `run_write`: write command (everything else), run ONLY after blocking user
//!   authorization (fail-closed without a TTY);
//! - `run_oracle`: "oracle" command (tests/compilers: cargo, make, npm,
//!   pytest, go…), run without authorization;
//! - `get_git_diff`: returns the git diff of the current branch (optional
//!   `file` parameter), truncated to the same cap.
//!
//! The three shell tools share the same execution: a non-interactive shell
//! command with `cwd` = root of the current project and a timeout capped at
//! `Conversation::oracle_timeout_secs` (the tool call's `timeout_secs` parameter
//! is capped at that value). They return the exit code and the output
//! (stdout + stderr) truncated to `Conversation::max_tool_output_chars`.
//!
//! They are dispatched in `chat::eval_tool_calls` before any external tool
//! runs, like the Blackboard tools.
use crate::config::settings::Settings;
use crate::function::truncate_tool_output_with;
use crate::utils::SHELL;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// Names of the native tools run in Rust by the harness.
pub const ORACLE_TOOLS: [&str; 4] = ["run_read", "run_write", "run_oracle", "get_git_diff"];

/// `true` if `name` is a native oracle tool (`run_read` / `run_write` /
/// `run_oracle` / `get_git_diff`).
pub fn is_oracle_tool(name: &str) -> bool {
    ORACLE_TOOLS.contains(&name)
}

/// Runs a harness shell command (`run_read` / `run_write` / `run_oracle`):
/// non-interactive, cwd = project root (`cwd`), timeout = `timeout_secs`
/// capped at `max_timeout_secs`.
///
/// Returns a JSON `{exit_code, timed_out, output}` with `output` truncated to
/// `max_output_chars`.
pub fn run_oracle_in(
    cwd: &Path,
    command: &str,
    timeout_secs: Option<u64>,
    max_timeout_secs: u64,
    max_output_chars: usize,
) -> Result<Value> {
    if command.trim().is_empty() {
        bail!("Missing required parameter `command` for run_oracle");
    }
    let timeout_secs = timeout_secs
        .unwrap_or(max_timeout_secs)
        .min(max_timeout_secs)
        .max(1);
    let shell = &*SHELL;
    let mut child = std::process::Command::new(&shell.cmd)
        .arg(&shell.arg)
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Unable to spawn oracle command `{command}`"))?;

    let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs);
    let mut timed_out = false;
    let output = loop {
        match child.try_wait() {
            Ok(Some(_status)) => break child.wait_with_output(),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    timed_out = true;
                    break child.wait_with_output();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(err).context("Failed to poll oracle process"),
        }
    };
    let output = output.context("Failed to collect oracle output")?;
    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = if stderr.is_empty() {
        stdout.into_owned()
    } else if stdout.is_empty() {
        stderr.into_owned()
    } else {
        format!("{stdout}\n[stderr]\n{stderr}")
    };
    Ok(json!({
        "exit_code": exit_code,
        "timed_out": timed_out,
        "timeout_secs": timeout_secs,
        "output": truncate_tool_output_with(combined, max_output_chars),
    }))
}

/// Validates the `file` parameter of `get_git_diff`: a relative path confined to
/// the repository — rejects absolute paths and any `..` segment.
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

/// Runs `get_git_diff` in the repository `cwd`: `git diff <base>` restricted to
/// `file` if given, truncated to `max_output_chars`. The base is
/// `base_branch` in Phase 5, `HEAD` otherwise.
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
    let (ok, stdout, stderr) = run_command_with_output_in(cwd, "git", &args)?;
    if !ok {
        bail!("`git diff {base}` failed: {}", stderr.trim());
    }
    Ok(json!({
        "base": base,
        "diff": truncate_tool_output_with(stdout, max_output_chars),
    }))
}

/// Classification of a shell command: `Read` for read-only commands (run freely
/// through `run_read`), `Oracle` for "oracle" commands (tests/compilers, run
/// freely through `run_oracle`), `Write` for everything else (requires inline
/// user authorization through `run_write`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OracleCommandClass {
    Read,
    Oracle,
    Write,
}

/// Allowlist of read-only commands, run without authorization through
/// `run_read`.
const READ_ONLY_COMMANDS: [&str; 19] = [
    "ls", "tree", "cat", "grep", "rg", "find", "head", "tail", "wc", "file", "du", "pwd", "echo",
    "test", "true", "false", "git", "sort", "uniq",
];

/// Allowlist of "oracle" commands: tests/compilers, run without authorization
/// through `run_oracle` (safe commands, read-only on the code).
const ORACLE_COMMANDS: [&str; 9] = [
    "cargo", "make", "npm", "yarn", "pnpm", "pytest", "go", "rustc", "mvn",
];

/// Splits a shell command on the separators `&&`, `||`, `|`, `;`, `&`.
/// An `&` that is part of a redirection (`2>&1`, `&> /dev/null`) is NOT
/// treated as a separator.
fn split_command_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '&' if current.ends_with('>') || chars.peek() == Some(&'>') => {
                // `2>&1` or `&> ...`: a redirection, not a separator.
                current.push(c);
            }
            '&' | '|' | ';' => {
                if chars.peek() == Some(&c) {
                    chars.next();
                }
                segments.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(c),
        }
    }
    segments.push(current.trim().to_string());
    segments.retain(|s| !s.is_empty());
    segments
}

/// `true` if the segment contains an unquoted redirection (`>` or `>>`) to a
/// real target (a file). Redirections to the void (`> /dev/null`,
/// `2>/dev/null`, `2>&1`, `&> /dev/null`) are allowed and do not make the
/// segment `Write`.
fn segment_has_redirection(segment: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '>' if !in_single && !in_double => {
                // Redirection target: the token that follows the `>`.
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] == b' ' {
                    j += 1;
                }
                let target = segment[j..].split_whitespace().next().unwrap_or("");
                if target != "/dev/null" && target != "&1" {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// `true` if the relative path (`./...` or `../...`) points to a local
/// executable.
fn is_local_executable(path: &str) -> bool {
    let p = std::path::Path::new(path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match std::fs::metadata(p) {
            Ok(md) => md.is_file() && md.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        }
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Classifies a single segment (without separators): `Read` if the invoked
/// binary is in the read-only allowlist, `Oracle` if it is in the oracle
/// allowlist, `Write` otherwise. A relative `./`/`../` path to a local
/// executable is treated as `Read`; a `>` redirection to a real file makes the
/// segment `Write` (redirections to `/dev/null` or `2>&1` are allowed). A
/// `cd <dir>` segment (without redirection) is a neutral directory change:
/// `None` (ignored for the classification).
fn classify_segment(segment: &str) -> Option<OracleCommandClass> {
    if segment_has_redirection(segment) {
        return Some(OracleCommandClass::Write);
    }
    let raw_first = segment.split_whitespace().next().unwrap_or("");
    // `cd <dir>` alone: neutral directory change, ignored.
    if raw_first == "cd" {
        return None;
    }
    if (raw_first.starts_with("./") || raw_first.starts_with("../"))
        && is_local_executable(raw_first)
    {
        return Some(OracleCommandClass::Read);
    }
    let first =
        raw_first.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-');
    // Normalizes the basename (e.g. /usr/bin/git -> git).
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    if READ_ONLY_COMMANDS.contains(&base) {
        Some(OracleCommandClass::Read)
    } else if ORACLE_COMMANDS.contains(&base) {
        Some(OracleCommandClass::Oracle)
    } else {
        Some(OracleCommandClass::Write)
    }
}

/// Classification of a shell command: it is split on `&&`, `||`, `|`, `;`, `&`
/// and each segment is classified by its basename. `cd <dir>` segments (neutral
/// directory changes) are ignored. `Read` if ALL remaining segments are
/// read-only, `Oracle` if all are read-only or oracle (at least one oracle),
/// `Write` otherwise. A `>` redirection to a real file in any segment makes the
/// command `Write` (redirections to `/dev/null` or `2>&1` are allowed).
pub fn classify_oracle_command(command: &str) -> OracleCommandClass {
    let segments = split_command_segments(command);
    if segments.is_empty() {
        return OracleCommandClass::Write;
    }
    let classes: Vec<OracleCommandClass> = segments
        .iter()
        .filter_map(|s| classify_segment(s))
        .collect();
    if classes.is_empty() {
        // Only `cd`s: neutral, classified as Read (no effect).
        return OracleCommandClass::Read;
    }
    if classes.iter().all(|c| *c == OracleCommandClass::Read) {
        OracleCommandClass::Read
    } else if classes
        .iter()
        .all(|c| *c == OracleCommandClass::Read || *c == OracleCommandClass::Oracle)
        && classes.contains(&OracleCommandClass::Oracle)
    {
        OracleCommandClass::Oracle
    } else {
        OracleCommandClass::Write
    }
}

/// Classifies a command for a given tool: `run_read` accepts only `Read`,
/// `run_oracle` accepts only `Oracle`, `run_write` accepts the rest (`Write`).
/// Returns `Ok(class)` if the tool accepts the command, `Err(class)` otherwise.
pub fn classify_for_tool(
    tool: &str,
    command: &str,
) -> std::result::Result<OracleCommandClass, OracleCommandClass> {
    let class = classify_oracle_command(command);
    let accepted = match tool {
        "run_read" => class == OracleCommandClass::Read,
        "run_oracle" => class == OracleCommandClass::Oracle,
        "run_write" => class == OracleCommandClass::Write,
        _ => false,
    };
    if accepted { Ok(class) } else { Err(class) }
}

/// Runs a harness shell command without blocking the tokio executor: delegates
/// to `tokio::task::spawn_blocking`.
pub async fn run_oracle_blocking(
    cwd: PathBuf,
    command: String,
    timeout_secs: Option<u64>,
    max_timeout_secs: u64,
    max_output_chars: usize,
) -> Result<Value> {
    tokio::task::spawn_blocking(move || {
        run_oracle_in(
            &cwd,
            &command,
            timeout_secs,
            max_timeout_secs,
            max_output_chars,
        )
    })
    .await
    .context("run_oracle spawn_blocking join error")?
}

fn run_command_with_output_in(
    cwd: &Path,
    cmd: &str,
    args: &[&str],
) -> Result<(bool, String, String)> {
    let output = std::process::Command::new(cmd)
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("Unable to run `{cmd}`"))?;
    let status = output.status;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Ok((status.success(), stdout, stderr))
}

/// Diff base for the current phase: `base_branch` in Phase 5, `HEAD` otherwise,
/// including outside the harness pipeline (unreadable blackboard folder).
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

/// Runs a native oracle tool (`run_read` / `run_write` / `run_oracle` /
/// `get_git_diff`) with the global config. Returns `Ok(None)` if `tool` is not
/// an oracle tool.
///
/// The shell tools (`run_read` / `run_write` / `run_oracle`) run in
/// `spawn_blocking` (so they do not block tokio); `get_git_diff` chooses its
/// base from the current phase.
pub async fn eval_oracle_tool(
    settings: &Settings,
    tool: &str,
    arguments: &Value,
) -> Result<Option<Value>> {
    if !is_oracle_tool(tool) {
        return Ok(None);
    }
    let cwd = std::env::current_dir().context("Unable to read current directory")?;
    let max_timeout = settings.harness.read().oracle_timeout_secs;
    let max_chars = settings.tools.read().max_tool_output_chars;
    let result = match tool {
        "run_read" | "run_write" | "run_oracle" => {
            let command = arguments
                .get("command")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `command` for {tool}")
                })?;
            // Each tool accepts only its own class of command.
            if let Err(class) = classify_for_tool(tool, command) {
                bail!(
                    "Tool `{tool}` does not accept the command `{command}` (classified as {class:?}): \
                     use run_read (read-only), run_oracle (tests/compilers) or run_write (write, with authorization)"
                );
            }
            let timeout_secs = arguments.get("timeout_secs").and_then(|v| v.as_u64());
            run_oracle_blocking(
                cwd,
                command.to_string(),
                timeout_secs,
                max_timeout,
                max_chars,
            )
            .await?
        }
        "get_git_diff" => {
            let file = arguments.get("file").and_then(|v| v.as_str());
            let base = diff_base_for_current_phase();
            get_git_diff_in(&cwd, file, &base, max_chars)?
        }
        _ => unreachable!(),
    };
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::{
        OracleCommandClass, classify_for_tool, classify_oracle_command, eval_oracle_tool,
        get_git_diff_in, is_oracle_tool, json, run_command_with_output_in, run_oracle_blocking,
        run_oracle_in, truncate_tool_output_with,
    };
    use crate::chat::AppContext;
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
    fn classify_read_pipes_and_dev_null_redirections() {
        assert_eq!(
            classify_oracle_command("rg foo | sort | head"),
            OracleCommandClass::Read
        );
        assert_eq!(
            classify_oracle_command("git log 2>/dev/null"),
            OracleCommandClass::Read
        );
        assert_eq!(classify_oracle_command("ls 2>&1"), OracleCommandClass::Read);
        assert_eq!(
            classify_oracle_command("ls > /dev/null"),
            OracleCommandClass::Read
        );
        assert_eq!(
            classify_oracle_command("ls &> /dev/null"),
            OracleCommandClass::Read
        );
        assert_eq!(
            classify_oracle_command("ls > out.txt"),
            OracleCommandClass::Write
        );
    }

    #[test]
    fn run_oracle_true_exit_code_zero() {
        let dir = temp_dir("true");
        let out = run_oracle_in(&dir, "true", None, 600, 12_000).unwrap();
        assert_eq!(out["exit_code"], 0);
        assert_eq!(out["timed_out"], false);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_oracle_false_exit_code_nonzero() {
        let dir = temp_dir("false");
        let out = run_oracle_in(&dir, "false", None, 600, 12_000).unwrap();
        assert_eq!(out["exit_code"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_oracle_echo_output() {
        let dir = temp_dir("echo");
        let out = run_oracle_in(&dir, "echo hello-oracle", None, 600, 12_000).unwrap();
        assert_eq!(out["exit_code"], 0);
        assert!(out["output"].as_str().unwrap().contains("hello-oracle"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_oracle_timeout_is_capped_and_kills() {
        let dir = temp_dir("timeout");
        // Requested timeout of 3600 but capped at 1s -> clean kill after ~1s
        let out = run_oracle_in(&dir, "sleep 30", Some(3600), 1, 12_000).unwrap();
        assert_eq!(out["timed_out"], true);
        assert_eq!(out["timeout_secs"], 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_oracle_output_truncated_to_max() {
        let dir = temp_dir("trunc");
        let out = run_oracle_in(&dir, "echo 0123456789", None, 600, 5).unwrap();
        let output = out["output"].as_str().unwrap();
        assert!(output.starts_with("01234"));
        assert!(output.contains("TRUNCATED"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncate_respects_configured_max() {
        let s = "abcdefghij".to_string();
        let t = truncate_tool_output_with(s, 4);
        assert!(t.starts_with("abcd"));
        assert!(t.contains("limit: 4"));
        let t2 = truncate_tool_output_with("abc".to_string(), 10);
        assert_eq!(t2, "abc");
    }

    #[test]
    fn get_git_diff_on_temp_repo() {
        let dir = temp_dir("git");
        let git = |args: &[&str]| run_command_with_output_in(&dir, "git", args).unwrap();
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
        // restricted to one file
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

    #[test]
    fn get_git_diff_rejects_empty_file() {
        let dir = temp_dir("git-empty");
        assert!(get_git_diff_in(&dir, Some("   "), "HEAD", 12_000).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn classify_oracle_command_read_oracle_write_c78() {
        use OracleCommandClass::{Oracle, Read, Write};
        // Read: pure read-only commands.
        for cmd in [
            "git status",
            "git log --oneline",
            "git diff HEAD",
            "git show HEAD:file",
            "ls -la",
            "cat src/main.rs",
            "rg foo",
            "grep -r foo .",
            "tree src",
            "head -n 10 f",
            "tail -n 5 f",
            "find . -name '*.rs'",
            "wc -l f",
            "file f",
            "du -sh .",
            "echo hello",
            "/usr/bin/git status",
        ] {
            assert_eq!(classify_oracle_command(cmd), Read, "cmd: {cmd}");
        }
        // Oracle: tests/compilers.
        for cmd in [
            "cargo test",
            "cargo build",
            "cargo check",
            "cargo clippy",
            "cargo fmt --check",
            "make test",
            "npm test",
            "pytest",
            "go test ./...",
        ] {
            assert_eq!(classify_oracle_command(cmd), Oracle, "cmd: {cmd}");
        }
        // Write: everything else.
        for cmd in [
            "rm -rf /",
            "touch x",
            "mv a b",
            "sed -i s/a/b/ f",
            ">> out",
            "sudo apt update",
        ] {
            assert_eq!(classify_oracle_command(cmd), Write, "cmd: {cmd}");
        }
    }

    #[test]
    fn classify_oracle_command_segments_c21() {
        use OracleCommandClass::{Oracle, Read, Write};
        // Local executable for relative paths ./...
        let bin = std::path::PathBuf::from("./penpen-test-local-bin");
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let rel = "./penpen-test-local-bin";
        // All segments read-only -> Read.
        assert_eq!(
            classify_oracle_command(&format!("{rel} | grep -qx y")),
            Read
        );
        // Mix of read + oracle -> Oracle.
        assert_eq!(
            classify_oracle_command(&format!("cargo build && {rel}")),
            Oracle
        );
        assert_eq!(classify_oracle_command("test -x ./a && echo ok"), Read);
        assert_eq!(classify_oracle_command("true || false"), Read);
        assert_eq!(classify_oracle_command("ls ; pwd | wc -l"), Read);
        assert_eq!(classify_oracle_command("cargo test && ls"), Oracle);
        // As soon as one segment is Write -> Write.
        assert_eq!(classify_oracle_command("rm -rf x"), Write);
        assert_eq!(classify_oracle_command("echo hi > file"), Write);
        assert_eq!(classify_oracle_command("ls && rm -rf x"), Write);
        assert_eq!(classify_oracle_command("ls | tee out.txt"), Write);
        assert_eq!(classify_oracle_command("cargo test && rm x"), Write);
        let _ = fs::remove_file(&bin);
    }

    #[test]
    fn classify_oracle_command_cd_is_neutral() {
        use OracleCommandClass::{Oracle, Read, Write};
        // `cd <dir>` alone is ignored: the class comes from the other segments.
        assert_eq!(
            classify_oracle_command("cd my_project && cargo run"),
            Oracle
        );
        assert_eq!(
            classify_oracle_command("cd my_project && cargo build"),
            Oracle
        );
        assert_eq!(classify_oracle_command("cd x && ls"), Read);
        assert_eq!(classify_oracle_command("cd x && rm -rf /"), Write);
        assert_eq!(classify_oracle_command("cd x"), Read);
        // `cd` with a redirection stays Write.
        assert_eq!(classify_oracle_command("cd x > f"), Write);
    }

    #[test]
    fn classify_for_tool_accepts_only_its_class() {
        use OracleCommandClass::{Oracle, Read, Write};
        // run_read accepts only Read.
        assert_eq!(classify_for_tool("run_read", "ls -la"), Ok(Read));
        assert_eq!(classify_for_tool("run_read", "cargo test"), Err(Oracle));
        assert_eq!(classify_for_tool("run_read", "rm -rf x"), Err(Write));
        // run_oracle accepts only Oracle.
        assert_eq!(classify_for_tool("run_oracle", "cargo test"), Ok(Oracle));
        assert_eq!(classify_for_tool("run_oracle", "ls"), Err(Read));
        assert_eq!(classify_for_tool("run_oracle", "rm x"), Err(Write));
        // run_write accepts only Write.
        assert_eq!(classify_for_tool("run_write", "rm -rf x"), Ok(Write));
        assert_eq!(classify_for_tool("run_write", "ls"), Err(Read));
        assert_eq!(classify_for_tool("run_write", "cargo test"), Err(Oracle));
    }

    #[test]
    fn get_git_diff_truncated() {
        let dir = temp_dir("git-trunc");
        let git = |args: &[&str]| run_command_with_output_in(&dir, "git", args).unwrap();
        assert!(git(&["init"]).0);
        assert!(git(&["config", "user.email", "t@e.com"]).0);
        assert!(git(&["config", "user.name", "T"]).0);
        fs::write(dir.join("b.txt"), "x\n").unwrap();
        assert!(git(&["add", "b.txt"]).0);
        assert!(git(&["commit", "-m", "i"]).0);
        fs::write(dir.join("b.txt"), "0123456789\n").unwrap();
        let out = get_git_diff_in(&dir, None, "HEAD", 10).unwrap();
        assert!(out["diff"].as_str().unwrap().contains("TRUNCATED"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn non_oracle_tool_returns_none() {
        let config = AppContext::default();
        assert!(
            eval_oracle_tool(&config.settings, "read_spec", &json!({}))
                .await
                .unwrap()
                .is_none()
        );
        assert!(is_oracle_tool("run_read"));
        assert!(is_oracle_tool("run_write"));
        assert!(is_oracle_tool("run_oracle"));
        assert!(is_oracle_tool("get_git_diff"));
        assert!(!is_oracle_tool("code_read"));
    }

    #[tokio::test]
    async fn run_oracle_via_spawn_blocking_works() {
        let dir = temp_dir("spawn");
        let out = run_oracle_blocking(dir.clone(), "echo spawn-ok".to_string(), None, 600, 12_000)
            .await
            .unwrap();
        assert_eq!(out["exit_code"], 0);
        assert!(out["output"].as_str().unwrap().contains("spawn-ok"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn eval_oracle_tool_rejects_wrong_class() {
        let config = AppContext::default();
        // run_read on a write command -> error.
        let err = eval_oracle_tool(
            &config.settings,
            "run_read",
            &json!({"command": "rm -rf /tmp/x"}),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("run_read"), "err: {err}");
        // run_oracle on `ls` (read-only) -> error.
        let err = eval_oracle_tool(&config.settings, "run_oracle", &json!({"command": "ls"}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("run_oracle"), "err: {err}");
        // run_write on an oracle command -> error.
        let err = eval_oracle_tool(
            &config.settings,
            "run_write",
            &json!({"command": "cargo test"}),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("run_write"), "err: {err}");
        // run_read on a read-only command -> OK.
        let out = eval_oracle_tool(
            &config.settings,
            "run_read",
            &json!({"command": "echo read-ok"}),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(out["exit_code"], 0);
        assert!(out["output"].as_str().unwrap().contains("read-ok"));
    }
}
