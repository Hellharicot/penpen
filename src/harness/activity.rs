//! Agent activity log: `activity.csv`, next to the blackboard. Archived with it and
//! restored on `:reload`.
use crate::config::settings::{HarnessSettings, Shared};

use anyhow::{Context, Result};

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const ACTIVITY_FILE: &str = "activity.csv";

pub const DEFAULT_ACTIVITY_LOG_MAX_LINES: usize = 50_000;

pub const READ_ACTIVITY_MAX_LINES: usize = 200;

pub const ACTIVITY_HEADER: &str = "timestamp,phase,role,event,tool,detail,model,input_tokens,cached_tokens,output_tokens,total_tokens,cost_usd";

static ACTIVITY_LOCK: Mutex<()> = Mutex::new(());

pub fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn activity_row(
    timestamp: &str,
    phase: &str,
    role: &str,
    event: &str,
    tool: &str,
    detail: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    cost_usd: f64,
) -> String {
    let fields = [timestamp, phase, role, event, tool, detail, model];
    let mut row = fields
        .iter()
        .map(|f| csv_escape(f))
        .collect::<Vec<_>>()
        .join(",");
    row.push_str(&format!(
        ",{input_tokens},{cached_tokens},{output_tokens},{total_tokens},{cost_usd:.6}"
    ));
    row
}

pub fn activity_path(dir: &Path) -> PathBuf {
    dir.join(ACTIVITY_FILE)
}

fn count_lines(path: &Path) -> Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let file = File::open(path).with_context(|| format!("Unable to open `{}`", path.display()))?;
    Ok(BufReader::new(file).lines().count())
}

#[allow(clippy::too_many_arguments)]
pub fn append_activity(
    dir: &Path,
    max_lines: usize,
    phase: &str,
    role: &str,
    event: &str,
    tool: &str,
    detail: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    cost_usd: f64,
) -> Result<()> {
    let _guard = ACTIVITY_LOCK.lock().unwrap();
    let path = activity_path(dir);
    if path.exists() && count_lines(&path)? >= max_lines.max(1) {
        let rotated = dir.join(format!("{ACTIVITY_FILE}.1"));
        let _ = std::fs::remove_file(&rotated);
        std::fs::rename(&path, &rotated)
            .with_context(|| format!("Unable to rotate `{}`", path.display()))?;
    }
    let needs_header = !path.exists() || count_lines(&path)? == 0;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("Unable to open `{}` for append", path.display()))?;
    if needs_header {
        writeln!(file, "{ACTIVITY_HEADER}").context("Unable to write activity header")?;
    }
    let ts = crate::harness::timestamp();
    let row = activity_row(
        &ts,
        phase,
        role,
        event,
        tool,
        detail,
        model,
        input_tokens,
        cached_tokens,
        output_tokens,
        total_tokens,
        cost_usd,
    );
    writeln!(file, "{row}").context("Unable to append activity row")?;
    Ok(())
}

pub fn current_phase_str(dir: &Path) -> String {
    crate::harness::state::current_phase(dir)
        .map(|p| p.as_str().to_string())
        .unwrap_or_default()
}

pub fn read_activity_tail(dir: &Path, n: usize) -> Result<String> {
    let path = activity_path(dir);
    if !path.exists() {
        return Ok(String::new());
    }
    let cap = n.clamp(1, READ_ACTIVITY_MAX_LINES);
    let file = File::open(&path).with_context(|| format!("Unable to open `{}`", path.display()))?;
    let lines: Vec<String> = BufReader::new(file)
        .lines()
        .collect::<std::io::Result<_>>()?;
    let start = lines.len().saturating_sub(cap);
    Ok(lines[start..].join("\n"))
}

pub fn activity_log_enabled(harness: &Shared<HarnessSettings>) -> bool {
    harness.read().activity_log
}

pub fn activity_log_max_lines(harness: &Shared<HarnessSettings>) -> usize {
    harness.read().activity_log_max_lines
}

/// Errors are swallowed: a failed log must not break the harness.
#[allow(clippy::too_many_arguments)]
pub fn log_event(
    harness: &Shared<HarnessSettings>,
    role: &str,
    event: &str,
    tool: &str,
    detail: &str,
    model: &str,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    cost_usd: f64,
) {
    if !activity_log_enabled(harness) {
        return;
    }
    let Ok(dir) = crate::harness::project_harness_dir() else {
        return;
    };
    let phase = current_phase_str(&dir);
    let total = input_tokens
        .saturating_add(cached_tokens)
        .saturating_add(output_tokens);
    let _ = append_activity(
        &dir,
        activity_log_max_lines(harness),
        &phase,
        role,
        event,
        tool,
        detail,
        model,
        input_tokens,
        cached_tokens,
        output_tokens,
        total,
        cost_usd,
    );
}

#[cfg(test)]
mod tests {
    use super::{ACTIVITY_HEADER, activity_path, append_activity, csv_escape};
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-activity-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn csv_escape_quotes_rfc4180() {
        assert_eq!(csv_escape("plain"), "plain");
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        assert_eq!(csv_escape("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_escape("line\nbreak"), "\"line\nbreak\"");
        assert_eq!(csv_escape("cr\r"), "\"cr\r\"");
    }

    #[test]
    fn rotation_creates_activity_csv_1() {
        let dir = temp_dir("rotation");
        for i in 0..5 {
            append_activity(&dir, 5, "p", "r", "e", "", "", "", i, 0, 0, i, 0.0).unwrap();
        }
        append_activity(&dir, 5, "p", "r", "e", "", "", "", 99, 0, 0, 99, 0.0).unwrap();
        let rotated = dir.join("activity.csv.1");
        assert!(rotated.exists(), "activity.csv.1 must exist after rotation");
        let current = fs::read_to_string(activity_path(&dir)).unwrap();
        assert!(
            current.starts_with(ACTIVITY_HEADER),
            "header rewritten after rotation"
        );
        assert!(
            current.contains("99"),
            "the post-rotation row is in the current file"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
