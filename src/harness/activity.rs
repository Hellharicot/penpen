//! Agent activity log in the blackboard: an `activity.csv` file at the root of
//! the project's harness folder.
//!
//! - parsable CSV format (Google Sheets), RFC4180 quoting;
//! - columns: `timestamp,phase,role,event,tool,detail,model,input_tokens,cached_tokens,output_tokens,total_tokens,cost_usd`;
//! - serialized appends (global mutex), idempotent header;
//! - capped at ~50k lines, with rotation to `activity.csv.1`;
//! - archived with the blackboard (`archive_blackboard`) and restored on `:reload`.
//!
//! This module makes no LLM call.
use crate::config::settings::{HarnessSettings, Shared};

use anyhow::{Context, Result};

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Name of the activity file at the root of the blackboard.
pub const ACTIVITY_FILE: &str = "activity.csv";

/// Default cap on the number of lines in `activity.csv` (rotated beyond it).
pub const DEFAULT_ACTIVITY_LOG_MAX_LINES: usize = 50_000;

/// Hard cap on the number of lines returned by `read_activity`.
pub const READ_ACTIVITY_MAX_LINES: usize = 200;

/// CSV header (idempotent: written only if the file is empty).
pub const ACTIVITY_HEADER: &str = "timestamp,phase,role,event,tool,detail,model,input_tokens,cached_tokens,output_tokens,total_tokens,cost_usd";

/// Global mutex serializing all appends (process-wide).
static ACTIVITY_LOCK: Mutex<()> = Mutex::new(());

/// RFC4180 escaping of a CSV field: quoted if the field contains
/// `,` `"` `\n` or `\r`, with inner `"` doubled.
pub fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Serializes an activity row as CSV (12 columns).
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

/// Path of the activity file in the blackboard folder `dir`.
pub fn activity_path(dir: &Path) -> PathBuf {
    dir.join(ACTIVITY_FILE)
}

/// Counts the lines of the file (0 if absent).
fn count_lines(path: &Path) -> Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let file = File::open(path).with_context(|| format!("Unable to open `{}`", path.display()))?;
    Ok(BufReader::new(file).lines().count())
}

/// Appends a row to `activity.csv` in `dir` (idempotent header, rotation to
/// `activity.csv.1` beyond `max_lines`). Serialized by a global mutex.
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
    // Rotation: beyond the cap, `activity.csv` -> `activity.csv.1`.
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

/// Current phase derived from `state.yaml` (best-effort, `""` if unavailable).
pub fn current_phase_str(dir: &Path) -> String {
    crate::harness::state::current_phase(dir)
        .map(|p| p.as_str().to_string())
        .unwrap_or_default()
}

/// Reads the last `n` lines of `activity.csv` (header included), with a hard
/// cap of [`READ_ACTIVITY_MAX_LINES`] lines. Returns an empty string if the
/// file does not exist.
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

/// `true` if the activity log is enabled (`harness.activity_log`, default true).
pub fn activity_log_enabled(harness: &Shared<HarnessSettings>) -> bool {
    harness.read().activity_log
}

/// Configured line cap (`harness.activity_log_max_lines`, default 50k).
pub fn activity_log_max_lines(harness: &Shared<HarnessSettings>) -> usize {
    harness.read().activity_log_max_lines
}

/// Best-effort log of an activity event (errors are never propagated: a failed
/// log must not break the harness).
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
    use super::{
        ACTIVITY_HEADER, activity_path, activity_row, append_activity, csv_escape,
        read_activity_tail,
    };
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
    fn activity_row_has_12_columns() {
        let row = activity_row(
            "2024-01-01T00-00-00",
            "Phase 1",
            "%lead%",
            "llm_round",
            "",
            "d,etail",
            "m1",
            1,
            2,
            3,
            6,
            0.5,
        );
        // 7 text fields + 5 numeric ones = 12 columns (the detail contains a
        // comma but is quoted, so it does not count as a separator).
        assert_eq!(row.matches(',').count(), 12);
        assert!(row.starts_with(
            "2024-01-01T00-00-00,Phase 1,%lead%,llm_round,,\"d,etail\",m1,1,2,3,6,0.500000"
        ));
    }

    #[test]
    fn append_writes_idempotent_header() {
        let dir = temp_dir("header");
        append_activity(
            &dir, 100, "Phase 1", "%lead%", "close", "", "", "", 0, 0, 0, 0, 0.0,
        )
        .unwrap();
        append_activity(
            &dir, 100, "Phase 1", "%lead%", "reload", "", "", "", 0, 0, 0, 0, 0.0,
        )
        .unwrap();
        let content = fs::read_to_string(activity_path(&dir)).unwrap();
        let header_count = content.matches(ACTIVITY_HEADER).count();
        assert_eq!(header_count, 1, "header idempotent: {content}");
        assert_eq!(content.lines().count(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotation_creates_activity_csv_1() {
        let dir = temp_dir("rotation");
        for i in 0..5 {
            append_activity(&dir, 5, "p", "r", "e", "", "", "", i, 0, 0, i, 0.0).unwrap();
        }
        // The 5 lines (header + 4) are reached, so the 5th append triggers the rotation.
        append_activity(&dir, 5, "p", "r", "e", "", "", "", 99, 0, 0, 99, 0.0).unwrap();
        let rotated = dir.join("activity.csv.1");
        assert!(
            rotated.exists(),
            "activity.csv.1 must exist after rotation"
        );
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

    #[test]
    fn read_tail_returns_last_n_lines_with_cap() {
        let dir = temp_dir("tail");
        for i in 0..10 {
            append_activity(&dir, 1000, "p", "r", "e", "", "", "", i, 0, 0, i, 0.0).unwrap();
        }
        let tail = read_activity_tail(&dir, 3).unwrap();
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[2].contains(",9,"));
        // Hard cap of 200.
        let capped = read_activity_tail(&dir, 500).unwrap();
        assert_eq!(capped.lines().count(), 11, "cap 200 > 11 lines present");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_tail_missing_file_is_empty() {
        let dir = temp_dir("missing");
        assert_eq!(read_activity_tail(&dir, 10).unwrap(), "");
        let _ = fs::remove_dir_all(&dir);
    }
}
