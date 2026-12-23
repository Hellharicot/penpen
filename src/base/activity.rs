//! Shared activity log CSV writer and system helpers used by both CODE and CHAT modes.
use anyhow::{Context, Result};

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const ACTIVITY_FILE: &str = "logs.csv";

/// File written next to `logs.csv` containing the human-readable activity summary.
pub const SUMMARY_FILE: &str = "summary.txt";

pub const DEFAULT_ACTIVITY_LOG_MAX_LINES: usize = 50_000;

pub const ACTIVITY_HEADER: &str = "timestamp,lane,phase,subject,role,event,tool,detail,model,input_tokens,cached_tokens,output_tokens,total_tokens,cost_usd";

/// In the detail of a request whose model has no price.
pub const WITHOUT_PRICE: &str = ", no price";

pub static ACTIVITY_LOCK: Mutex<()> = Mutex::new(());

pub fn timestamp() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H-%M-%S").to_string()
}

pub fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches flat CSV activity log columns"
)]
pub fn activity_row(
    timestamp: &str,
    lane: &str,
    phase: &str,
    subject: &str,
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
    let fields = [
        timestamp, lane, phase, subject, role, event, tool, detail, model,
    ];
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

#[expect(
    clippy::too_many_arguments,
    reason = "matches flat CSV activity log columns"
)]
pub fn append_activity_row(
    dir: &Path,
    max_lines: usize,
    lane: &str,
    phase: &str,
    subject: &str,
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
    let ts = timestamp();
    let row = activity_row(
        &ts,
        lane,
        phase,
        subject,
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

/// The resident memory of this process, in KiB, when the system says it.
#[cfg_attr(
    target_os = "macos",
    expect(unsafe_code, reason = "queries process RSS via libc::getrusage")
)]
pub fn current_rss_kb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        status.lines().find_map(|line| {
            line.strip_prefix("VmRSS:")
                .and_then(|v| v.split_whitespace().next())
                .and_then(|v| v.parse().ok())
        })
    }
    #[cfg(target_os = "macos")]
    {
        // On macOS, `ru_maxrss` is in bytes; on Linux, in KiB.
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            Some(usage.ru_maxrss as u64 / 1024)
        } else {
            None
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}
