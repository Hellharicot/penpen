use super::accumulator::{resolve_dir_files, summarize_files};
use super::format::format_text;
use super::parse::{extract_tool_error, flatten, fmt_duration, fmt_int, round6};
use crate::infra::harness::logs::activity::{ACTIVITY_HEADER, activity_row};
use std::fs;
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "penpen-activity-summary-{tag}-{}-{}",
        std::process::id(),
        crate::base::timestamp()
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
        Some("Command not run: the command is 703 characters, over the limit of 500. ".to_string())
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
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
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
    assert_eq!(round6(1e308), 1e308);
    // Equal counts preserve first-seen order (`zeta` before `alpha`).
    assert_eq!(
        summary.lanes,
        vec![("zeta".to_string(), 1), ("alpha".to_string(), 1)]
    );
    // Multibyte truncation does not panic.
    assert_eq!(flatten("ééééé", 4), "ééé…");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn compress_deltas_not_created_yet_and_cache_misses_by_role() {
    let dir = temp_dir("compress-and-triage");
    let log = dir.join("logs.csv");
    let rows = [
        ACTIVITY_HEADER.to_string(),
        // Explorer: round 0 cold miss, round 1 miss.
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
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn compress_ambiguity_notice_false_positive_unknown_price_and_table_limits() {
    let dir = temp_dir("reviewer-edge-cases");
    let log = dir.join("logs.csv");
    let rows = [
        ACTIVITY_HEADER.to_string(),
        // Planner rounds: cold miss, unknown detail, malformed measured compress, mid miss without price.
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
        // Malformed measured compress row: must NOT count as a measured delta.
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
        // Mixed priced/unpriced role `dev` so table overflow (limit=2) and `0.0020*` are covered.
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
