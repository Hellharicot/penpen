use super::parse::{pct, round1, round6};
use indexmap::IndexMap;
use std::collections::BTreeMap;

/// Chronological order: rotated `logs.csv.1`, then current `logs.csv`.
pub(super) const LOG_FILE_CANDIDATES: &[&str] = &["logs.csv"];

pub(super) const TIMESTAMP_FMT: &str = "%Y-%m-%dT%H-%M-%S";

pub(super) const EXPECTED_COLUMNS: &[&str] = &[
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
pub(super) const ANOMALY_EVENTS: &[&str] = &[
    "llm_retry",
    "llm_throttled",
    "max_rounds_nudge",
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
pub(super) const MAX_FIELD_BYTES: usize = 16 * 1024 * 1024;

pub(super) const DEFAULT_TOP: usize = 10;

/// Gaps strictly longer than this between consecutive log timestamps are treated as idle waits.
pub(super) const IDLE_GAP_SECS: i64 = 120;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct NormalizedCounts {
    pub(super) objectives: u64,
    pub(super) deliverables: u64,
    pub(super) tasks: u64,
}

#[derive(Debug, Default, Clone)]
pub(super) struct UsageBucket {
    pub(super) rounds: u64,
    pub(super) input_tokens: u64,
    pub(super) cached_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) total_tokens: u64,
    pub(super) cost_usd: f64,
    pub(super) unknown_cost_rounds: u64,
    pub(super) miss_rounds: u64,
    pub(super) mid_miss_rounds: u64,
    pub(super) miss_tokens: u64,
    pub(super) miss_cost_usd: f64,
    pub(super) unknown_miss_cost_rounds: u64,
}

#[derive(Clone, Copy)]
pub(super) struct UsageRecord {
    pub(super) inp: u64,
    pub(super) cached: u64,
    pub(super) out: u64,
    pub(super) total: u64,
    pub(super) cost: f64,
    pub(super) no_price: bool,
    pub(super) round_number: Option<u64>,
}

impl UsageBucket {
    pub(super) fn add(&mut self, usage: UsageRecord) {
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

    pub(super) fn cache_pct(&self) -> f64 {
        round1(pct(self.cached_tokens, self.input_tokens))
    }

    pub(super) fn cost_rounded(&self) -> f64 {
        round6(self.cost_usd)
    }

    pub(super) fn miss_cost_rounded(&self) -> f64 {
        round6(self.miss_cost_usd)
    }
}

#[derive(Debug, Default)]
pub(super) struct SubjectStats {
    pub(super) usage: UsageBucket,
    pub(super) tool_calls: u64,
    pub(super) tool_errors: u64,
}

#[derive(Debug)]
pub(super) struct AnomalyEntry {
    pub(super) timestamp: String,
    pub(super) subject: String,
    pub(super) role: String,
    pub(super) detail: String,
}

#[derive(Debug, Default)]
pub(super) struct RssStats {
    pub(super) samples: u64,
    pub(super) min_kb: u64,
    pub(super) max_kb: u64,
    pub(super) last_kb: u64,
    pub(super) max_event: String,
}

#[derive(Debug)]
pub(super) struct ToolRow {
    pub(super) tool: String,
    pub(super) calls: u64,
    pub(super) errors: u64,
    pub(super) error_pct: f64,
}

#[derive(Debug)]
pub(super) struct SubjectRow {
    pub(super) subject: String,
    pub(super) rounds: u64,
    pub(super) cache_pct: f64,
    pub(super) tool_calls: u64,
    pub(super) tool_errors: u64,
    pub(super) total_tokens: u64,
    pub(super) cost_usd: f64,
}

#[derive(Debug)]
pub(super) struct CompressDeltaStats {
    pub(super) measured_count: u64,
    pub(super) measured_delta: i64,
}

#[derive(Debug)]
pub(super) struct Summary {
    pub(super) files: Vec<String>,
    pub(super) total_rows: u64,
    pub(super) malformed_rows: u64,
    pub(super) start_ts: Option<String>,
    pub(super) end_ts: Option<String>,
    pub(super) duration_seconds: Option<i64>,
    pub(super) active_seconds: Option<i64>,
    pub(super) idle_gaps: Vec<i64>,
    pub(super) counts: NormalizedCounts,
    pub(super) lanes: Vec<(String, u64)>,
    pub(super) phases: Vec<(String, u64)>,
    pub(super) llm_total: UsageBucket,
    pub(super) by_role: Vec<(String, UsageBucket)>,
    pub(super) by_phase: Vec<(String, UsageBucket)>,
    pub(super) by_model: Vec<(String, UsageBucket)>,
    pub(super) by_lane: Vec<(String, UsageBucket)>,
    pub(super) total_calls: u64,
    pub(super) total_results: u64,
    pub(super) total_errors: u64,
    pub(super) not_created_yet: u64,
    pub(super) by_tool: Vec<ToolRow>,
    pub(super) top_errors: Vec<(String, u64)>,
    pub(super) top_not_created_yet: Vec<(String, u64)>,
    pub(super) auto_total: u64,
    pub(super) auto_by_mode: Vec<(String, u64)>,
    pub(super) auto_by_tool: Vec<(String, u64)>,
    pub(super) user_decisions: Vec<(String, u64)>,
    /// What became of each outline when its task started, by event.
    pub(super) traces: Vec<(String, u64)>,
    /// The time that tasks waited for a trace in progress.
    pub(super) trace_waited_seconds: u64,
    pub(super) anomalies: BTreeMap<&'static str, Vec<AnomalyEntry>>,
    pub(super) compress_deltas: CompressDeltaStats,
    pub(super) subjects: Vec<SubjectRow>,
    pub(super) rss: Option<RssStats>,
}

/// Preserves first-seen order on equal counts, matching Python's `Counter.most_common()`.
pub(super) fn sort_counts(map: IndexMap<String, u64>) -> Vec<(String, u64)> {
    let mut items: Vec<(String, u64)> = map.into_iter().collect();
    items.sort_by_key(|a| std::cmp::Reverse(a.1));
    items
}

pub(super) fn sort_buckets(
    map: std::collections::HashMap<String, UsageBucket>,
) -> Vec<(String, UsageBucket)> {
    let mut items: Vec<(String, UsageBucket)> = map.into_iter().collect();
    items.sort_by(|a, b| {
        b.1.cost_usd
            .total_cmp(&a.1.cost_usd)
            .then_with(|| b.1.total_tokens.cmp(&a.1.total_tokens))
            .then_with(|| a.0.cmp(&b.0))
    });
    items
}
