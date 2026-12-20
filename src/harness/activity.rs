//! Agent activity log: `logs.csv`, next to the blackboard. Archived with it.
//!
//! Each row says what it is about in `subject`: the deliverable, and the task within it
//! (`D-2/T-5`), as the harness set it before the agents ran. The rows of `harness` are
//! the steps of the harness itself: a deliverable started, an acceptance failed, a review
//! asked for changes, the user decided.
use crate::chat::TokenUsage;
use crate::config::settings::{HarnessSettings, Shared};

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

/// The column of `event`, counted from 0.
const EVENT_COLUMN: usize = 5;

/// In the detail of a request whose model has no price.
pub const WITHOUT_PRICE: &str = ", no price";

static ACTIVITY_LOCK: Mutex<()> = Mutex::new(());

/// What the rows logged from now on are about, such as `I-1` or `D-2/T-5`, for each lane:
/// design (`specs`), plan (`audit`/`plan`), and build (`exec`/`review`).
static SUBJECT: Mutex<[String; crate::harness::lane::Lane::COUNT]> =
    Mutex::new([String::new(), String::new(), String::new()]);

/// The active phase of each lane, so design (`Phase 1`), plan (`Phase 2..3`), and build
/// (`Phase 4..5`) do not stamp each other's rows with another lane's phase from `state.yaml`.
static PHASE: Mutex<[Option<crate::harness::state::Phase>; crate::harness::lane::Lane::COUNT]> =
    Mutex::new([None, None, None]);

pub fn set_subject(subject: &str) {
    let lane = crate::harness::lane::current().index();
    SUBJECT.lock().unwrap_or_else(|v| v.into_inner())[lane] = subject.to_string();
}

pub fn current_subject() -> String {
    let lane = crate::harness::lane::current().index();
    SUBJECT.lock().unwrap_or_else(|v| v.into_inner())[lane].clone()
}

pub fn set_phase(phase: crate::harness::state::Phase) {
    let lane = crate::harness::lane::current().index();
    PHASE.lock().unwrap_or_else(|v| v.into_inner())[lane] = Some(phase);
}

pub fn current_phase() -> Option<crate::harness::state::Phase> {
    let lane = crate::harness::lane::current().index();
    PHASE.lock().unwrap_or_else(|v| v.into_inner())[lane]
}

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
    let lane = crate::harness::lane::current().as_str();
    let row = activity_row(
        &ts,
        lane,
        phase,
        &current_subject(),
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
    current_phase()
        .or_else(|| crate::harness::state::current_phase(dir).ok())
        .map(|p| p.as_str().to_string())
        .unwrap_or_default()
}

/// What all the agents of the session spent, with rotated and legacy (`activity.csv`) rows.
pub fn total_usage(dir: &Path) -> TokenUsage {
    let mut total = TokenUsage::default();
    let files = [
        dir.join("activity.csv.1"),
        dir.join("activity.csv"),
        dir.join(format!("{ACTIVITY_FILE}.1")),
        activity_path(dir),
    ];
    for path in files {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let event_col = text
            .lines()
            .next()
            .and_then(|header| header.split(',').position(|col| col == "event"))
            .unwrap_or(EVENT_COLUMN);
        // By the column of the event, as a detail can quote another row.
        for line in text
            .lines()
            .filter(|v| v.split(',').nth(event_col) == Some("llm_round"))
        {
            // From the end, as the detail may contain commas.
            let mut fields = line.rsplit(',');
            let cost = fields.next().and_then(|v| v.parse().ok());
            let mut tokens = fields.skip(1).map(|v| v.parse().ok());
            let mut next = || tokens.next().flatten();
            if let (Some(cost), Some(output), Some(cached), Some(input)) =
                (cost, next(), next(), next())
            {
                total.add(&TokenUsage {
                    input_tokens: input,
                    output_tokens: output,
                    cached_tokens: cached,
                    cost_usd: cost,
                    requests: 1,
                    has_unknown_cost: line.contains(WITHOUT_PRICE),
                });
            }
        }
    }
    total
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
    // The cached tokens are in the input.
    let total = input_tokens.saturating_add(output_tokens);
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

/// The resident memory of this process, in KiB, when the system says it.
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

/// A step of the harness, not of an agent. The resident memory of the process is
/// recorded with it, so a run can be profiled from `logs.csv` alone.
pub fn harness_event(harness: &Shared<HarnessSettings>, event: &str, detail: &str) {
    if let Some(rss_kb) = current_rss_kb() {
        log_event(
            harness,
            "harness",
            "rss_kb",
            "",
            &format!("{event}: {rss_kb}"),
            "",
            0,
            0,
            0,
            0.0,
        );
    }
    log_event(harness, "harness", event, "", detail, "", 0, 0, 0, 0.0);
}

/// The archived log directory to summarize on exit when a feature is closed and quit.
static LAST_LOG_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn set_last_log_dir(dir: PathBuf) {
    *LAST_LOG_DIR.lock().unwrap_or_else(|v| v.into_inner()) = Some(dir);
}

pub fn take_last_log_dir() -> Option<PathBuf> {
    LAST_LOG_DIR
        .lock()
        .unwrap_or_else(|v| v.into_inner())
        .take()
}

pub fn has_activity_log(dir: &Path) -> bool {
    [
        ACTIVITY_FILE,
        "logs.csv.1",
        "activity.csv",
        "activity.csv.1",
    ]
    .iter()
    .any(|name| dir.join(name).exists())
}

/// Summarizes the harness log files in `dir` (including rotated and legacy `activity.csv`).
/// Returns `Ok(None)` when no log file exists in `dir`.
pub fn summarize_log(dir: &Path) -> Result<Option<String>> {
    let _guard = ACTIVITY_LOCK.lock().unwrap_or_else(|v| v.into_inner());
    crate::harness::activity_summary::summarize_dir(dir)
}

/// Atomically writes `summary` to `dir/summary.txt` so a failed write preserves any prior file.
pub fn save_summary_file(dir: &Path, summary: &str) -> Result<PathBuf> {
    static NEXT_TMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_TMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = dir.join(SUMMARY_FILE);
    let tmp = dir.join(format!("{SUMMARY_FILE}.tmp.{}.{seq}", std::process::id()));
    let write_res = (|| -> Result<()> {
        let mut file = File::create(&tmp)
            .with_context(|| format!("Unable to create temp summary file `{}`", tmp.display()))?;
        file.write_all(summary.as_bytes())
            .with_context(|| format!("Unable to write temp summary file `{}`", tmp.display()))?;
        file.write_all(b"\n")
            .with_context(|| format!("Unable to write temp summary file `{}`", tmp.display()))?;
        file.sync_all()
            .with_context(|| format!("Unable to sync temp summary file `{}`", tmp.display()))?;
        std::fs::rename(&tmp, &path)
            .with_context(|| format!("Unable to replace summary file `{}`", path.display()))?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_res.map(|()| path)
}

/// Summarizes the logs in `dir` and writes the result to `dir/summary.txt`.
/// Returns `Ok(None)` when no log file exists in `dir`.
pub fn write_summary(dir: &Path) -> Result<Option<(PathBuf, String)>> {
    let Some(summary) = summarize_log(dir)? else {
        return Ok(None);
    };
    let path = save_summary_file(dir, &summary)?;
    Ok(Some((path, summary)))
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
    fn rss_is_known_on_linux() {
        #[cfg(target_os = "linux")]
        assert!(super::current_rss_kb().is_some_and(|kb| kb > 0));
    }

    #[test]
    fn each_row_says_what_it_is_about() {
        let dir = temp_dir("subject");
        super::set_subject("D-2/T-5");
        append_activity(
            &dir,
            10,
            "p",
            "dev",
            "tool_call",
            "",
            "",
            "",
            0,
            0,
            0,
            0,
            0.0,
        )
        .unwrap();
        super::set_subject("");
        let text = fs::read_to_string(activity_path(&dir)).unwrap();
        let row = text.lines().nth(1).unwrap();
        assert_eq!(row.split(',').nth(1), Some("design"), "{row}");
        assert_eq!(row.split(',').nth(3), Some("D-2/T-5"), "{row}");
        assert_eq!(row.split(',').nth(super::EVENT_COLUMN), Some("tool_call"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_lane_records_its_own_lane_and_phase() {
        let dir = temp_dir("lanes");
        super::set_phase(crate::harness::state::Phase::Phase1Spec);
        let design_phase = super::current_phase_str(&dir);
        assert_eq!(design_phase, "Phase 1 (Spec)");
        let dir_build = dir.clone();
        let handle = crate::harness::lane::spawn_build(
            &crate::chat::AppContext::default(),
            move |_| async move {
                super::set_phase(crate::harness::state::Phase::Phase4Exec);
                let build_phase = super::current_phase_str(&dir_build);
                assert_eq!(build_phase, "Phase 4 (Exec)");
                append_activity(
                    &dir_build,
                    10,
                    &build_phase,
                    "dev",
                    "tool_call",
                    "",
                    "",
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                )
                .unwrap();
            },
        )
        .unwrap();
        handle.join().unwrap();
        assert_eq!(super::current_phase_str(&dir), "Phase 1 (Spec)");
        let text = fs::read_to_string(activity_path(&dir)).unwrap();
        let row = text.lines().nth(1).unwrap();
        assert_eq!(row.split(',').nth(1), Some("build"), "{row}");
        assert_eq!(row.split(',').nth(2), Some("Phase 4 (Exec)"), "{row}");
        let _ = fs::remove_dir_all(&dir);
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
    fn rotation_creates_logs_csv_1() {
        let dir = temp_dir("rotation");
        for i in 0..5 {
            append_activity(&dir, 5, "p", "r", "e", "", "", "", i, 0, 0, i, 0.0).unwrap();
        }
        append_activity(&dir, 5, "p", "r", "e", "", "", "", 99, 0, 0, 99, 0.0).unwrap();
        let rotated = dir.join("logs.csv.1");
        assert!(rotated.exists(), "logs.csv.1 must exist after rotation");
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
    fn the_total_usage_adds_up_the_calls_to_models() {
        let dir = temp_dir("total");
        let log = |event: &str, detail: &str, input, cached, output, cost| {
            let total = input + output;
            append_activity(
                &dir, 100, "p", "dev", event, "", detail, "m", input, cached, output, total, cost,
            )
            .unwrap();
        };
        log("llm_round", "round 0, cache 10%", 100, 10, 5, 0.5);
        log("llm_round", "with, commas", 200, 20, 7, 0.25);
        // Already counted round by round.
        log("delegate_end", "", 300, 30, 12, 0.0);
        let usage = super::total_usage(&dir);
        assert_eq!((usage.input_tokens, usage.cached_tokens), (300, 30));
        assert_eq!((usage.output_tokens, usage.cost_usd), (12, 0.75));
        assert_eq!((usage.requests, usage.has_unknown_cost), (2, false));

        let quote = "p,D-1,dev,llm_round, read from the log";
        log("tool_result", quote, 900, 90, 9, 9.0);
        log("llm_round", "round 2, no price", 1, 0, 1, 0.0);
        std::fs::rename(dir.join(super::ACTIVITY_FILE), dir.join("logs.csv.1")).unwrap();
        log("llm_round", "round 3", 10, 0, 1, 0.0);
        let usage = super::total_usage(&dir);
        assert_eq!((usage.input_tokens, usage.requests), (311, 4));
        assert!(usage.has_unknown_cost);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn llm_round_detail_carries_the_cache_ratio() {
        let dir = temp_dir("llm-round-detail");
        append_activity(
            &dir,
            100,
            "p",
            "dev",
            "llm_round",
            "",
            "round 2 cache 80%",
            "m",
            100,
            80,
            5,
            105,
            0.5,
        )
        .unwrap();
        let text = fs::read_to_string(activity_path(&dir)).unwrap();
        let line = text.lines().find(|l| l.contains(",llm_round,")).unwrap();
        assert!(
            line.contains("round 2 cache 80%"),
            "the detail must carry the cache ratio, got: {line}"
        );
        // The ratio lives in the detail field: the CSV schema is unchanged, so the
        // row keeps exactly the header's field count (the detail has no comma here).
        assert_eq!(line.split(',').count(), ACTIVITY_HEADER.split(',').count());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn total_usage_combines_legacy_and_current_logs() {
        let dir = temp_dir("legacy-total");
        let legacy = format!(
            "{ACTIVITY_HEADER}\n2026-01-01T00-00-00,build,p,D-1,dev,llm_round,,\"round 0, cache 10%\",m,100,10,5,105,0.500000\n"
        );
        fs::write(dir.join("activity.csv"), legacy).unwrap();
        append_activity(
            &dir,
            100,
            "p",
            "dev",
            "llm_round",
            "",
            "round 1",
            "m",
            200,
            20,
            7,
            207,
            0.25,
        )
        .unwrap();
        let usage = super::total_usage(&dir);
        assert_eq!((usage.input_tokens, usage.cached_tokens), (300, 30));
        assert_eq!((usage.output_tokens, usage.cost_usd), (12, 0.75));
        assert_eq!(usage.requests, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn summarize_log_returns_none_without_log_and_summarizes_with_log() {
        let dir = temp_dir("summarize");
        assert_eq!(super::summarize_log(&dir).unwrap(), None);

        super::set_last_log_dir(dir.clone());
        assert_eq!(super::take_last_log_dir(), Some(dir.clone()));
        assert_eq!(super::take_last_log_dir(), None);

        append_activity(
            &dir,
            100,
            "Phase 4 (Exec)",
            "dev",
            "llm_round",
            "",
            "round 1, cache 50%",
            "mistral:large",
            1000,
            500,
            100,
            1100,
            0.25,
        )
        .unwrap();
        let summary = super::summarize_log(&dir).unwrap().expect("summary output");
        assert!(summary.contains("PenPen Activity Summary"), "{summary}");
        assert!(summary.contains("mistral:large"), "{summary}");
        assert!(summary.contains("50.0%"), "{summary}");

        let (path, written) = super::write_summary(&dir).unwrap().expect("saved summary");
        assert_eq!(path, dir.join(super::SUMMARY_FILE));
        assert_eq!(written, summary);
        let disk = fs::read_to_string(&path).unwrap();
        assert_eq!(disk, format!("{summary}\n"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn three_lanes_isolate_subject_phase_and_lane_label() {
        use super::{current_phase, current_subject, set_phase, set_subject};
        use crate::harness::state::Phase;
        set_subject("");
        set_phase(Phase::Phase1Spec);

        let (tx_p, rx_p) = std::sync::mpsc::channel();
        let plan_h = crate::harness::lane::spawn_plan(
            &crate::chat::AppContext::default(),
            move |_| async move {
                set_subject("I-2");
                set_phase(Phase::Phase2Audit);
                tx_p.send((
                    current_subject(),
                    current_phase(),
                    crate::harness::lane::current().as_str(),
                ))
                .unwrap();
            },
        )
        .unwrap();
        let (tx_b, rx_b) = std::sync::mpsc::channel();
        let build_h = crate::harness::lane::spawn_build(
            &crate::chat::AppContext::default(),
            move |_| async move {
                set_subject("D-1/T-3");
                set_phase(Phase::Phase4Exec);
                tx_b.send((
                    current_subject(),
                    current_phase(),
                    crate::harness::lane::current().as_str(),
                ))
                .unwrap();
            },
        )
        .unwrap();
        plan_h.join().unwrap();
        build_h.join().unwrap();

        assert_eq!(
            rx_p.recv().unwrap(),
            ("I-2".to_string(), Some(Phase::Phase2Audit), "plan")
        );
        assert_eq!(
            rx_b.recv().unwrap(),
            ("D-1/T-3".to_string(), Some(Phase::Phase4Exec), "build")
        );
        assert_eq!(current_subject(), "");
        assert_eq!(current_phase(), Some(Phase::Phase1Spec));
    }
}
