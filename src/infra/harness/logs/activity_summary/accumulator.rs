use super::csv::{ColumnIndices, CsvRecords};
use super::parse::{
    extract_tool_error, flatten, is_not_created_yet, non_empty_or, parse_compress_detail,
    parse_round_number, parse_rss, pct, round1, safe_float, safe_int,
};
use super::types::{
    ANOMALY_EVENTS, AnomalyEntry, CompressDeltaStats, IDLE_GAP_SECS, LOG_FILE_CANDIDATES,
    NormalizedCounts, RssStats, SubjectRow, SubjectStats, Summary, TIMESTAMP_FMT, ToolRow,
    UsageBucket, UsageRecord, sort_buckets, sort_counts,
};
use crate::base::activity::WITHOUT_PRICE;
use anyhow::{Context, Result};
use indexmap::IndexMap;
use jiff::civil::DateTime;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

fn is_prefixed_id(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn compute_active_time(mut timestamps: Vec<DateTime>) -> (Option<i64>, Vec<i64>) {
    if timestamps.is_empty() {
        return (None, Vec::new());
    }
    timestamps.sort();
    let mut active = 0i64;
    let mut idle_gaps = Vec::new();
    for pair in timestamps.windows(2) {
        let gap = pair[0].duration_until(pair[1]).as_secs();
        if gap <= IDLE_GAP_SECS {
            active = active.saturating_add(gap.max(0));
        } else {
            idle_gaps.push(gap);
        }
    }
    (Some(active), idle_gaps)
}

fn parse_timestamp(value: &str) -> Option<DateTime> {
    DateTime::strptime(TIMESTAMP_FMT, value).ok()
}

pub(super) fn resolve_dir_files(dir: &Path, include_rotated: bool) -> Vec<PathBuf> {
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

struct SummaryAccumulator {
    files: Vec<String>,
    total_rows: u64,
    malformed_rows: u64,
    first_dt: Option<DateTime>,
    last_dt: Option<DateTime>,
    timestamps: Vec<DateTime>,
    first_ts_raw: String,
    last_ts_raw: String,
    lanes: IndexMap<String, u64>,
    phases: IndexMap<String, u64>,
    llm_total: UsageBucket,
    by_role: HashMap<String, UsageBucket>,
    by_phase: HashMap<String, UsageBucket>,
    by_model: HashMap<String, UsageBucket>,
    by_lane: HashMap<String, UsageBucket>,
    deliverable_ids: BTreeSet<String>,
    task_ids: BTreeSet<String>,
    tool_calls: HashMap<String, u64>,
    tool_results: HashMap<String, u64>,
    tool_errors: HashMap<String, u64>,
    error_messages: IndexMap<String, u64>,
    not_created_yet: u64,
    not_created_yet_messages: IndexMap<String, u64>,
    compress_deltas: CompressDeltaStats,
    auto_by_tool: IndexMap<String, u64>,
    auto_by_mode: IndexMap<String, u64>,
    user_decisions: IndexMap<String, u64>,
    traces: IndexMap<String, u64>,
    trace_waited_seconds: u64,
    anomalies: BTreeMap<&'static str, Vec<AnomalyEntry>>,
    subjects: HashMap<String, SubjectStats>,
    rss: Option<RssStats>,
}

impl Default for SummaryAccumulator {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            total_rows: 0,
            malformed_rows: 0,
            first_dt: None,
            last_dt: None,
            timestamps: Vec::new(),
            first_ts_raw: String::new(),
            last_ts_raw: String::new(),
            lanes: IndexMap::new(),
            phases: IndexMap::new(),
            llm_total: UsageBucket::default(),
            by_role: HashMap::new(),
            by_phase: HashMap::new(),
            by_model: HashMap::new(),
            by_lane: HashMap::new(),
            deliverable_ids: BTreeSet::new(),
            task_ids: BTreeSet::new(),
            tool_calls: HashMap::new(),
            tool_results: HashMap::new(),
            tool_errors: HashMap::new(),
            error_messages: IndexMap::new(),
            not_created_yet: 0,
            not_created_yet_messages: IndexMap::new(),
            compress_deltas: CompressDeltaStats {
                measured_count: 0,
                measured_delta: 0,
            },
            auto_by_tool: IndexMap::new(),
            auto_by_mode: IndexMap::new(),
            user_decisions: IndexMap::new(),
            traces: IndexMap::new(),
            trace_waited_seconds: 0,
            anomalies: BTreeMap::new(),
            subjects: HashMap::new(),
            rss: None,
        }
    }
}

impl SummaryAccumulator {
    fn record_timestamp(&mut self, ts_raw: &str) {
        if ts_raw.is_empty() {
            return;
        }
        if let Some(dt) = parse_timestamp(ts_raw) {
            self.timestamps.push(dt);
            if self.first_dt.is_none_or(|cur| dt < cur) {
                self.first_dt = Some(dt);
                self.first_ts_raw = ts_raw.to_string();
            }
            if self.last_dt.is_none_or(|cur| dt > cur) {
                self.last_dt = Some(dt);
                self.last_ts_raw = ts_raw.to_string();
            }
            return;
        }
        if self.first_ts_raw.is_empty() {
            self.first_ts_raw = ts_raw.to_string();
        }
        self.last_ts_raw = ts_raw.to_string();
    }

    fn record_rss(&mut self, detail: &str) {
        let Some((label, kb)) = parse_rss(detail) else {
            return;
        };
        match &mut self.rss {
            None => {
                self.rss = Some(RssStats {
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

    fn record_trace(&mut self, event: &str, detail: &str) {
        match event.strip_prefix("trace_") {
            Some("waited") => self.trace_waited_seconds += safe_int(detail.trim_end_matches('s')),
            Some(fate @ ("reused" | "moved" | "amended" | "full")) => {
                *self.traces.entry(fate.to_string()).or_default() += 1;
            }
            _ => {}
        }
    }

    fn record_anomaly(
        &mut self,
        event: &str,
        ts_raw: &str,
        subject: &str,
        role: &str,
        detail: &str,
    ) {
        let Some(&anomaly_key) = ANOMALY_EVENTS.iter().find(|&&k| k == event) else {
            return;
        };
        self.anomalies
            .entry(anomaly_key)
            .or_default()
            .push(AnomalyEntry {
                timestamp: ts_raw.to_string(),
                subject: subject.to_string(),
                role: role.to_string(),
                detail: flatten(detail, 120),
            });
        if anomaly_key == "compress"
            && let Some((before, after)) = parse_compress_detail(detail)
        {
            let delta = after as i128 - before as i128;
            let delta_i64 = delta.clamp(i64::MIN as i128, i64::MAX as i128) as i64;
            self.compress_deltas.measured_count += 1;
            self.compress_deltas.measured_delta = self
                .compress_deltas
                .measured_delta
                .saturating_add(delta_i64);
        }
    }

    fn record_subject_ids(&mut self, subject: &str) {
        for part in subject.split('/') {
            if is_prefixed_id(part, "D-") {
                self.deliverable_ids.insert(part.to_string());
            } else if is_prefixed_id(part, "T-") {
                self.task_ids.insert(part.to_string());
            }
        }
    }

    fn record_llm_round(&mut self, row: &[String], idx: &ColumnIndices) {
        let lane = non_empty_or(row[idx.lane].as_str(), "(none)");
        let phase = non_empty_or(row[idx.phase].as_str(), "(none)");
        let subject = non_empty_or(row[idx.subject].as_str(), "(none)");
        let role = non_empty_or(row[idx.role].as_str(), "(none)");
        let model = non_empty_or(row[idx.model].as_str(), "(none)");
        let detail = row[idx.detail].as_str();
        let inp = safe_int(row[idx.input_tokens].as_str());
        let cached = safe_int(row[idx.cached_tokens].as_str());
        let out = safe_int(row[idx.output_tokens].as_str());
        let parsed_total = safe_int(row[idx.total_tokens].as_str());
        let total = if parsed_total != 0 {
            parsed_total
        } else {
            inp.saturating_add(out)
        };
        let usage = UsageRecord {
            inp,
            cached,
            out,
            total,
            cost: safe_float(row[idx.cost_usd].as_str()),
            no_price: detail.contains(WITHOUT_PRICE),
            round_number: parse_round_number(detail),
        };
        self.llm_total.add(usage);
        self.by_role.entry(role.to_string()).or_default().add(usage);
        self.by_phase
            .entry(phase.to_string())
            .or_default()
            .add(usage);
        self.by_model
            .entry(model.to_string())
            .or_default()
            .add(usage);
        self.by_lane.entry(lane.to_string()).or_default().add(usage);
        self.subjects
            .entry(subject.to_string())
            .or_default()
            .usage
            .add(usage);
    }

    fn record_tool_result(&mut self, tool: &str, subject: &str, detail: &str) {
        let name = non_empty_or(tool, "(unknown)");
        *self.tool_results.entry(name.to_string()).or_insert(0) += 1;
        if detail.contains("\"status\":\"not_created_yet\"")
            || detail.contains("\"status\": \"not_created_yet\"")
        {
            self.not_created_yet += 1;
            *self
                .not_created_yet_messages
                .entry(flatten(detail, 110))
                .or_insert(0) += 1;
            return;
        }
        let Some(err) = extract_tool_error(detail) else {
            return;
        };
        if is_not_created_yet(&err) {
            self.not_created_yet += 1;
            *self
                .not_created_yet_messages
                .entry(flatten(&err, 110))
                .or_insert(0) += 1;
        } else {
            *self.tool_errors.entry(name.to_string()).or_insert(0) += 1;
            self.subjects
                .entry(subject.to_string())
                .or_default()
                .tool_errors += 1;
            *self.error_messages.entry(flatten(&err, 110)).or_insert(0) += 1;
        }
    }

    fn ingest_row(&mut self, row: &[String], idx: &ColumnIndices) {
        self.total_rows += 1;
        let ts_raw = row[idx.timestamp].trim();
        self.record_timestamp(ts_raw);
        let lane = non_empty_or(row[idx.lane].as_str(), "(none)");
        let phase = non_empty_or(row[idx.phase].as_str(), "(none)");
        let subject = non_empty_or(row[idx.subject].as_str(), "(none)");
        let role = non_empty_or(row[idx.role].as_str(), "(none)");
        let event = non_empty_or(row[idx.event].as_str(), "(none)");
        let tool = row[idx.tool].as_str();
        let detail = row[idx.detail].as_str();

        *self.lanes.entry(lane.to_string()).or_insert(0) += 1;
        *self.phases.entry(phase.to_string()).or_insert(0) += 1;
        self.record_subject_ids(subject);

        match event {
            "llm_round" => self.record_llm_round(row, idx),
            "tool_call" => {
                let name = non_empty_or(tool, "(unknown)");
                *self.tool_calls.entry(name.to_string()).or_insert(0) += 1;
                self.subjects
                    .entry(subject.to_string())
                    .or_default()
                    .tool_calls += 1;
            }
            "tool_result" => self.record_tool_result(tool, subject, detail),
            "auto_approved" => {
                let name = non_empty_or(tool, "(harness)");
                *self.auto_by_tool.entry(name.to_string()).or_insert(0) += 1;
                let mode = detail
                    .split_once(':')
                    .map(|(prefix, _)| prefix.trim())
                    .unwrap_or("(unknown)");
                *self.auto_by_mode.entry(mode.to_string()).or_insert(0) += 1;
            }
            "user_decision" => {
                let key = flatten(detail, 80);
                let label = if key.is_empty() {
                    "(empty)".to_string()
                } else {
                    key
                };
                *self.user_decisions.entry(label).or_insert(0) += 1;
            }
            "rss_kb" => self.record_rss(detail),
            _ => {}
        }
        self.record_trace(event, detail);
        self.record_anomaly(event, ts_raw, subject, role, detail);
    }

    fn ingest_file(&mut self, path: &Path) -> Result<()> {
        self.files.push(path.display().to_string());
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
            return Ok(());
        };
        let header_opt = match header_res {
            Ok(header) => Some(header),
            Err(()) => {
                self.malformed_rows += 1;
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
                self.malformed_rows += 1;
                continue;
            };
            // Skip completely blank lines just like Python's csv.DictReader.
            if row.is_empty() {
                continue;
            }
            let Some(idx) = &indices else {
                self.malformed_rows += 1;
                continue;
            };
            if row.len() > header_len || row.len() <= idx.max_index {
                self.malformed_rows += 1;
                continue;
            }
            self.ingest_row(&row, idx);
        }
        Ok(())
    }

    fn into_summary(self) -> Summary {
        let duration_seconds = match (self.first_dt, self.last_dt) {
            (Some(start), Some(end)) => Some(start.duration_until(end).as_secs()),
            _ => None,
        };
        let (active_seconds, idle_gaps) = compute_active_time(self.timestamps);
        let counts = NormalizedCounts {
            objectives: 0,
            deliverables: self.deliverable_ids.len() as u64,
            tasks: self.task_ids.len() as u64,
        };
        let all_tool_names: BTreeSet<String> = self
            .tool_calls
            .keys()
            .chain(self.tool_results.keys())
            .chain(self.tool_errors.keys())
            .cloned()
            .collect();
        let mut by_tool: Vec<ToolRow> = all_tool_names
            .into_iter()
            .map(|name| {
                let calls = *self.tool_calls.get(&name).unwrap_or(&0);
                let results = *self.tool_results.get(&name).unwrap_or(&0);
                let errs = *self.tool_errors.get(&name).unwrap_or(&0);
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
        let mut subject_rows: Vec<SubjectRow> = self
            .subjects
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
        Summary {
            files: self.files,
            total_rows: self.total_rows,
            malformed_rows: self.malformed_rows,
            start_ts: (!self.first_ts_raw.is_empty()).then_some(self.first_ts_raw),
            end_ts: (!self.last_ts_raw.is_empty()).then_some(self.last_ts_raw),
            duration_seconds,
            active_seconds,
            idle_gaps,
            counts,
            lanes: sort_counts(self.lanes),
            phases: sort_counts(self.phases),
            llm_total: self.llm_total,
            by_role: sort_buckets(self.by_role),
            by_phase: sort_buckets(self.by_phase),
            by_model: sort_buckets(self.by_model),
            by_lane: sort_buckets(self.by_lane),
            total_calls: self.tool_calls.values().sum(),
            total_results: self.tool_results.values().sum(),
            total_errors: self.tool_errors.values().sum(),
            not_created_yet: self.not_created_yet,
            by_tool,
            top_errors: sort_counts(self.error_messages),
            top_not_created_yet: sort_counts(self.not_created_yet_messages),
            auto_total: self.auto_by_tool.values().sum(),
            auto_by_mode: sort_counts(self.auto_by_mode),
            auto_by_tool: sort_counts(self.auto_by_tool),
            user_decisions: sort_counts(self.user_decisions),
            traces: sort_counts(self.traces),
            trace_waited_seconds: self.trace_waited_seconds,
            anomalies: self.anomalies,
            compress_deltas: self.compress_deltas,
            subjects: subject_rows,
            rss: self.rss,
        }
    }
}

pub(super) fn summarize_files(paths: &[PathBuf]) -> Result<Summary> {
    let mut acc = SummaryAccumulator::default();
    acc.files.reserve(paths.len());
    for path in paths {
        acc.ingest_file(path)?;
    }
    Ok(acc.into_summary())
}
