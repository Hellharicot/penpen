//! Agent activity log: `logs.csv`, next to the blackboard. Archived with it.
//!
//! Each row says what it is about in `subject`: the deliverable, and the task within it
//! (`D-2/T-5`), as the harness set it before the agents ran. The rows of `harness` are
//! the steps of the harness itself: a deliverable started, an acceptance failed, a review
//! asked for changes, the user decided.
use crate::base::activity::ACTIVITY_LOCK;
pub use crate::base::activity::{
    ACTIVITY_FILE, ActivityRow, DEFAULT_ACTIVITY_LOG_MAX_LINES, SUMMARY_FILE, WITHOUT_PRICE,
    activity_path, append_activity_row, current_rss_kb,
};
#[cfg(test)]
pub use crate::base::activity::{ACTIVITY_HEADER, activity_row, csv_escape};
use crate::domain::config::settings::{HarnessSettings, Shared};
use crate::domain::conversation::usage::TokenUsage;

use anyhow::{Context, Result};

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The column of `event`, counted from 0.
const EVENT_COLUMN: usize = 5;

/// What the rows logged from now on are about, such as `I-1` or `D-2/T-5`, for each lane:
/// design (`specs`), plan (`audit`/`plan`), and build (`build`/`review`).
static SUBJECT: Mutex<[String; crate::infra::harness::lane::Lane::COUNT]> =
    Mutex::new([String::new(), String::new(), String::new()]);

/// The active phase of each lane, so design (`Phase 1`), plan (`Phase 2..3`), and build
/// (`Phase 4..5`) do not stamp each other's rows with another lane's phase from `state.json`.
static PHASE: Mutex<
    [Option<crate::infra::harness::board::state::Phase>; crate::infra::harness::lane::Lane::COUNT],
> = Mutex::new([None, None, None]);

pub fn set_subject(subject: &str) {
    let lane = crate::infra::harness::lane::current().index();
    SUBJECT.lock().unwrap_or_else(|v| v.into_inner())[lane] = subject.to_string();
}

// Per-task subject override used by speculative sub-tasks running concurrently on the same lane,
// so their activity rows attribute to the traced task without overwriting the lane's shared subject.
tokio::task_local! {
    static SUBJECT_OVERRIDE: String;
}

/// Runs `fut` with `subject` stamped on every activity row logged inside this async task.
pub async fn with_subject<F: std::future::Future>(subject: String, fut: F) -> F::Output {
    SUBJECT_OVERRIDE.scope(subject, fut).await
}

pub fn current_subject() -> String {
    if let Ok(subject) = SUBJECT_OVERRIDE.try_with(Clone::clone) {
        return subject;
    }
    let lane = crate::infra::harness::lane::current().index();
    SUBJECT.lock().unwrap_or_else(|v| v.into_inner())[lane].clone()
}

pub fn set_phase(phase: crate::infra::harness::board::state::Phase) {
    let lane = crate::infra::harness::lane::current().index();
    PHASE.lock().unwrap_or_else(|v| v.into_inner())[lane] = Some(phase);
}

pub fn current_phase() -> Option<crate::infra::harness::board::state::Phase> {
    let lane = crate::infra::harness::lane::current().index();
    PHASE.lock().unwrap_or_else(|v| v.into_inner())[lane]
}

/// One harness activity log entry (`lane`, `subject`, and `phase` are attached by the logger).
#[derive(Debug, Clone, Copy, Default)]
pub struct HarnessEvent<'a> {
    pub role: &'a str,
    pub event: &'a str,
    pub tool: &'a str,
    pub detail: &'a str,
    pub model: &'a str,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
}

pub fn append_activity(
    dir: &Path,
    max_lines: usize,
    phase: &str,
    total_tokens: u64,
    entry: &HarnessEvent<'_>,
) -> Result<()> {
    let lane = crate::infra::harness::lane::current().as_str();
    let subject = current_subject();
    append_activity_row(
        dir,
        max_lines,
        &ActivityRow {
            lane,
            phase,
            subject: &subject,
            role: entry.role,
            event: entry.event,
            tool: entry.tool,
            detail: entry.detail,
            model: entry.model,
            input_tokens: entry.input_tokens,
            cached_tokens: entry.cached_tokens,
            output_tokens: entry.output_tokens,
            total_tokens,
            cost_usd: entry.cost_usd,
        },
    )
}

pub fn current_phase_str(dir: &Path) -> String {
    current_phase()
        .or_else(|| crate::infra::harness::board::state::current_phase(dir).ok())
        .map(|p| p.as_str().to_string())
        .unwrap_or_default()
}

/// What all the agents of the session spent, including rotated `logs.csv.1` rows.
pub fn total_usage(dir: &Path) -> TokenUsage {
    let mut total = TokenUsage::default();
    let files = [dir.join(format!("{ACTIVITY_FILE}.1")), activity_path(dir)];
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
pub fn log_event(harness: &Shared<HarnessSettings>, entry: &HarnessEvent<'_>) {
    if !activity_log_enabled(harness) {
        return;
    }
    let Ok(dir) = crate::infra::harness::workspace::project::project_harness_dir() else {
        return;
    };
    let phase = current_phase_str(&dir);
    // The cached tokens are in the input.
    let total = entry.input_tokens.saturating_add(entry.output_tokens);
    if append_activity(&dir, activity_log_max_lines(harness), &phase, total, entry).is_ok() {
        LOGGED_THIS_RUN.store(true, Ordering::Relaxed);
    }
}

/// A step of the harness, not of an agent. The resident memory of the process is
/// recorded with it, so a run can be profiled from `logs.csv` alone.
pub fn harness_event(harness: &Shared<HarnessSettings>, event: &str, detail: &str) {
    if let Some(rss_kb) = current_rss_kb() {
        log_event(
            harness,
            &HarnessEvent {
                role: "harness",
                event: "rss_kb",
                detail: &format!("{event}: {rss_kb}"),
                ..Default::default()
            },
        );
    }
    log_event(
        harness,
        &HarnessEvent {
            role: "harness",
            event,
            detail,
            ..Default::default()
        },
    );
}

/// Tracks whether at least one activity row was appended via `log_event` in this run.
static LOGGED_THIS_RUN: AtomicBool = AtomicBool::new(false);

pub fn take_logged_this_run() -> bool {
    LOGGED_THIS_RUN.swap(false, Ordering::Relaxed)
}

/// Chooses the directory to summarize when exiting CODE mode: only when logging is enabled
/// and either a new row was written this run or a feature from this run was archived.
pub fn resolve_exit_log_dir(
    enabled: bool,
    has_new_log: bool,
    project_dir: Option<PathBuf>,
    last_archive: Option<PathBuf>,
) -> Option<PathBuf> {
    if !enabled {
        return None;
    }
    if has_new_log {
        project_dir.filter(|d| has_activity_log(d)).or(last_archive)
    } else {
        last_archive
    }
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
    [ACTIVITY_FILE, "logs.csv.1"]
        .iter()
        .any(|name| dir.join(name).exists())
}

/// Summarizes the harness log files in `dir` (including rotated `logs.csv.1`).
/// Returns `Ok(None)` when no log file exists in `dir`.
pub fn summarize_log(dir: &Path) -> Result<Option<String>> {
    let _guard = ACTIVITY_LOCK.lock().unwrap_or_else(|v| v.into_inner());
    crate::infra::harness::logs::activity_summary::summarize_dir(dir)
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

/// Summarizes the logs in `dir` and writes `dir/summary.txt`, logging a warning on failure.
pub fn write_summary_or_warn(dir: &Path) {
    if let Err(err) = write_summary(dir) {
        log::warn!("Could not write chat activity summary: {err:#}");
    }
}

/// Summarizes the logs in `dir`, prints the summary to the terminal, and saves `dir/summary.txt`.
pub fn print_and_save_summary(dir: &Path) {
    match summarize_log(dir) {
        Ok(Some(summary)) => {
            crate::domain::ui_port::show!("\n{summary}");
            match save_summary_file(dir, &summary) {
                Ok(path) => {
                    crate::domain::ui_port::show!("\nSummary saved to `{}`.", path.display());
                }
                Err(err) => {
                    crate::domain::ui_port::say!(Warning, "Could not save summary file: {err:#}");
                }
            }
        }
        Ok(None) => {}
        Err(err) => {
            crate::domain::ui_port::say!(Warning, "Could not summarize logs: {err:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ACTIVITY_HEADER, ActivityRow, HarnessEvent, activity_path, append_activity, csv_escape,
    };
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-activity-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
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
            0,
            &HarnessEvent {
                role: "dev",
                event: "tool_call",
                ..Default::default()
            },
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
        super::set_phase(crate::infra::harness::board::state::Phase::Phase1Spec);
        let design_phase = super::current_phase_str(&dir);
        assert_eq!(design_phase, "Phase 1 (Spec)");
        let dir_build = dir.clone();
        let handle = crate::infra::harness::runtime::lanes::spawn_build(
            &crate::infra::chat::AppContext::default(),
            move |_| async move {
                super::set_phase(crate::infra::harness::board::state::Phase::Phase4Build);
                let build_phase = super::current_phase_str(&dir_build);
                assert_eq!(build_phase, "Phase 4 (Build)");
                append_activity(
                    &dir_build,
                    10,
                    &build_phase,
                    0,
                    &HarnessEvent {
                        role: "dev",
                        event: "tool_call",
                        ..Default::default()
                    },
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
        assert_eq!(row.split(',').nth(2), Some("Phase 4 (Build)"), "{row}");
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
            append_activity(
                &dir,
                5,
                "p",
                i,
                &HarnessEvent {
                    role: "r",
                    event: "e",
                    input_tokens: i,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        append_activity(
            &dir,
            5,
            "p",
            99,
            &HarnessEvent {
                role: "r",
                event: "e",
                input_tokens: 99,
                ..Default::default()
            },
        )
        .unwrap();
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
                &dir,
                100,
                "p",
                total,
                &HarnessEvent {
                    role: "dev",
                    event,
                    detail,
                    model: "m",
                    input_tokens: input,
                    cached_tokens: cached,
                    output_tokens: output,
                    cost_usd: cost,
                    ..Default::default()
                },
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
            105,
            &HarnessEvent {
                role: "dev",
                event: "llm_round",
                detail: "round 2 cache 80%",
                model: "m",
                input_tokens: 100,
                cached_tokens: 80,
                output_tokens: 5,
                cost_usd: 0.5,
                ..Default::default()
            },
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
    fn summarize_log_returns_none_without_log_and_summarizes_with_log() {
        let dir = temp_dir("summarize");
        assert_eq!(super::summarize_log(&dir).unwrap(), None);

        super::set_last_log_dir(dir.clone());
        assert_eq!(super::take_last_log_dir(), Some(dir.clone()));
        assert_eq!(super::take_last_log_dir(), None);

        append_activity(
            &dir,
            100,
            "Phase 4 (Build)",
            1100,
            &HarnessEvent {
                role: "dev",
                event: "llm_round",
                detail: "round 1, cache 50%",
                model: "mistral:large",
                input_tokens: 1000,
                cached_tokens: 500,
                output_tokens: 100,
                cost_usd: 0.25,
                ..Default::default()
            },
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
        use crate::infra::harness::board::state::Phase;
        set_subject("");
        set_phase(Phase::Phase1Spec);

        let (tx_p, rx_p) = std::sync::mpsc::channel();
        let plan_h = crate::infra::harness::runtime::lanes::spawn_plan(
            &crate::infra::chat::AppContext::default(),
            move |_| async move {
                set_subject("I-2");
                set_phase(Phase::Phase2Audit);
                tx_p.send((
                    current_subject(),
                    current_phase(),
                    crate::infra::harness::lane::current().as_str(),
                ))
                .unwrap();
            },
        )
        .unwrap();
        let (tx_b, rx_b) = std::sync::mpsc::channel();
        let build_h = crate::infra::harness::runtime::lanes::spawn_build(
            &crate::infra::chat::AppContext::default(),
            move |_| async move {
                set_subject("D-1/T-3");
                set_phase(Phase::Phase4Build);
                tx_b.send((
                    current_subject(),
                    current_phase(),
                    crate::infra::harness::lane::current().as_str(),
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
            ("D-1/T-3".to_string(), Some(Phase::Phase4Build), "build")
        );
        assert_eq!(current_subject(), "");
        assert_eq!(current_phase(), Some(Phase::Phase1Spec));
    }

    #[test]
    fn summarize_chat_rows_with_delegation() {
        let dir = temp_dir("chat-summary");
        super::append_activity_row(
            &dir,
            1000,
            &ActivityRow {
                lane: "chat",
                phase: "chat",
                subject: "bench-1",
                role: "coder",
                event: "llm_round",
                detail: "round 0, cache 50%",
                model: "test-model",
                input_tokens: 100,
                cached_tokens: 50,
                output_tokens: 20,
                total_tokens: 120,
                cost_usd: 0.01,
                ..Default::default()
            },
        )
        .unwrap();
        super::append_activity_row(
            &dir,
            1000,
            &ActivityRow {
                lane: "chat",
                phase: "chat",
                subject: "bench-1",
                role: "researcher",
                event: "delegate_start",
                tool: "delegate",
                detail: "delegation start to researcher",
                ..Default::default()
            },
        )
        .unwrap();
        super::append_activity_row(
            &dir,
            1000,
            &ActivityRow {
                lane: "chat",
                phase: "chat",
                subject: "bench-1",
                role: "researcher",
                event: "llm_round",
                detail: "round 0, cache 0%",
                model: "test-model",
                input_tokens: 40,
                output_tokens: 10,
                total_tokens: 50,
                cost_usd: 0.005,
                ..Default::default()
            },
        )
        .unwrap();
        super::append_activity_row(
            &dir,
            1000,
            &ActivityRow {
                lane: "chat",
                phase: "chat",
                subject: "bench-1",
                role: "researcher",
                event: "delegate_end",
                tool: "delegate",
                detail: "delegation end, back from researcher, in=40 cached=0 out=10",
                ..Default::default()
            },
        )
        .unwrap();
        let (path, summary) = super::write_summary(&dir)
            .unwrap()
            .expect("summary written");
        assert_eq!(path, dir.join(super::SUMMARY_FILE));
        assert!(summary.contains("Lanes: chat=4"));
        assert!(summary.contains("Phases: chat=4"));
        assert!(summary.contains("coder"));
        assert!(summary.contains("researcher"));
        assert!(summary.contains("Rounds: 2"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_exit_log_dir_requires_enabled_and_new_or_archived_log() {
        let project = temp_dir("exit-project");
        let archive = temp_dir("exit-archive");
        std::fs::write(project.join(super::ACTIVITY_FILE), "h\n").unwrap();

        // Disabled suppresses both live and archived logs even if a log file exists.
        assert_eq!(
            super::resolve_exit_log_dir(false, true, Some(project.clone()), Some(archive.clone())),
            None
        );
        assert_eq!(
            super::resolve_exit_log_dir(false, false, Some(project.clone()), None),
            None
        );
        // Enabled without any new log or archive from this run must not summarize stale logs.
        assert_eq!(
            super::resolve_exit_log_dir(true, false, Some(project.clone()), None),
            None
        );
        // Enabled with new log picks the live project dir when present, else falls back to archive.
        assert_eq!(
            super::resolve_exit_log_dir(true, true, Some(project.clone()), Some(archive.clone())),
            Some(project.clone())
        );
        // Enabled after closing a feature (archive set, no newer live row) summarizes the archive.
        assert_eq!(
            super::resolve_exit_log_dir(true, false, Some(project.clone()), Some(archive.clone())),
            Some(archive.clone())
        );

        let _ = fs::remove_dir_all(&project);
        let _ = fs::remove_dir_all(&archive);
    }

    #[tokio::test]
    async fn with_subject_overrides_only_current_task() {
        super::set_subject("D-1/T-1");
        let (speculative, shared) = tokio::join!(
            super::with_subject("D-1/T-2".to_string(), async { super::current_subject() }),
            async { super::current_subject() }
        );
        assert_eq!(speculative, "D-1/T-2");
        assert_eq!(shared, "D-1/T-1");
        assert_eq!(super::current_subject(), "D-1/T-1");
    }
}
