//! Native Rust summary for PenPen `logs.csv` (and legacy `activity.csv`) harness logs.
//!
//! Reads rotated (`*.1`) and current log files in chronological order without spawning
//! Python or any external process.

use anyhow::{Context, Result};
use indexmap::IndexMap;
use jiff::civil::DateTime;
use serde_json::Value;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use crate::harness::activity::WITHOUT_PRICE;

/// Chronological order: legacy rotated/current, then current rotated/current.
const LOG_FILE_CANDIDATES: &[&str] = &["activity.csv", "logs.csv"];

const TIMESTAMP_FMT: &str = "%Y-%m-%dT%H-%M-%S";

const EXPECTED_COLUMNS: &[&str] = &[
    "timestamp",
    "lane",
    "phase",
    "subject",
    "role",
    "event",
    "tool",
    "detail",
    "model",
    "input_tokens",
    "cached_tokens",
    "output_tokens",
    "total_tokens",
    "cost_usd",
];

/// Events worth surfacing explicitly when triaging bugs or regressions.
const ANOMALY_EVENTS: &[&str] = &[
    "llm_retry",
    "max_rounds_nudge",
    "max_rounds_reached",
    "compress",
    "interrupted",
    "acceptance_failed",
    "task_failed",
    "review_changes",
    "merge_failed",
    "outline_gap",
    "outside_outline",
    "outside_tests",
    "helper_repeated",
    "changed_since_plan",
    "review_skipped",
];

/// Hard cap per CSV field to avoid unbounded allocation on corrupted logs.
const MAX_FIELD_BYTES: usize = 16 * 1024 * 1024;

const DEFAULT_TOP: usize = 10;

/// Summarizes all log files in `dir` (legacy and current, rotated then current).
/// Returns `Ok(None)` when no log file exists in `dir`.
pub fn summarize_dir(dir: &Path) -> Result<Option<String>> {
    let files = resolve_dir_files(dir, true);
    if files.is_empty() {
        return Ok(None);
    }
    let summary = summarize_files(&files)?;
    let text = format_text(&summary, DEFAULT_TOP);
    Ok((!text.is_empty()).then_some(text))
}

fn resolve_dir_files(dir: &Path, include_rotated: bool) -> Vec<PathBuf> {
    let mut resolved = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |path: PathBuf| {
        let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if seen.insert(key) {
            resolved.push(path);
        }
    };
    for name in LOG_FILE_CANDIDATES {
        let rotated = dir.join(format!("{name}.1"));
        let current = dir.join(name);
        if include_rotated && rotated.exists() {
            push(rotated);
        }
        if current.exists() {
            push(current);
        }
    }
    resolved
}

#[derive(Debug, Default, Clone)]
struct UsageBucket {
    rounds: u64,
    input_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    total_tokens: u64,
    cost_usd: f64,
    unknown_cost_rounds: u64,
    miss_rounds: u64,
    mid_miss_rounds: u64,
    miss_tokens: u64,
    miss_cost_usd: f64,
    unknown_miss_cost_rounds: u64,
}

#[derive(Clone, Copy)]
struct UsageRecord {
    inp: u64,
    cached: u64,
    out: u64,
    total: u64,
    cost: f64,
    no_price: bool,
    round_number: Option<u64>,
}

impl UsageBucket {
    fn add(&mut self, usage: UsageRecord) {
        let UsageRecord {
            inp,
            cached,
            out,
            total,
            cost,
            no_price,
            round_number,
        } = usage;
        self.rounds += 1;
        self.input_tokens = self.input_tokens.saturating_add(inp);
        self.cached_tokens = self.cached_tokens.saturating_add(cached);
        self.output_tokens = self.output_tokens.saturating_add(out);
        self.total_tokens = self.total_tokens.saturating_add(total);
        self.cost_usd += cost;
        self.miss_tokens = self.miss_tokens.saturating_add(inp.saturating_sub(cached));
        if cached == 0 && inp > 0 {
            self.miss_rounds += 1;
            self.miss_cost_usd += cost;
            if no_price {
                self.unknown_miss_cost_rounds += 1;
            }
            if matches!(round_number, Some(n) if n > 0) {
                self.mid_miss_rounds += 1;
            }
        }
        if no_price {
            self.unknown_cost_rounds += 1;
        }
    }

    fn cache_pct(&self) -> f64 {
        round1(pct(self.cached_tokens, self.input_tokens))
    }

    fn cost_rounded(&self) -> f64 {
        round6(self.cost_usd)
    }

    fn miss_cost_rounded(&self) -> f64 {
        round6(self.miss_cost_usd)
    }
}

#[derive(Debug, Default)]
struct SubjectStats {
    usage: UsageBucket,
    tool_calls: u64,
    tool_errors: u64,
}

#[derive(Debug)]
struct AnomalyEntry {
    timestamp: String,
    subject: String,
    role: String,
    detail: String,
}

#[derive(Debug, Default)]
struct RssStats {
    samples: u64,
    min_kb: u64,
    max_kb: u64,
    last_kb: u64,
    max_event: String,
}

#[derive(Debug)]
struct ToolRow {
    tool: String,
    calls: u64,
    errors: u64,
    error_pct: f64,
}

#[derive(Debug)]
struct SubjectRow {
    subject: String,
    rounds: u64,
    cache_pct: f64,
    tool_calls: u64,
    tool_errors: u64,
    total_tokens: u64,
    cost_usd: f64,
}

#[derive(Debug)]
struct CompressDeltaStats {
    measured_count: u64,
    measured_delta: i64,
    estimated_count: u64,
    estimated_delta: i64,
}

#[derive(Debug)]
struct Summary {
    files: Vec<String>,
    total_rows: u64,
    malformed_rows: u64,
    start_ts: Option<String>,
    end_ts: Option<String>,
    duration_seconds: Option<i64>,
    lanes: Vec<(String, u64)>,
    phases: Vec<(String, u64)>,
    llm_total: UsageBucket,
    by_role: Vec<(String, UsageBucket)>,
    by_model: Vec<(String, UsageBucket)>,
    by_lane: Vec<(String, UsageBucket)>,
    total_calls: u64,
    total_results: u64,
    total_errors: u64,
    not_created_yet: u64,
    by_tool: Vec<ToolRow>,
    top_errors: Vec<(String, u64)>,
    top_not_created_yet: Vec<(String, u64)>,
    auto_total: u64,
    auto_by_mode: Vec<(String, u64)>,
    auto_by_tool: Vec<(String, u64)>,
    user_decisions: Vec<(String, u64)>,
    anomalies: BTreeMap<&'static str, Vec<AnomalyEntry>>,
    compress_deltas: CompressDeltaStats,
    subjects: Vec<SubjectRow>,
    rss: Option<RssStats>,
}

fn summarize_files(paths: &[PathBuf]) -> Result<Summary> {
    let mut total_rows = 0u64;
    let mut malformed_rows = 0u64;
    let mut first_dt: Option<DateTime> = None;
    let mut last_dt: Option<DateTime> = None;
    let mut first_ts_raw = String::new();
    let mut last_ts_raw = String::new();

    let mut lanes: IndexMap<String, u64> = IndexMap::new();
    let mut phases: IndexMap<String, u64> = IndexMap::new();

    let mut llm_total = UsageBucket::default();
    let mut by_role: HashMap<String, UsageBucket> = HashMap::new();
    let mut by_model: HashMap<String, UsageBucket> = HashMap::new();
    let mut by_lane: HashMap<String, UsageBucket> = HashMap::new();

    let mut tool_calls: HashMap<String, u64> = HashMap::new();
    let mut tool_results: HashMap<String, u64> = HashMap::new();
    let mut tool_errors: HashMap<String, u64> = HashMap::new();
    let mut error_messages: IndexMap<String, u64> = IndexMap::new();
    let mut not_created_yet: u64 = 0;
    let mut not_created_yet_messages: IndexMap<String, u64> = IndexMap::new();

    let mut last_round_input: HashMap<(String, String, String), u64> = HashMap::new();
    // `Some((entry_idx, prev_inp))` tracks a single unambiguous legacy compress waiting for the
    // next `llm_round`; `None` marks an ambiguous burst of legacy compresses for that key.
    let mut pending_compress: HashMap<(String, String, String), Option<(usize, u64)>> =
        HashMap::new();
    let mut compress_deltas = CompressDeltaStats {
        measured_count: 0,
        measured_delta: 0,
        estimated_count: 0,
        estimated_delta: 0,
    };

    let mut auto_by_tool: IndexMap<String, u64> = IndexMap::new();
    let mut auto_by_mode: IndexMap<String, u64> = IndexMap::new();
    let mut user_decisions: IndexMap<String, u64> = IndexMap::new();

    let mut anomalies: BTreeMap<&'static str, Vec<AnomalyEntry>> = BTreeMap::new();
    let mut subjects: HashMap<String, SubjectStats> = HashMap::new();
    let mut rss: Option<RssStats> = None;

    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        files.push(path.display().to_string());
        let file = File::open(path)
            .with_context(|| format!("Unable to read log file `{}`", path.display()))?;
        let mut records = CsvRecords::new(BufReader::new(file));
        let header_row = loop {
            match records
                .next_record()
                .with_context(|| format!("Unable to read log file `{}`", path.display()))?
            {
                None => break None,
                Some(Ok(row)) if row.is_empty() => continue,
                Some(Ok(row)) => break Some(Ok(row)),
                Some(Err(())) => break Some(Err(())),
            }
        };
        let Some(header_res) = header_row else {
            continue;
        };
        let header_opt = match header_res {
            Ok(header) => Some(header),
            Err(()) => {
                malformed_rows += 1;
                None
            }
        };
        let (header_len, indices) = match header_opt.as_ref() {
            None => (0, None),
            Some(header) => {
                let col_map: HashMap<&str, usize> = header
                    .iter()
                    .enumerate()
                    .map(|(i, name)| (name.as_str(), i))
                    .collect();
                (header.len(), ColumnIndices::from_map(&col_map))
            }
        };

        while let Some(row_result) = records
            .next_record()
            .with_context(|| format!("Unable to read log file `{}`", path.display()))?
        {
            let Ok(row) = row_result else {
                malformed_rows += 1;
                continue;
            };
            // Skip completely blank lines just like Python's csv.DictReader.
            if row.is_empty() {
                continue;
            }
            let Some(idx) = &indices else {
                malformed_rows += 1;
                continue;
            };
            if row.len() > header_len || row.len() <= idx.max_index {
                malformed_rows += 1;
                continue;
            }
            total_rows += 1;

            let get = |i: usize| row[i].as_str();
            let ts_raw = get(idx.timestamp).trim();
            if !ts_raw.is_empty() {
                if let Some(dt) = parse_timestamp(ts_raw) {
                    if first_dt.is_none_or(|cur| dt < cur) {
                        first_dt = Some(dt);
                        first_ts_raw = ts_raw.to_string();
                    }
                    if last_dt.is_none_or(|cur| dt > cur) {
                        last_dt = Some(dt);
                        last_ts_raw = ts_raw.to_string();
                    }
                } else {
                    if first_ts_raw.is_empty() {
                        first_ts_raw = ts_raw.to_string();
                    }
                    last_ts_raw = ts_raw.to_string();
                }
            }

            let lane = non_empty_or(get(idx.lane), "(none)");
            let phase = non_empty_or(get(idx.phase), "(none)");
            let subject = non_empty_or(get(idx.subject), "(none)");
            let role = non_empty_or(get(idx.role), "(none)");
            let event = non_empty_or(get(idx.event), "(none)");
            let tool = get(idx.tool);
            let detail = get(idx.detail);
            let model = non_empty_or(get(idx.model), "(none)");

            *lanes.entry(lane.to_string()).or_insert(0) += 1;
            *phases.entry(phase.to_string()).or_insert(0) += 1;

            match event {
                "llm_round" => {
                    let inp = safe_int(get(idx.input_tokens));
                    let cached = safe_int(get(idx.cached_tokens));
                    let out = safe_int(get(idx.output_tokens));
                    let parsed_total = safe_int(get(idx.total_tokens));
                    let total = if parsed_total != 0 {
                        parsed_total
                    } else {
                        inp.saturating_add(out)
                    };
                    let cost = safe_float(get(idx.cost_usd));
                    let no_price = detail.contains(WITHOUT_PRICE);
                    let round_number = parse_round_number(detail);

                    let usage = UsageRecord {
                        inp,
                        cached,
                        out,
                        total,
                        cost,
                        no_price,
                        round_number,
                    };
                    llm_total.add(usage);
                    by_role.entry(role.to_string()).or_default().add(usage);
                    by_model.entry(model.to_string()).or_default().add(usage);
                    by_lane.entry(lane.to_string()).or_default().add(usage);
                    subjects
                        .entry(subject.to_string())
                        .or_default()
                        .usage
                        .add(usage);

                    let key = (lane.to_string(), subject.to_string(), role.to_string());
                    if let Some(Some((entry_idx, prev_inp))) = pending_compress.remove(&key) {
                        let delta = inp as i128 - prev_inp as i128;
                        let delta_i64 = delta.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
                        compress_deltas.estimated_count += 1;
                        compress_deltas.estimated_delta =
                            compress_deltas.estimated_delta.saturating_add(delta_i64);
                        if let Some(entries) = anomalies.get_mut("compress")
                            && let Some(entry) = entries.get_mut(entry_idx)
                        {
                            entry.detail = format!(
                                "{} [est. input {} -> {} ({})]",
                                entry.detail,
                                fmt_int(prev_inp),
                                fmt_int(inp),
                                fmt_signed_int(delta_i64),
                            );
                        }
                    }
                    last_round_input.insert(key, inp);
                }
                "pilot_start" | "pilot_end" | "delegate_start" | "delegate_end" => {
                    let key = (lane.to_string(), subject.to_string(), role.to_string());
                    pending_compress.remove(&key);
                    last_round_input.remove(&key);
                }
                "tool_call" => {
                    let name = non_empty_or(tool, "(unknown)");
                    *tool_calls.entry(name.to_string()).or_insert(0) += 1;
                    subjects.entry(subject.to_string()).or_default().tool_calls += 1;
                }
                "tool_result" => {
                    let name = non_empty_or(tool, "(unknown)");
                    *tool_results.entry(name.to_string()).or_insert(0) += 1;
                    if let Some(err) = extract_tool_error(detail) {
                        if is_not_created_yet(&err) {
                            not_created_yet += 1;
                            *not_created_yet_messages
                                .entry(flatten(&err, 110))
                                .or_insert(0) += 1;
                        } else {
                            *tool_errors.entry(name.to_string()).or_insert(0) += 1;
                            subjects.entry(subject.to_string()).or_default().tool_errors += 1;
                            *error_messages.entry(flatten(&err, 110)).or_insert(0) += 1;
                        }
                    }
                }
                "auto_approved" => {
                    let name = non_empty_or(tool, "(harness)");
                    *auto_by_tool.entry(name.to_string()).or_insert(0) += 1;
                    let mode = detail
                        .split_once(':')
                        .map(|(prefix, _)| prefix.trim())
                        .unwrap_or("(unknown)");
                    *auto_by_mode.entry(mode.to_string()).or_insert(0) += 1;
                }
                "user_decision" => {
                    let key = flatten(detail, 80);
                    let label = if key.is_empty() {
                        "(empty)".to_string()
                    } else {
                        key
                    };
                    *user_decisions.entry(label).or_insert(0) += 1;
                }
                "rss_kb" => {
                    if let Some((label, kb)) = parse_rss(detail) {
                        match &mut rss {
                            None => {
                                rss = Some(RssStats {
                                    samples: 1,
                                    min_kb: kb,
                                    max_kb: kb,
                                    last_kb: kb,
                                    max_event: label,
                                });
                            }
                            Some(stats) => {
                                stats.samples += 1;
                                stats.last_kb = kb;
                                if kb < stats.min_kb {
                                    stats.min_kb = kb;
                                }
                                if kb > stats.max_kb {
                                    stats.max_kb = kb;
                                    stats.max_event = label;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }

            if let Some(&anomaly_key) = ANOMALY_EVENTS.iter().find(|&&k| k == event) {
                let entries = anomalies.entry(anomaly_key).or_default();
                let entry_idx = entries.len();
                entries.push(AnomalyEntry {
                    timestamp: ts_raw.to_string(),
                    subject: subject.to_string(),
                    role: role.to_string(),
                    detail: flatten(detail, 120),
                });
                if anomaly_key == "compress" {
                    let key = (lane.to_string(), subject.to_string(), role.to_string());
                    match parse_compress_detail(detail) {
                        CompressDetail::Measured(before, after) => {
                            pending_compress.remove(&key);
                            let delta = after as i128 - before as i128;
                            let delta_i64 = delta.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
                            compress_deltas.measured_count += 1;
                            compress_deltas.measured_delta =
                                compress_deltas.measured_delta.saturating_add(delta_i64);
                        }
                        CompressDetail::MalformedMeasured => {
                            pending_compress.remove(&key);
                        }
                        CompressDetail::Legacy => match pending_compress.entry(key) {
                            Entry::Occupied(mut entry) => {
                                // Two legacy compresses with no llm_round in between: ambiguous.
                                entry.insert(None);
                            }
                            Entry::Vacant(entry) => {
                                if let Some(&prev_inp) = last_round_input.get(entry.key()) {
                                    entry.insert(Some((entry_idx, prev_inp)));
                                }
                            }
                        },
                    }
                }
            }
        }
    }

    let duration_seconds = match (first_dt, last_dt) {
        (Some(start), Some(end)) => Some(start.duration_until(end).as_secs()),
        _ => None,
    };

    let all_tool_names: BTreeSet<String> = tool_calls
        .keys()
        .chain(tool_results.keys())
        .chain(tool_errors.keys())
        .cloned()
        .collect();
    let mut by_tool: Vec<ToolRow> = all_tool_names
        .into_iter()
        .map(|name| {
            let calls = *tool_calls.get(&name).unwrap_or(&0);
            let results = *tool_results.get(&name).unwrap_or(&0);
            let errs = *tool_errors.get(&name).unwrap_or(&0);
            let denom = if results > 0 { results } else { calls };
            ToolRow {
                tool: name,
                calls,
                errors: errs,
                error_pct: round1(pct(errs, denom)),
            }
        })
        .collect();
    by_tool.sort_by(|a, b| {
        b.calls
            .cmp(&a.calls)
            .then_with(|| b.errors.cmp(&a.errors))
            .then_with(|| a.tool.cmp(&b.tool))
    });

    let mut subject_rows: Vec<SubjectRow> = subjects
        .into_iter()
        .filter(|(_, s)| s.usage.rounds > 0 || s.tool_calls > 0 || s.tool_errors > 0)
        .map(|(subject, s)| SubjectRow {
            subject,
            rounds: s.usage.rounds,
            cache_pct: s.usage.cache_pct(),
            tool_calls: s.tool_calls,
            tool_errors: s.tool_errors,
            total_tokens: s.usage.total_tokens,
            cost_usd: s.usage.cost_rounded(),
        })
        .collect();
    subject_rows.sort_by(|a, b| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            .then_with(|| b.tool_calls.cmp(&a.tool_calls))
            .then_with(|| a.subject.cmp(&b.subject))
    });

    Ok(Summary {
        files,
        total_rows,
        malformed_rows,
        start_ts: (!first_ts_raw.is_empty()).then_some(first_ts_raw),
        end_ts: (!last_ts_raw.is_empty()).then_some(last_ts_raw),
        duration_seconds,
        lanes: sort_counts(lanes),
        phases: sort_counts(phases),
        llm_total,
        by_role: sort_buckets(by_role),
        by_model: sort_buckets(by_model),
        by_lane: sort_buckets(by_lane),
        total_calls: tool_calls.values().sum(),
        total_results: tool_results.values().sum(),
        total_errors: tool_errors.values().sum(),
        not_created_yet,
        by_tool,
        top_errors: sort_counts(error_messages),
        top_not_created_yet: sort_counts(not_created_yet_messages),
        auto_total: auto_by_tool.values().sum(),
        auto_by_mode: sort_counts(auto_by_mode),
        auto_by_tool: sort_counts(auto_by_tool),
        user_decisions: sort_counts(user_decisions),
        anomalies,
        compress_deltas,
        subjects: subject_rows,
        rss,
    })
}

struct ColumnIndices {
    timestamp: usize,
    lane: usize,
    phase: usize,
    subject: usize,
    role: usize,
    event: usize,
    tool: usize,
    detail: usize,
    model: usize,
    input_tokens: usize,
    cached_tokens: usize,
    output_tokens: usize,
    total_tokens: usize,
    cost_usd: usize,
    max_index: usize,
}

impl ColumnIndices {
    fn from_map(map: &HashMap<&str, usize>) -> Option<Self> {
        let mut max_index = 0;
        let mut col = |name: &str| -> Option<usize> {
            let idx = *map.get(name)?;
            if idx > max_index {
                max_index = idx;
            }
            Some(idx)
        };
        let timestamp = col("timestamp")?;
        let lane = col("lane")?;
        let phase = col("phase")?;
        let subject = col("subject")?;
        let role = col("role")?;
        let event = col("event")?;
        let tool = col("tool")?;
        let detail = col("detail")?;
        let model = col("model")?;
        let input_tokens = col("input_tokens")?;
        let cached_tokens = col("cached_tokens")?;
        let output_tokens = col("output_tokens")?;
        let total_tokens = col("total_tokens")?;
        let cost_usd = col("cost_usd")?;
        debug_assert_eq!(EXPECTED_COLUMNS.len(), 14);
        Some(Self {
            timestamp,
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
            max_index,
        })
    }
}

/// Streaming RFC 4180 CSV parser supporting quoted multiline fields, `""` escapes,
/// and `\r\n`, `\n`, or `\r` line endings without buffering the entire file in memory.
struct CsvRecords<R: BufRead> {
    reader: R,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl<R: BufRead> CsvRecords<R> {
    fn new(reader: R) -> Self {
        Self {
            reader,
            buf: Vec::new(),
            pos: 0,
            eof: false,
        }
    }

    fn fill(&mut self) -> std::io::Result<bool> {
        if self.pos < self.buf.len() {
            return Ok(true);
        }
        if self.eof {
            return Ok(false);
        }
        self.buf.clear();
        self.pos = 0;
        let chunk = self.reader.fill_buf()?;
        if chunk.is_empty() {
            self.eof = true;
            return Ok(false);
        }
        self.buf.extend_from_slice(chunk);
        let len = chunk.len();
        self.reader.consume(len);
        Ok(true)
    }

    fn peek_byte(&mut self) -> std::io::Result<Option<u8>> {
        if self.fill()? {
            Ok(Some(self.buf[self.pos]))
        } else {
            Ok(None)
        }
    }

    fn next_byte(&mut self) -> std::io::Result<Option<u8>> {
        if self.fill()? {
            let b = self.buf[self.pos];
            self.pos += 1;
            Ok(Some(b))
        } else {
            Ok(None)
        }
    }

    fn next_record(&mut self) -> std::io::Result<Option<std::result::Result<Vec<String>, ()>>> {
        if self.peek_byte()?.is_none() {
            return Ok(None);
        }
        let mut fields = Vec::new();
        let mut malformed = false;
        let mut first_field = true;
        let mut any_quoted = false;

        loop {
            if !first_field && self.peek_byte()?.is_none() {
                fields.push(String::new());
                break;
            }
            first_field = false;

            if self.peek_byte()? == Some(b'"') {
                any_quoted = true;
                self.next_byte()?;
                let mut field = Vec::new();
                let mut closed = false;
                while let Some(b) = self.next_byte()? {
                    if b == b'"' {
                        if self.peek_byte()? == Some(b'"') {
                            self.next_byte()?;
                            if field.len() < MAX_FIELD_BYTES {
                                field.push(b'"');
                            } else {
                                malformed = true;
                            }
                        } else {
                            closed = true;
                            break;
                        }
                    } else if field.len() < MAX_FIELD_BYTES {
                        field.push(b);
                    } else {
                        malformed = true;
                    }
                }
                if !closed {
                    malformed = true;
                }
                fields.push(String::from_utf8_lossy(&field).into_owned());

                match self.peek_byte()? {
                    None => break,
                    Some(b',') => {
                        self.next_byte()?;
                    }
                    Some(b'\r') => {
                        self.next_byte()?;
                        if self.peek_byte()? == Some(b'\n') {
                            self.next_byte()?;
                        }
                        break;
                    }
                    Some(b'\n') => {
                        self.next_byte()?;
                        break;
                    }
                    Some(_) => {
                        malformed = true;
                        while let Some(b) = self.next_byte()? {
                            match b {
                                b',' => break,
                                b'\r' => {
                                    if self.peek_byte()? == Some(b'\n') {
                                        self.next_byte()?;
                                    }
                                    return Ok(Some(Err(())));
                                }
                                b'\n' => return Ok(Some(Err(()))),
                                _ => {}
                            }
                        }
                    }
                }
            } else {
                let mut field = Vec::new();
                let mut ended_row = false;
                while let Some(b) = self.peek_byte()? {
                    match b {
                        b',' => {
                            self.next_byte()?;
                            break;
                        }
                        b'\r' => {
                            self.next_byte()?;
                            if self.peek_byte()? == Some(b'\n') {
                                self.next_byte()?;
                            }
                            ended_row = true;
                            break;
                        }
                        b'\n' => {
                            self.next_byte()?;
                            ended_row = true;
                            break;
                        }
                        _ => {
                            self.next_byte()?;
                            if field.len() < MAX_FIELD_BYTES {
                                field.push(b);
                            } else {
                                malformed = true;
                            }
                        }
                    }
                }
                fields.push(String::from_utf8_lossy(&field).into_owned());
                if ended_row || self.peek_byte()?.is_none() {
                    break;
                }
            }
        }

        if malformed {
            return Ok(Some(Err(())));
        }
        // Only treat physically blank lines (unquoted single empty field) as empty.
        if !any_quoted && fields.len() == 1 && fields[0].is_empty() {
            return Ok(Some(Ok(Vec::new())));
        }
        Ok(Some(Ok(fields)))
    }
}

fn non_empty_or<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() { fallback } else { value }
}

fn safe_int(value: &str) -> u64 {
    value.trim().parse::<u64>().unwrap_or(0)
}

fn safe_float(value: &str) -> f64 {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
}

fn parse_timestamp(value: &str) -> Option<DateTime> {
    DateTime::strptime(TIMESTAMP_FMT, value).ok()
}

fn pct(part: u64, whole: u64) -> f64 {
    if whole > 0 {
        part as f64 / whole as f64 * 100.0
    } else {
        0.0
    }
}

fn round1(value: f64) -> f64 {
    let scaled = value * 10.0;
    if !scaled.is_finite() {
        return value;
    }
    scaled.round_ties_even() / 10.0
}

fn round6(value: f64) -> f64 {
    let scaled = value * 1_000_000.0;
    if !scaled.is_finite() {
        return value;
    }
    scaled.round_ties_even() / 1_000_000.0
}

/// Preserves first-seen order on equal counts, matching Python's `Counter.most_common()`.
fn sort_counts(map: IndexMap<String, u64>) -> Vec<(String, u64)> {
    let mut items: Vec<(String, u64)> = map.into_iter().collect();
    items.sort_by_key(|a| std::cmp::Reverse(a.1));
    items
}

fn sort_buckets(map: HashMap<String, UsageBucket>) -> Vec<(String, UsageBucket)> {
    let mut items: Vec<(String, UsageBucket)> = map.into_iter().collect();
    items.sort_by(|a, b| {
        b.1.cost_usd
            .total_cmp(&a.1.cost_usd)
            .then_with(|| b.1.total_tokens.cmp(&a.1.total_tokens))
            .then_with(|| a.0.cmp(&b.0))
    });
    items
}

/// Replaces C0/C1 control characters (including ESC/OSC) so terminal output stays safe.
fn sanitize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\n' | '\r' | '\t') {
            out.push(' ');
        } else if matches!(ch, '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}') {
            out.push('\u{fffd}');
        } else {
            out.push(ch);
        }
    }
    out
}

fn flatten(text: &str, limit: usize) -> String {
    let clean = sanitize_text(text);
    let flat = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let mut out: String = flat.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Returns the error message from a `tool_result` preview, or `None` if ok.
///
/// `tool_result` rows store `preview(&result.output, 200)` which may truncate
/// a JSON object mid-string, so both complete JSON and truncated forms are handled.
pub fn extract_tool_error(detail: &str) -> Option<String> {
    let stripped = detail.trim_start();
    if !stripped.starts_with('{') {
        return None;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(stripped) {
        return match parsed {
            Value::Object(map) => map.get("error").map(|err| match err {
                Value::String(s) => s.clone(),
                other => format_json_spaced(other),
            }),
            _ => None,
        };
    }
    extract_truncated_json_error(stripped)
}

/// Formats JSON with `", "` and `": "` separators to match Python's `json.dumps`.
fn format_json_spaced(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(format_json_spaced).collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| {
                    let key = serde_json::to_string(k).unwrap_or_default();
                    format!("{key}: {}", format_json_spaced(v))
                })
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// Matches `^\s*\{\s*"error"\s*:\s*"((?:[^"\\]|\\.)*)` without a regex dependency.
fn extract_truncated_json_error(stripped: &str) -> Option<String> {
    let rest = stripped.strip_prefix('{')?.trim_start();
    let rest = rest.strip_prefix("\"error\"")?.trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;

    let mut raw = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => break,
            '\\' => {
                // Match `\\.` — stop before a dangling backslash at the truncation boundary.
                let Some(escaped) = chars.next() else {
                    break;
                };
                raw.push('\\');
                raw.push(escaped);
            }
            other => raw.push(other),
        }
    }
    let quoted = format!("\"{raw}\"");
    serde_json::from_str::<String>(&quoted)
        .ok()
        .or_else(|| Some(raw.replace("\\\"", "\"").replace("\\n", " ")))
}

fn parse_rss(detail: &str) -> Option<(String, u64)> {
    let trimmed = detail.trim();
    let (label, rest) = trimmed.rsplit_once(':')?;
    let kb_str = rest.trim();
    if kb_str.is_empty() || !kb_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let kb = kb_str.parse::<u64>().ok()?;
    Some((label.trim().to_string(), kb))
}

fn fmt_duration(seconds: Option<i64>) -> String {
    let Some(secs_total) = seconds else {
        return "n/a".to_string();
    };
    if secs_total < 0 {
        return format!("{secs_total}s");
    }
    let hours = secs_total / 3600;
    let rem = secs_total % 3600;
    let minutes = rem / 60;
    let secs = rem % 60;
    if hours > 0 {
        format!("{hours}h{minutes:02}m{secs:02}s")
    } else if minutes > 0 {
        format!("{minutes}m{secs:02}s")
    } else {
        format!("{secs}s")
    }
}

fn fmt_int(value: u64) -> String {
    let s = value.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// Matches only the exact informational notice emitted by `blackboard.rs` when a
/// phase document does not exist yet (not arbitrary tool errors containing the phrase).
fn is_not_created_yet(err: &str) -> bool {
    let trimmed = err.trim();
    trimmed.starts_with('`')
        && (trimmed
            .contains("` has not been created yet — it will be created automatically on entering ")
            || trimmed.contains(
                "` has not been created yet — it is initialized automatically on entering ",
            ))
}

fn parse_round_number(detail: &str) -> Option<u64> {
    let rest = detail.trim_start().strip_prefix("round ")?;
    let digits = rest.split([',', ' ']).next()?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok()
}

enum CompressDetail {
    Measured(u64, u64),
    MalformedMeasured,
    Legacy,
}

/// Parses `from <before> to <after> tokens` from a `compress` event detail string.
/// Distinguishes an absent `to` clause (legacy format) from a malformed measured row.
fn parse_compress_detail(detail: &str) -> CompressDetail {
    let Some((_, rest)) = detail.split_once("from ") else {
        return CompressDetail::MalformedMeasured;
    };
    let Some((before_str, after_part)) = rest.split_once(" to ") else {
        return if rest
            .split_whitespace()
            .next()
            .is_some_and(|tok| !tok.is_empty() && tok.bytes().all(|b| b.is_ascii_digit()))
        {
            CompressDetail::Legacy
        } else {
            CompressDetail::MalformedMeasured
        };
    };
    let after_str = after_part.split_whitespace().next().unwrap_or("");
    match (
        before_str.trim().parse::<u64>(),
        after_str.trim().parse::<u64>(),
    ) {
        (Ok(before), Ok(after)) => CompressDetail::Measured(before, after),
        _ => CompressDetail::MalformedMeasured,
    }
}

fn fmt_signed_int(value: i64) -> String {
    if value > 0 {
        format!("+{}", fmt_int(value as u64))
    } else if value < 0 {
        format!("-{}", fmt_int(value.unsigned_abs()))
    } else {
        "0".to_string()
    }
}

fn format_cache_miss_table(rows: &[(String, UsageBucket)], limit: usize) -> Vec<String> {
    let mut miss_rows: Vec<&(String, UsageBucket)> = rows
        .iter()
        .filter(|(_, b)| b.miss_tokens > 0 || b.miss_rounds > 0)
        .collect();
    if miss_rows.is_empty() {
        return Vec::new();
    }
    miss_rows.sort_by(|a, b| {
        b.1.miss_cost_usd
            .total_cmp(&a.1.miss_cost_usd)
            .then_with(|| b.1.miss_tokens.cmp(&a.1.miss_tokens))
            .then_with(|| a.0.cmp(&b.0))
    });
    let total_miss_rows = miss_rows.len();
    let mut any_unknown_miss_cost = false;
    let mut lines = vec!["  Cache misses by role:".to_string()];
    lines.push(format!(
        "    {:<16} {:>11} {:>5} {:>6} {:>10} {:>9} {:>7}",
        "Role", "MissTok", "0%R", "Mid0%", "0%Cost $", "Total $", "Share%"
    ));
    for (name, b) in miss_rows.into_iter().take(limit) {
        let unknown_miss = b.unknown_miss_cost_rounds > 0;
        let unknown_total = b.unknown_cost_rounds > 0;
        any_unknown_miss_cost |= unknown_miss;
        let miss_flag = if unknown_miss { "*" } else { "" };
        let total_flag = if unknown_total { "*" } else { "" };
        let share_str = if unknown_miss && b.cost_usd == 0.0 {
            "n/a".to_string()
        } else if unknown_miss || unknown_total {
            let share = if b.cost_usd > 0.0 {
                round1((b.miss_cost_usd / b.cost_usd) * 100.0)
            } else {
                0.0
            };
            format!("{share:.1}%*")
        } else {
            let share = if b.cost_usd > 0.0 {
                round1((b.miss_cost_usd / b.cost_usd) * 100.0)
            } else {
                0.0
            };
            format!("{share:.1}%")
        };
        lines.push(format!(
            "    {:<16} {:>11} {:>5} {:>6} {:>9.4}{miss_flag} {:>8.4}{total_flag} {:>7}",
            flatten(name, 16),
            fmt_int(b.miss_tokens),
            b.miss_rounds,
            b.mid_miss_rounds,
            b.miss_cost_rounded(),
            b.cost_rounded(),
            share_str,
        ));
    }
    if total_miss_rows > limit {
        lines.push(format!("    … ({} more)", total_miss_rows - limit));
    }
    if any_unknown_miss_cost {
        lines.push("    * includes 0%-cache round(s) without price".to_string());
    }
    lines
}

fn format_usage_table(title: &str, rows: &[(String, UsageBucket)], limit: usize) -> Vec<String> {
    if rows.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![title.to_string()];
    lines.push(format!(
        "  {:<24} {:>6} {:>11} {:>11} {:>7} {:>9} {:>10}",
        "Name", "Rounds", "Input", "Cached", "Cache%", "Output", "Cost $"
    ));
    for (name, b) in rows.iter().take(limit) {
        let flag = if b.unknown_cost_rounds > 0 { "*" } else { "" };
        lines.push(format!(
            "  {:<24} {:>6} {:>11} {:>11} {:>6.1}% {:>9} {:>9.4}{flag}",
            truncate_chars(name, 24),
            b.rounds,
            fmt_int(b.input_tokens),
            fmt_int(b.cached_tokens),
            b.cache_pct(),
            fmt_int(b.output_tokens),
            b.cost_rounded(),
        ));
    }
    if rows.len() > limit {
        lines.push(format!("  … ({} more)", rows.len() - limit));
    }
    lines
}

fn format_text(summary: &Summary, top: usize) -> String {
    let top = top.max(1);
    let mut lines = Vec::new();
    lines.push("PenPen Activity Summary".to_string());
    lines.push("=======================".to_string());
    lines.push(format!("Files: {}", summary.files.join(", ")));

    let mut rows_line = format!("Rows: {}", fmt_int(summary.total_rows));
    if summary.malformed_rows > 0 {
        rows_line.push_str(&format!(" (malformed skipped: {})", summary.malformed_rows));
    }
    lines.push(rows_line);

    if summary.start_ts.is_some() || summary.end_ts.is_some() {
        let start = summary.start_ts.as_deref().unwrap_or("?");
        let end = summary.end_ts.as_deref().unwrap_or("?");
        lines.push(format!(
            "Window: {start} -> {end} ({})",
            fmt_duration(summary.duration_seconds)
        ));
    }

    if !summary.lanes.is_empty() {
        let lanes_str = summary
            .lanes
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Lanes: {lanes_str}"));
    }

    if !summary.phases.is_empty() {
        let phases_str = summary
            .phases
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Phases: {phases_str}"));
    }

    lines.push(String::new());
    lines.push("LLM Usage".to_string());
    lines.push("---------".to_string());
    let tot = &summary.llm_total;
    if tot.rounds == 0 {
        lines.push("  No llm_round rows.".to_string());
    } else {
        let cost_note = if tot.unknown_cost_rounds > 0 {
            format!(" ({} round(s) without price)", tot.unknown_cost_rounds)
        } else {
            String::new()
        };
        lines.push(format!(
            "  Rounds: {} | Input: {} | Cached: {} ({:.1}%) | Output: {} | Cost: ${:.4}{cost_note}",
            fmt_int(tot.rounds),
            fmt_int(tot.input_tokens),
            fmt_int(tot.cached_tokens),
            tot.cache_pct(),
            fmt_int(tot.output_tokens),
            tot.cost_rounded(),
        ));
        lines.extend(format_usage_table("  By role:", &summary.by_role, top));
        lines.extend(format_usage_table("  By model:", &summary.by_model, top));
        if summary.by_lane.len() > 1 {
            lines.extend(format_usage_table("  By lane:", &summary.by_lane, top));
        }
    }

    lines.push(String::new());
    lines.push("Tools".to_string());
    lines.push("-----".to_string());
    let denom = if summary.total_results > 0 {
        summary.total_results
    } else {
        summary.total_calls
    };
    let not_created_note = if summary.not_created_yet > 0 {
        format!(" | Not created yet: {}", fmt_int(summary.not_created_yet))
    } else {
        String::new()
    };
    lines.push(format!(
        "  Calls: {} | Results: {} | Errors: {} ({:.1}%){not_created_note}",
        fmt_int(summary.total_calls),
        fmt_int(summary.total_results),
        fmt_int(summary.total_errors),
        pct(summary.total_errors, denom),
    ));
    if !summary.by_tool.is_empty() {
        lines.push(format!(
            "  {:<26} {:>6} {:>7} {:>7}",
            "Tool", "Calls", "Errors", "Err%"
        ));
        for item in summary.by_tool.iter().take(top) {
            lines.push(format!(
                "  {:<26} {:>6} {:>7} {:>6.1}%",
                truncate_chars(&item.tool, 26),
                item.calls,
                item.errors,
                item.error_pct,
            ));
        }
        if summary.by_tool.len() > top {
            lines.push(format!("  … ({} more)", summary.by_tool.len() - top));
        }
    }
    if !summary.top_errors.is_empty() {
        lines.push("  Top errors:".to_string());
        for (msg, count) in summary.top_errors.iter().take(top) {
            lines.push(format!("    {count:>4}x  {msg}"));
        }
    }
    if !summary.top_not_created_yet.is_empty() {
        lines.push("  Not created yet (not counted as errors):".to_string());
        for (msg, count) in summary.top_not_created_yet.iter().take(top) {
            lines.push(format!("    {count:>4}x  {msg}"));
        }
    }
    lines.extend(format_cache_miss_table(&summary.by_role, top));

    if !summary.subjects.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "Top Subjects (by cost/tokens, top {})",
            top.min(summary.subjects.len())
        ));
        lines.push("-------------------------------------".to_string());
        lines.push(format!(
            "  {:<18} {:>6} {:>7} {:>6} {:>5} {:>11} {:>9}",
            "Subject", "Rounds", "Cache%", "Calls", "Errs", "TotalTok", "Cost $"
        ));
        for item in summary.subjects.iter().take(top) {
            lines.push(format!(
                "  {:<18} {:>6} {:>6.1}% {:>6} {:>5} {:>11} {:>9.4}",
                truncate_chars(&item.subject, 18),
                item.rounds,
                item.cache_pct,
                item.tool_calls,
                item.tool_errors,
                fmt_int(item.total_tokens),
                item.cost_usd,
            ));
        }
    }

    if !summary.anomalies.is_empty() {
        lines.push(String::new());
        lines.push("Anomalies & Signals".to_string());
        lines.push("-------------------".to_string());
        let sample_limit = top.min(3);
        for event in ANOMALY_EVENTS {
            let Some(entries) = summary.anomalies.get(event) else {
                continue;
            };
            if *event == "compress" {
                let mut delta_parts = Vec::new();
                if summary.compress_deltas.measured_count > 0 {
                    delta_parts.push(format!(
                        "delta {} tokens across {}",
                        fmt_signed_int(summary.compress_deltas.measured_delta),
                        summary.compress_deltas.measured_count,
                    ));
                }
                if summary.compress_deltas.estimated_count > 0 {
                    delta_parts.push(format!(
                        "est. input delta {} tokens across {}",
                        fmt_signed_int(summary.compress_deltas.estimated_delta),
                        summary.compress_deltas.estimated_count,
                    ));
                }
                let suffix = if delta_parts.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", delta_parts.join("; "))
                };
                lines.push(format!("  {event}: {}{suffix}", entries.len()));
            } else {
                lines.push(format!("  {event}: {}", entries.len()));
            }
            for sample in entries.iter().take(sample_limit) {
                let extra = if sample.detail.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", sample.detail)
                };
                lines.push(format!(
                    "    - [{}] {} ({}){extra}",
                    sample.timestamp, sample.subject, sample.role
                ));
            }
            if entries.len() > sample_limit {
                lines.push(format!("    … ({} more)", entries.len() - sample_limit));
            }
        }
    }

    if summary.auto_total > 0 {
        lines.push(String::new());
        let modes = summary
            .auto_by_mode
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let tools_str = summary
            .auto_by_tool
            .iter()
            .take(top)
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!(
            "Auto-approved: {} (modes: {modes}; tools: {tools_str})",
            summary.auto_total
        ));
    }

    if !summary.user_decisions.is_empty() {
        let dec_str = summary
            .user_decisions
            .iter()
            .take(top)
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("User decisions: {dec_str}"));
    }

    if let Some(rss) = &summary.rss {
        lines.push(format!(
            "Memory (RSS): min {:.1} MiB, max {:.1} MiB (at {}), last {:.1} MiB ({} samples)",
            rss.min_kb as f64 / 1024.0,
            rss.max_kb as f64 / 1024.0,
            if rss.max_event.is_empty() {
                "?"
            } else {
                &rss.max_event
            },
            rss.last_kb as f64 / 1024.0,
            rss.samples,
        ));
    }

    lines
        .into_iter()
        .map(|line| sanitize_text(&line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::{
        extract_tool_error, fmt_duration, fmt_int, format_text, resolve_dir_files, summarize_files,
    };
    use crate::harness::activity::{ACTIVITY_HEADER, activity_row};
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-activity-summary-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_rows(path: &std::path::Path, rows: &[String]) {
        let mut content = format!("{ACTIVITY_HEADER}\n");
        for row in rows {
            content.push_str(row);
            content.push('\n');
        }
        fs::write(path, content).unwrap();
    }

    #[test]
    fn extract_tool_error_handles_complete_and_truncated_json() {
        assert_eq!(extract_tool_error(r#"{"ok": true}"#), None);
        assert_eq!(extract_tool_error("plain text"), None);
        assert_eq!(
            extract_tool_error(r#"{"error":"Command not run: `sed` is not allowed here."}"#),
            Some("Command not run: `sed` is not allowed here.".to_string())
        );
        let truncated =
            r#"{"error":"Command not run: the command is 703 characters, over the limit of 500. "#;
        assert_eq!(
            extract_tool_error(truncated),
            Some(
                "Command not run: the command is 703 characters, over the limit of 500. "
                    .to_string()
            )
        );
        assert_eq!(
            extract_tool_error(r#"{"error":{"code":1,"msg":"boom"}}"#),
            Some(r#"{"code": 1, "msg": "boom"}"#.to_string())
        );
        // Dangling backslash at truncation boundary stops before the unmatched `\`.
        assert_eq!(
            extract_tool_error(r#"{"error":"bad\nline\"quote\"#),
            Some("bad\nline\"quote".to_string())
        );
        assert_eq!(
            extract_tool_error(r#"{"error":"abc\"#),
            Some("abc".to_string())
        );
    }

    #[test]
    fn summarize_rotated_and_current_with_multiline_rows() {
        let dir = temp_dir("multiline");
        let rotated = dir.join("logs.csv.1");
        let current = dir.join("logs.csv");

        write_rows(
            &rotated,
            &[
                activity_row(
                    "2026-12-19T10-00-00",
                    "design",
                    "Phase 1 (Spec)",
                    "I-1",
                    "harness",
                    "rss_kb",
                    "",
                    "session_start: 102400",
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-00-10",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-1",
                    "dev",
                    "llm_round",
                    "",
                    "round 1, cache 50%",
                    "mistral:large",
                    1000,
                    500,
                    200,
                    1200,
                    0.12,
                ),
                activity_row(
                    "2026-12-19T10-00-20",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-1",
                    "dev",
                    "tool_call",
                    "run_read",
                    r#"{"command":"rg foo src"}"#,
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-00-21",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-1",
                    "dev",
                    "tool_result",
                    "run_read",
                    r#"{"error":"Command not run: `sed` is not allowed here."}"#,
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
            ],
        );

        write_rows(
            &current,
            &[
                activity_row(
                    "2026-12-19T10-02-00",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-2",
                    "dev",
                    "llm_round",
                    "",
                    "round 2, cache 0%, no price",
                    "local:model",
                    500,
                    0,
                    100,
                    600,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-02-05",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-2",
                    "dev",
                    "auto_approved",
                    "run_oracle",
                    "full: cargo test\n--nocapture, please",
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-02-10",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-2",
                    "dev",
                    "tool_call",
                    "run_read",
                    r#"{"command":"cat a.rs"}"#,
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-02-11",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-2",
                    "dev",
                    "tool_result",
                    "run_read",
                    r#"{"error":"Command not run: truncated message here"#,
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-02-15",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-2",
                    "dev",
                    "tool_call",
                    "edit_file",
                    r#"{"path":"src/lib.rs"}"#,
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-02-16",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-2",
                    "dev",
                    "tool_result",
                    "edit_file",
                    r#"{"ok":true}"#,
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-02-20",
                    "build",
                    "Phase 4 (Exec)",
                    "D-1/T-2",
                    "dev",
                    "llm_retry",
                    "",
                    "attempt 1/3 — transient error: 429 — retrying in 500ms",
                    "mistral:large",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-02-25",
                    "build",
                    "Phase 5 (Review)",
                    "D-1",
                    "harness",
                    "user_decision",
                    "",
                    "corrective deliverable",
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T10-02-30",
                    "build",
                    "Phase 5 (Review)",
                    "D-1",
                    "harness",
                    "rss_kb",
                    "",
                    "review_start: 204800",
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
            ],
        );

        let files = resolve_dir_files(&dir, true);
        assert_eq!(files, vec![rotated, current.clone()]);
        assert_eq!(resolve_dir_files(&dir, false), vec![current]);

        let summary = summarize_files(&files).unwrap();
        assert_eq!(summary.total_rows, 13);
        assert_eq!(summary.malformed_rows, 0);
        assert_eq!(summary.duration_seconds, Some(150));

        let tot = &summary.llm_total;
        assert_eq!(tot.rounds, 2);
        assert_eq!(tot.input_tokens, 1500);
        assert_eq!(tot.cached_tokens, 500);
        assert_eq!(tot.output_tokens, 300);
        assert_eq!(tot.total_tokens, 1800);
        assert_eq!(tot.cache_pct(), 33.3);
        assert_eq!(tot.cost_rounded(), 0.12);
        assert_eq!(tot.unknown_cost_rounds, 1);

        assert_eq!(summary.total_calls, 3);
        assert_eq!(summary.total_results, 3);
        assert_eq!(summary.total_errors, 2);
        assert_eq!(summary.by_tool[0].tool, "run_read");
        assert_eq!(summary.by_tool[0].calls, 2);
        assert_eq!(summary.by_tool[0].errors, 2);
        assert_eq!(summary.by_tool[0].error_pct, 100.0);
        assert_eq!(summary.by_tool[1].tool, "edit_file");
        assert_eq!(summary.by_tool[1].errors, 0);

        assert_eq!(summary.auto_total, 1);
        assert_eq!(summary.auto_by_mode, vec![("full".to_string(), 1)]);
        assert_eq!(summary.auto_by_tool, vec![("run_oracle".to_string(), 1)]);
        assert_eq!(
            summary.user_decisions,
            vec![("corrective deliverable".to_string(), 1)]
        );
        assert_eq!(summary.anomalies.get("llm_retry").map(Vec::len), Some(1));

        let rss = summary.rss.as_ref().unwrap();
        assert_eq!(rss.samples, 2);
        assert_eq!(rss.min_kb, 102_400);
        assert_eq!(rss.max_kb, 204_800);
        assert_eq!(rss.last_kb, 204_800);
        assert_eq!(rss.max_event, "review_start");

        let text = format_text(&summary, 5);
        assert!(text.contains("PenPen Activity Summary"), "{text}");
        assert!(text.contains("llm_retry: 1"), "{text}");
        assert!(text.contains("without price"), "{text}");
        assert!(text.contains("review_start"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_rows_are_counted_and_skipped() {
        let dir = temp_dir("malformed");
        let log = dir.join("logs.csv");
        let content = format!(
            "{ACTIVITY_HEADER}\n\
             2026-12-19T10-00-00,build,Phase 4,D-1,dev,llm_round,,ok,m,10,5,2,12,0.01\n\
             bad,row,with,too,many,cols,a,b,c,d,e,f,g,h,i,j\n\
             2026-12-19T10-00-01,build,Phase 4,D-1,dev,llm_round\n\
             only_one_col\n\
             \"unclosed quote\n"
        );
        fs::write(&log, content).unwrap();
        let summary = summarize_files(&[log]).unwrap();
        assert_eq!(summary.total_rows, 1);
        assert_eq!(summary.malformed_rows, 4);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_resolution_reads_legacy_and_current_in_order() {
        let dir = temp_dir("legacy");
        let legacy = dir.join("activity.csv");
        write_rows(&legacy, &[]);
        assert_eq!(resolve_dir_files(&dir, true), vec![legacy.clone()]);

        let current = dir.join("logs.csv");
        write_rows(&current, &[]);
        assert_eq!(resolve_dir_files(&dir, true), vec![legacy, current]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminal_control_sequences_are_sanitized() {
        let dir = temp_dir("sanitize");
        let log = dir.join("logs.csv");
        write_rows(
            &log,
            &[activity_row(
                "2026-12-19T10-00-00",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-1",
                "dev",
                "tool_result",
                "run_read",
                "{\"error\":\"boom \x1b]0;pwn\x07 \x1b[31mred\x1b[0m\"}",
                "",
                0,
                0,
                0,
                0,
                0.0,
            )],
        );
        let summary = summarize_files(&[log]).unwrap();
        let text = format_text(&summary, 10);
        assert!(!text.contains('\x1b'), "{text}");
        assert!(!text.contains('\x07'), "{text}");
        assert!(text.contains("boom"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn formatting_helpers_handle_edge_cases() {
        assert_eq!(fmt_duration(None), "n/a");
        assert_eq!(fmt_duration(Some(-5)), "-5s");
        assert_eq!(fmt_duration(Some(42)), "42s");
        assert_eq!(fmt_duration(Some(150)), "2m30s");
        assert_eq!(fmt_duration(Some(3661)), "1h01m01s");
        assert_eq!(fmt_int(0), "0");
        assert_eq!(fmt_int(999), "999");
        assert_eq!(fmt_int(1_234_567), "1 234 567");
    }

    #[test]
    fn reordered_header_columns_and_crlf_are_parsed() {
        let dir = temp_dir("reordered");
        let log = dir.join("logs.csv");
        let content = concat!(
            "event,timestamp,lane,phase,subject,role,tool,detail,model,input_tokens,cached_tokens,output_tokens,total_tokens,cost_usd\r\n",
            "llm_round,2026-12-19T10-00-00,build,Phase 4,D-1,dev,,\"round 0, cache 25%\",m,100,25,10,0,0.050000\r\n",
        );
        fs::write(&log, content).unwrap();
        let summary = summarize_files(&[log]).unwrap();
        assert_eq!(summary.total_rows, 1);
        assert_eq!(summary.malformed_rows, 0);
        assert_eq!(summary.llm_total.total_tokens, 110);
        assert_eq!(summary.llm_total.cache_pct(), 25.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn duration_spans_multiple_days() {
        let dir = temp_dir("multiday");
        let log = dir.join("logs.csv");
        write_rows(
            &log,
            &[
                activity_row(
                    "2026-12-18T10-00-00",
                    "build",
                    "Phase 4",
                    "D-1",
                    "dev",
                    "tool_call",
                    "run_read",
                    "",
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
                activity_row(
                    "2026-12-19T12-30-45",
                    "build",
                    "Phase 4",
                    "D-1",
                    "dev",
                    "tool_call",
                    "run_read",
                    "",
                    "",
                    0,
                    0,
                    0,
                    0,
                    0.0,
                ),
            ],
        );
        let summary = summarize_files(&[log]).unwrap();
        assert_eq!(summary.duration_seconds, Some(26 * 3600 + 30 * 60 + 45));
        let text = format_text(&summary, 10);
        assert!(text.contains("(26h30m45s)"), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_header_and_quoted_empty_row_are_counted() {
        let dir = temp_dir("malformed-header");
        let bad_header = dir.join("bad.csv");
        fs::write(
            &bad_header,
            "\"timestamp\"junk,lane\n2026-12-19T10-00-00,build\n",
        )
        .unwrap();
        let summary = summarize_files(&[bad_header]).unwrap();
        assert_eq!(summary.total_rows, 0);
        assert_eq!(summary.malformed_rows, 2);

        let blank_vs_quoted = dir.join("blank.csv");
        fs::write(
            &blank_vs_quoted,
            format!(
                "\n{ACTIVITY_HEADER}\n\n\"\"\n2026-12-19T10-00-00,build,Phase 4,D-1,dev,tool_call,run_read,,\"\",0,0,0,0,0.0\n"
            ),
        )
        .unwrap();
        let summary2 = summarize_files(&[blank_vs_quoted]).unwrap();
        assert_eq!(summary2.total_rows, 1);
        assert_eq!(summary2.malformed_rows, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_utf8_cr_only_and_tie_ordering_and_rounding() {
        let dir = temp_dir("edge-cases");
        let log = dir.join("logs.csv");
        let mut bytes = format!(
            "{ACTIVITY_HEADER}\r\
             2026-12-19T10-00-00,zeta,Phase 4,D-1,dev,llm_round,,\"éééééé\",m,400,49,0,449,0.0000005\r\
             2026-12-19T10-00-01,alpha,Phase 4,D-1,dev,tool_result,run_read,\""
        )
        .into_bytes();
        bytes.extend_from_slice(&[0xff, 0xfe]);
        bytes.extend_from_slice(b"\",,0,0,0,0,0.0\r");
        fs::write(&log, bytes).unwrap();

        let summary = summarize_files(&[log]).unwrap();
        assert_eq!(summary.total_rows, 2);
        assert_eq!(summary.malformed_rows, 0);
        // Ties-to-even: 49 / 400 * 100 = 12.25 -> 12.2; 0.0000005 -> 0.0.
        assert_eq!(summary.llm_total.cache_pct(), 12.2);
        assert_eq!(summary.llm_total.cost_rounded(), 0.0);
        assert_eq!(super::round6(1e308), 1e308);
        // Equal counts preserve first-seen order (`zeta` before `alpha`).
        assert_eq!(
            summary.lanes,
            vec![("zeta".to_string(), 1), ("alpha".to_string(), 1)]
        );
        // Multibyte truncation does not panic.
        assert_eq!(super::flatten("ééééé", 4), "ééé…");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compress_deltas_not_created_yet_and_cache_misses_by_role() {
        let dir = temp_dir("compress-and-triage");
        let log = dir.join("logs.csv");
        let rows = [
            ACTIVITY_HEADER.to_string(),
            // Explorer: round 0 cold miss, legacy compress, next round estimates delta, round 2 hit.
            activity_row(
                "2026-12-19T12-55-00",
                "plan",
                "Phase 3 (Plan)",
                "I-2",
                "explorer",
                "llm_round",
                "",
                "round 0, cache 0%",
                "mistral:nano",
                34500,
                0,
                100,
                34600,
                0.0040,
            ),
            activity_row(
                "2026-12-19T12-55-10",
                "plan",
                "Phase 3 (Plan)",
                "I-2",
                "explorer",
                "compress",
                "",
                "compressed session from 34500 tokens (threshold 32000)",
                "mistral:nano",
                0,
                0,
                0,
                0,
                0.0,
            ),
            activity_row(
                "2026-12-19T12-55-20",
                "plan",
                "Phase 3 (Plan)",
                "I-2",
                "explorer",
                "llm_round",
                "",
                "round 1, cache 0%",
                "mistral:nano",
                20000,
                0,
                50,
                20050,
                0.0020,
            ),
            // Outliner: exact compress delta from X to Y tokens.
            activity_row(
                "2026-12-19T13-00-00",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-1",
                "outliner",
                "compress",
                "",
                "compressed session from 35000 to 18000 tokens (-17000 tokens, threshold 32000)",
                "mistral:nano",
                0,
                0,
                0,
                0,
                0.0,
            ),
            activity_row(
                "2026-12-19T13-00-10",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-1",
                "outliner",
                "llm_round",
                "",
                "round 2, cache 80%",
                "mistral:nano",
                10000,
                8000,
                100,
                10100,
                0.0010,
            ),
            // One informational "not created yet" and one real error.
            activity_row(
                "2026-12-19T12-42-28",
                "design",
                "Phase 1 (Spec)",
                "",
                "_specifier",
                "tool_result",
                "read_review",
                r#"{"error":"`review.md` has not been created yet — it will be created automatically on entering Phase 5 (Review). Do not block on it."}"#,
                "",
                0,
                0,
                0,
                0,
                0.0,
            ),
            activity_row(
                "2026-12-19T12-42-37",
                "design",
                "Phase 1 (Spec)",
                "",
                "_explorer",
                "tool_result",
                "run_read",
                r#"{"error":"Command not run: `.gitignore` is a dotfile"}"#,
                "",
                0,
                0,
                0,
                0,
                0.0,
            ),
        ];
        fs::write(&log, format!("{}\n", rows.join("\n"))).unwrap();

        let summary = summarize_files(&[log]).unwrap();
        assert_eq!(summary.total_errors, 1);
        assert_eq!(summary.not_created_yet, 1);
        assert_eq!(summary.top_errors.len(), 1);
        assert_eq!(summary.top_not_created_yet.len(), 1);
        assert_eq!(summary.compress_deltas.measured_count, 1);
        assert_eq!(summary.compress_deltas.measured_delta, -17000);
        assert_eq!(summary.compress_deltas.estimated_count, 1);
        assert_eq!(summary.compress_deltas.estimated_delta, -14500);

        let text = format_text(&summary, 10);
        assert!(
            text.contains("Errors: 1 (50.0%) | Not created yet: 1"),
            "{text}"
        );
        assert!(
            text.contains("Not created yet (not counted as errors):"),
            "{text}"
        );
        assert!(text.contains("Cache misses by role:"), "{text}");
        assert!(
            text.contains("explorer              54 500     2      1    0.0060   0.0060  100.0%"),
            "{text}"
        );
        assert!(text.contains("delta -17 000 tokens across 1"), "{text}");
        assert!(
            text.contains("est. input delta -14 500 tokens across 1"),
            "{text}"
        );
        assert!(
            text.contains("[est. input 34 500 -> 20 000 (-14 500)]"),
            "{text}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn compress_ambiguity_notice_false_positive_unknown_price_and_table_limits() {
        let dir = temp_dir("reviewer-edge-cases");
        let log = dir.join("logs.csv");
        let rows = [
            ACTIVITY_HEADER.to_string(),
            // Ambiguous legacy compress burst for role `planner`: must NOT fabricate an estimate.
            activity_row(
                "2026-12-19T12-00-00",
                "plan",
                "Phase 3 (Plan)",
                "I-1",
                "planner",
                "llm_round",
                "",
                "round 0, cache 0%",
                "m",
                10000,
                0,
                10,
                10010,
                0.001,
            ),
            activity_row(
                "2026-12-19T12-00-01",
                "plan",
                "Phase 3 (Plan)",
                "I-1",
                "planner",
                "compress",
                "",
                "compressed session from 10000 tokens (threshold 8000)",
                "m",
                0,
                0,
                0,
                0,
                0.0,
            ),
            activity_row(
                "2026-12-19T12-00-02",
                "plan",
                "Phase 3 (Plan)",
                "I-1",
                "planner",
                "compress",
                "",
                "compressed session from 10000 tokens (threshold 8000)",
                "m",
                0,
                0,
                0,
                0,
                0.0,
            ),
            activity_row(
                "2026-12-19T12-00-03",
                "plan",
                "Phase 3 (Plan)",
                "I-1",
                "planner",
                "llm_round",
                "",
                "ok",
                "m",
                4000,
                0,
                10,
                4010,
                0.0,
            ),
            // Malformed measured compress row: must NOT fall back to legacy estimate.
            activity_row(
                "2026-12-19T12-00-04",
                "plan",
                "Phase 3 (Plan)",
                "I-1",
                "planner",
                "compress",
                "",
                "compressed session from 4000 to bad tokens (threshold 3000)",
                "m",
                0,
                0,
                0,
                0,
                0.0,
            ),
            activity_row(
                "2026-12-19T12-00-05",
                "plan",
                "Phase 3 (Plan)",
                "I-1",
                "planner",
                "llm_round",
                "",
                "round 2, cache 0%, no price",
                "m",
                2000,
                0,
                10,
                2010,
                0.0,
            ),
            // Session boundary clears pending legacy compress.
            activity_row(
                "2026-12-19T12-00-06",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-1",
                "dev",
                "llm_round",
                "",
                "round 0, cache 0%, no price",
                "m",
                5000,
                0,
                10,
                5010,
                0.0,
            ),
            activity_row(
                "2026-12-19T12-00-07",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-1",
                "dev",
                "compress",
                "",
                "compressed session from 5000 tokens (threshold 4000)",
                "m",
                0,
                0,
                0,
                0,
                0.0,
            ),
            activity_row(
                "2026-12-19T12-00-08",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-1",
                "dev",
                "delegate_end",
                "dispatch_dev",
                "delegation end",
                "",
                0,
                0,
                0,
                0,
                0.0,
            ),
            activity_row(
                "2026-12-19T12-00-09",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-1",
                "dev",
                "llm_round",
                "",
                "round 0, cache 0%",
                "m",
                1000,
                0,
                10,
                1010,
                0.002,
            ),
            // Long role name to verify ellipsis truncation and table overflow with limit=2.
            activity_row(
                "2026-12-19T12-00-10",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-2",
                "very_long_custom_agent_name",
                "llm_round",
                "",
                "round 1, cache 0%",
                "m",
                3000,
                0,
                10,
                3010,
                0.010,
            ),
            // Real error containing "has not been created yet" must NOT be treated as informational.
            activity_row(
                "2026-12-19T12-00-11",
                "build",
                "Phase 4 (Exec)",
                "D-1/T-2",
                "_dev",
                "tool_result",
                "run_read",
                r#"{"error":"Command not run: `has not been created yet` cannot be read: No such file or directory"}"#,
                "",
                0,
                0,
                0,
                0,
                0.0,
            ),
        ];
        fs::write(&log, format!("{}\n", rows.join("\n"))).unwrap();

        let summary = summarize_files(&[log]).unwrap();
        assert_eq!(summary.compress_deltas.measured_count, 0);
        assert_eq!(summary.compress_deltas.estimated_count, 0);
        assert_eq!(summary.total_errors, 1);
        assert_eq!(summary.not_created_yet, 0);

        let planner = summary
            .by_role
            .iter()
            .find(|(r, _)| r == "planner")
            .unwrap();
        // `round 0` (cold), `ok` (unknown -> not mid_miss), `round 2` (mid_miss + no price).
        assert_eq!(planner.1.miss_rounds, 3);
        assert_eq!(planner.1.mid_miss_rounds, 1);
        assert_eq!(planner.1.unknown_miss_cost_rounds, 1);

        let text = format_text(&summary, 2);
        assert!(text.contains("very_long_custo…"), "{text}");
        assert!(text.contains("… (1 more)"), "{text}");
        assert!(
            text.contains("* includes 0%-cache round(s) without price"),
            "{text}"
        );
        let full_text = format_text(&summary, 10);
        assert!(full_text.contains("100.0%*"), "{full_text}");
        assert!(full_text.contains("0.0020*"), "{full_text}");

        // Pure unpriced role should show `n/a`.
        let unpriced_row = [
            ACTIVITY_HEADER.to_string(),
            activity_row(
                "2026-12-19T12-00-00",
                "plan",
                "Phase 3",
                "I-1",
                "free_role",
                "llm_round",
                "",
                "round 0, cache 0%, no price",
                "m",
                1000,
                0,
                10,
                1010,
                0.0,
            ),
        ];
        let log2 = dir.join("unpriced.csv");
        fs::write(&log2, format!("{}\n", unpriced_row.join("\n"))).unwrap();
        let text2 = format_text(&summarize_files(&[log2]).unwrap(), 10);
        assert!(text2.contains("n/a"), "{text2}");
        let _ = fs::remove_dir_all(&dir);
    }
}
