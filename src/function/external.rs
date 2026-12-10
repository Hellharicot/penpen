//! Runs a tool as an external process.
use crate::config::paths;
use crate::utils::{IS_STDOUT_TERMINAL, dimmed_text, run_command, temp_file};

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[cfg(windows)]
const PATH_SEP: &str = ";";
#[cfg(not(windows))]
const PATH_SEP: &str = ":";

pub struct ToolCommand {
    pub name: String,
    pub args: Vec<String>,
    pub envs: HashMap<String, String>,
}

impl ToolCommand {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            args: vec![],
            envs: Default::default(),
        }
    }
}

pub struct ToolRun {
    pub exit_code: i32,
    pub output: Option<String>,
    /// Tokens spent by the tool itself, when it called a model.
    pub usage: Option<ToolUsage>,
}

#[derive(Default)]
pub struct ToolUsage {
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub cost: f64,
}

pub fn run_tool_command(command: ToolCommand) -> Result<ToolRun> {
    let ToolCommand {
        name: cmd_name,
        args: cmd_args,
        mut envs,
    } = command;
    let prompt = format!("Call {cmd_name} {}", cmd_args.join(" "));
    let cmd_args: Vec<String> = cmd_args
        .iter()
        .flat_map(|a| {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(a)
                && let Some(obj) = v.as_object()
            {
                let mut out = vec![];
                for (k, val) in obj {
                    out.push(format!("--{}", k.replace('_', "-")));
                    out.push(match val {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    });
                }
                return out;
            }
            vec![a.clone()]
        })
        .collect();

    let mut bin_dirs: Vec<PathBuf> = vec![];
    if cmd_args.len() > 1 {
        let dir = paths::agent_tools_dir(&cmd_name);
        if dir.exists() {
            bin_dirs.push(dir);
        }
    }
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        bin_dirs.insert(0, exe_dir.to_path_buf());
    }
    if let Ok(entries) = fs::read_dir(paths::tools_dir()) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                bin_dirs.push(p);
            }
        }
    }
    let current_path = std::env::var("PATH").context("No PATH environment variable")?;
    let prepend_path = bin_dirs
        .iter()
        .map(|v| format!("{}{PATH_SEP}", v.display()))
        .collect::<Vec<_>>()
        .join("");
    envs.insert("PATH".into(), format!("{prepend_path}{current_path}"));

    let output_file = temp_file("-eval-", "");
    envs.insert("LLM_OUTPUT".into(), output_file.display().to_string());
    let usage_file = temp_file("-usage-", "");
    envs.insert("PENPEN_USAGE_FILE".into(), usage_file.display().to_string());

    #[cfg(windows)]
    let cmd_name = polyfill_cmd_name(&cmd_name, &bin_dirs);
    #[cfg(not(windows))]
    let cmd_name = resolve_cmd_path(&cmd_name, &bin_dirs);
    if *IS_STDOUT_TERMINAL {
        println!("{}", dimmed_text(&prompt));
    }
    let exit_code = run_command(&cmd_name, &cmd_args, Some(envs))
        .map_err(|err| anyhow!("Unable to run {cmd_name}, {err}"))?;
    let usage = read_usage(&usage_file);
    let _ = fs::remove_file(&usage_file);
    let mut output = None;
    if output_file.exists() {
        let contents =
            fs::read_to_string(&output_file).context("Failed to retrieve tool call output")?;
        if !contents.is_empty() {
            output = Some(contents);
        }
        let _ = fs::remove_file(&output_file);
    };
    Ok(ToolRun {
        exit_code,
        output,
        usage,
    })
}

/// Sums the JSON lines a tool appended to `PENPEN_USAGE_FILE`.
fn read_usage(path: &Path) -> Option<ToolUsage> {
    let contents = fs::read_to_string(path).ok()?;
    let mut usage = None;
    for line in contents.lines() {
        if let Ok(entry) = serde_json::from_str::<Value>(line) {
            let total: &mut ToolUsage = usage.get_or_insert_default();
            total.input_tokens += entry["input"].as_u64().unwrap_or(0);
            total.cached_tokens += entry["cached"].as_u64().unwrap_or(0);
            total.output_tokens += entry["output"].as_u64().unwrap_or(0);
            total.cost += entry["cost"].as_f64().unwrap_or(0.0);
        }
    }
    usage
}

#[cfg(not(windows))]
fn resolve_cmd_path<T: AsRef<Path>>(cmd_name: &str, bin_dirs: &[T]) -> String {
    if cmd_name.contains('/') {
        return cmd_name.to_string();
    }
    for dir in bin_dirs {
        for candidate in [format!("{cmd_name}.sh"), cmd_name.to_string()] {
            let path = dir.as_ref().join(&candidate);
            if path.is_file() {
                return path.display().to_string();
            }
        }
    }
    cmd_name.to_string()
}

#[cfg(windows)]
fn polyfill_cmd_name<T: AsRef<Path>>(cmd_name: &str, bin_dir: &[T]) -> String {
    let cmd_name = cmd_name.to_string();
    if let Ok(exts) = std::env::var("PATHEXT") {
        for name in exts.split(';').map(|ext| format!("{cmd_name}{ext}")) {
            for dir in bin_dir {
                let path = dir.as_ref().join(&name);
                if path.exists() {
                    return name.to_string();
                }
            }
        }
    }
    cmd_name
}
