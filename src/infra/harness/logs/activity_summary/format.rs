use super::accumulator::{resolve_dir_files, summarize_files};
use super::parse::{
    flatten, fmt_duration, fmt_int, fmt_signed_int, pct, round1, sanitize_text, truncate_chars,
};
use super::types::{ANOMALY_EVENTS, DEFAULT_TOP, Summary, UsageBucket};
use anyhow::Result;
use std::path::Path;

/// Summarizes all log files in `dir` (rotated then current).
/// Returns `Ok(None)` when no log file exists in `dir`.
pub fn summarize_dir(dir: &Path) -> Result<Option<String>> {
    let files = resolve_dir_files(dir, true);
    if files.is_empty() {
        return Ok(None);
    }
    let mut summary = summarize_files(&files)?;
    if let Ok(specs) = crate::infra::harness::board::specs::load_specs(dir) {
        summary.counts.objectives = specs.objectives.len() as u64;
    }
    let text = format_text(&summary, DEFAULT_TOP);
    Ok((!text.is_empty()).then_some(text))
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

fn push_summary_header(lines: &mut Vec<String>, summary: &Summary) {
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
        if let Some(active) = summary.active_seconds {
            if summary.idle_gaps.is_empty() {
                lines.push(format!(
                    "Active: {} (no idle gap > 2m)",
                    fmt_duration(Some(active))
                ));
            } else {
                let gaps = summary
                    .idle_gaps
                    .iter()
                    .map(|g| fmt_duration(Some(*g)))
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(format!(
                    "Active: {} ({} idle gap(s) > 2m: {gaps})",
                    fmt_duration(Some(active)),
                    summary.idle_gaps.len()
                ));
            }
        }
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
}

fn push_llm_usage_section(lines: &mut Vec<String>, summary: &Summary, top: usize) {
    lines.push(String::new());
    lines.push("LLM Usage".to_string());
    lines.push("---------".to_string());
    let tot = &summary.llm_total;
    if tot.rounds == 0 {
        lines.push("  No llm_round rows.".to_string());
        return;
    }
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
    lines.extend(format_usage_table("  By phase:", &summary.by_phase, top));
    lines.extend(format_usage_table("  By model:", &summary.by_model, top));
    if summary.by_lane.len() > 1 {
        lines.extend(format_usage_table("  By lane:", &summary.by_lane, top));
    }
    push_efficiency_section(lines, summary);
}

fn push_efficiency_section(lines: &mut Vec<String>, summary: &Summary) {
    let active_secs = summary
        .active_seconds
        .or(summary.duration_seconds)
        .unwrap_or(0);
    let active_mins = active_secs as f64 / 60.0;
    let tot = &summary.llm_total;
    let counts = summary.counts;
    let has_throughput = active_secs > 0 && tot.rounds > 0;
    let has_units = counts.objectives > 0 || counts.deliverables > 0 || counts.tasks > 0;
    if !has_throughput && !has_units {
        return;
    }

    lines.push(String::new());
    lines.push("Normalized Efficiency (active time)".to_string());
    lines.push("-----------------------------------".to_string());
    if has_throughput {
        let cost_flag = if tot.unknown_cost_rounds > 0 { "*" } else { "" };
        lines.push(format!(
            "  Throughput: ${:.4}/min{cost_flag} | {:.1} rounds/min",
            tot.cost_usd / active_mins,
            tot.rounds as f64 / active_mins,
        ));
    }
    if has_units {
        lines.push(format!(
            "  {:<13} {:>6} {:>10} {:>10} {:>9}",
            "Unit", "Count", "Active/u", "Cost/u", "Rounds/u"
        ));
        for (label, count) in [
            ("Objective", counts.objectives),
            ("Deliverable", counts.deliverables),
            ("Task", counts.tasks),
        ] {
            if count == 0 {
                continue;
            }
            let active_per = if active_secs > 0 {
                fmt_duration(Some((active_secs as f64 / count as f64).round() as i64))
            } else {
                "n/a".to_string()
            };
            let cost_flag = if tot.unknown_cost_rounds > 0 { "*" } else { "" };
            lines.push(format!(
                "  {:<13} {:>6} {:>10} {:>9.4}{cost_flag} {:>9.1}",
                label,
                count,
                active_per,
                tot.cost_usd / count as f64,
                tot.rounds as f64 / count as f64,
            ));
        }
    }
    push_efficiency_phase_lines(lines, &summary.by_phase, counts.objectives);
}

fn push_efficiency_phase_lines(
    lines: &mut Vec<String>,
    by_phase: &[(String, super::types::UsageBucket)],
    objectives: u64,
) {
    if objectives == 0 || by_phase.is_empty() {
        return;
    }
    lines.push("  By phase (per OBJ):".to_string());
    let obj = objectives as f64;
    for (phase, b) in by_phase {
        let flag = if b.unknown_cost_rounds > 0 { "*" } else { "" };
        lines.push(format!(
            "    {:<16} ${:>7.4}{flag}/OBJ {:>6.1} r/OBJ",
            truncate_chars(phase, 16),
            b.cost_usd / obj,
            b.rounds as f64 / obj,
        ));
    }
}

fn push_tools_section(lines: &mut Vec<String>, summary: &Summary, top: usize) {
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
}

fn push_subjects_section(lines: &mut Vec<String>, summary: &Summary, top: usize) {
    if summary.subjects.is_empty() {
        return;
    }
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

fn push_anomalies_section(lines: &mut Vec<String>, summary: &Summary, top: usize) {
    if summary.anomalies.is_empty() {
        return;
    }
    lines.push(String::new());
    lines.push("Anomalies & Signals".to_string());
    lines.push("-------------------".to_string());
    let sample_limit = top.min(3);
    for event in ANOMALY_EVENTS {
        let Some(entries) = summary.anomalies.get(event) else {
            continue;
        };
        if *event == "compress" {
            let suffix = if summary.compress_deltas.measured_count > 0 {
                format!(
                    " (delta {} tokens across {})",
                    fmt_signed_int(summary.compress_deltas.measured_delta),
                    summary.compress_deltas.measured_count,
                )
            } else {
                String::new()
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

fn push_summary_footer(lines: &mut Vec<String>, summary: &Summary, top: usize) {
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

    if !summary.traces.is_empty() {
        let fates: Vec<String> = summary
            .traces
            .iter()
            .map(|(fate, count)| format!("{fate}={count}"))
            .collect();
        lines.push(format!(
            "Outlines when their task started: {} | waited for PenTrace: {}s",
            fates.join(", "),
            summary.trace_waited_seconds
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
}

pub(super) fn format_text(summary: &Summary, top: usize) -> String {
    let top = top.max(1);
    let mut lines = Vec::new();
    push_summary_header(&mut lines, summary);
    push_llm_usage_section(&mut lines, summary, top);
    push_tools_section(&mut lines, summary, top);
    push_subjects_section(&mut lines, summary, top);
    push_anomalies_section(&mut lines, summary, top);
    push_summary_footer(&mut lines, summary, top);

    lines
        .into_iter()
        .map(|line| sanitize_text(&line))
        .collect::<Vec<_>>()
        .join("\n")
}
