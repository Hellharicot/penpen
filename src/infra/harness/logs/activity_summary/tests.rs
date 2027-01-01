use super::accumulator::{resolve_dir_files, summarize_files};
use super::format::format_text;
use super::parse::{extract_tool_error, flatten, fmt_duration, fmt_int, round6};
use crate::infra::harness::logs::activity::{ACTIVITY_HEADER, ActivityRow, activity_row};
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
                &ActivityRow {
                    lane: "design",
                    phase: "Phase 1 (Spec)",
                    subject: "I-1",
                    role: "harness",
                    event: "rss_kb",
                    detail: "session_start: 102400",
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-00-10",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-1",
                    role: "dev",
                    event: "llm_round",
                    detail: "round 1, cache 50%",
                    model: "mistral:large",
                    input_tokens: 1000,
                    cached_tokens: 500,
                    output_tokens: 200,
                    total_tokens: 1200,
                    cost_usd: 0.12,
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-00-20",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-1",
                    role: "dev",
                    event: "tool_call",
                    tool: "run_read",
                    detail: r#"{"command":"rg foo src"}"#,
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-00-21",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-1",
                    role: "dev",
                    event: "tool_result",
                    tool: "run_read",
                    detail: r#"{"error":"Command not run: `sed` is not allowed here."}"#,
                    ..Default::default()
                },
            ),
        ],
    );

    write_rows(
        &current,
        &[
            activity_row(
                "2026-12-19T10-02-00",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-2",
                    role: "dev",
                    event: "llm_round",
                    detail: "round 2, cache 0%, no price",
                    model: "local:model",
                    input_tokens: 500,
                    output_tokens: 100,
                    total_tokens: 600,
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-02-05",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-2",
                    role: "dev",
                    event: "auto_approved",
                    tool: "run_oracle",
                    detail: "full: cargo test\n--nocapture, please",
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-02-10",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-2",
                    role: "dev",
                    event: "tool_call",
                    tool: "run_read",
                    detail: r#"{"command":"cat a.rs"}"#,
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-02-11",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-2",
                    role: "dev",
                    event: "tool_result",
                    tool: "run_read",
                    detail: r#"{"error":"Command not run: truncated message here"#,
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-02-15",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-2",
                    role: "dev",
                    event: "tool_call",
                    tool: "edit_file",
                    detail: r#"{"path":"src/lib.rs"}"#,
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-02-16",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-2",
                    role: "dev",
                    event: "tool_result",
                    tool: "edit_file",
                    detail: r#"{"ok":true}"#,
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-02-20",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4 (Build)",
                    subject: "D-1/T-2",
                    role: "dev",
                    event: "llm_retry",
                    detail: "attempt 1/3 — transient error: 429 — retrying in 500ms",
                    model: "mistral:large",
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-02-25",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 5 (Review)",
                    subject: "D-1",
                    role: "harness",
                    event: "user_decision",
                    detail: "corrective deliverable",
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T10-02-30",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 5 (Review)",
                    subject: "D-1",
                    role: "harness",
                    event: "rss_kb",
                    detail: "review_start: 204800",
                    ..Default::default()
                },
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
            &ActivityRow {
                lane: "build",
                phase: "Phase 4 (Build)",
                subject: "D-1/T-1",
                role: "dev",
                event: "tool_result",
                tool: "run_read",
                detail: "{\"error\":\"boom \x1b]0;pwn\x07 \x1b[31mred\x1b[0m\"}",
                ..Default::default()
            },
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
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4",
                    subject: "D-1",
                    role: "dev",
                    event: "tool_call",
                    tool: "run_read",
                    ..Default::default()
                },
            ),
            activity_row(
                "2026-12-19T12-30-45",
                &ActivityRow {
                    lane: "build",
                    phase: "Phase 4",
                    subject: "D-1",
                    role: "dev",
                    event: "tool_call",
                    tool: "run_read",
                    ..Default::default()
                },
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
            &ActivityRow {
                lane: "plan",
                phase: "Phase 3 (Plan)",
                subject: "I-2",
                role: "explorer",
                event: "llm_round",
                detail: "round 0, cache 0%",
                model: "mistral:nano",
                input_tokens: 34500,
                output_tokens: 100,
                total_tokens: 34600,
                cost_usd: 0.0040,
                ..Default::default()
            },
        ),
        activity_row(
            "2026-12-19T12-55-20",
            &ActivityRow {
                lane: "plan",
                phase: "Phase 3 (Plan)",
                subject: "I-2",
                role: "explorer",
                event: "llm_round",
                detail: "round 1, cache 0%",
                model: "mistral:nano",
                input_tokens: 20000,
                output_tokens: 50,
                total_tokens: 20050,
                cost_usd: 0.0020,
                ..Default::default()
            },
        ),
        // Outliner: exact compress delta from X to Y tokens.
        activity_row(
            "2026-12-19T13-00-00",
            &ActivityRow {
                lane: "build",
                phase: "Phase 4 (Build)",
                subject: "D-1/T-1",
                role: "outliner",
                event: "compress",
                detail: "compressed session from 35000 to 18000 tokens (-17000 tokens, threshold 32000)",
                model: "mistral:nano",
                ..Default::default()
            },
        ),
        activity_row(
            "2026-12-19T13-00-10",
            &ActivityRow {
                lane: "build",
                phase: "Phase 4 (Build)",
                subject: "D-1/T-1",
                role: "outliner",
                event: "llm_round",
                detail: "round 2, cache 80%",
                model: "mistral:nano",
                input_tokens: 10000,
                cached_tokens: 8000,
                output_tokens: 100,
                total_tokens: 10100,
                cost_usd: 0.0010,
                ..Default::default()
            },
        ),
        // One informational "not created yet" and one real error.
        activity_row(
            "2026-12-19T12-42-28",
            &ActivityRow {
                lane: "design",
                phase: "Phase 1 (Spec)",
                role: "_specifier",
                event: "tool_result",
                tool: "read_review",
                detail: r#"{"error":"`review.md` has not been created yet — it will be created automatically on entering Phase 5 (Review). Do not block on it."}"#,
                ..Default::default()
            },
        ),
        activity_row(
            "2026-12-19T12-42-37",
            &ActivityRow {
                lane: "design",
                phase: "Phase 1 (Spec)",
                role: "_explorer",
                event: "tool_result",
                tool: "run_read",
                detail: r#"{"error":"Command not run: `.gitignore` is a dotfile"}"#,
                ..Default::default()
            },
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
            &ActivityRow {
                lane: "plan",
                phase: "Phase 3 (Plan)",
                subject: "I-1",
                role: "planner",
                event: "llm_round",
                detail: "round 0, cache 0%",
                model: "m",
                input_tokens: 10000,
                output_tokens: 10,
                total_tokens: 10010,
                cost_usd: 0.001,
                ..Default::default()
            },
        ),
        activity_row(
            "2026-12-19T12-00-03",
            &ActivityRow {
                lane: "plan",
                phase: "Phase 3 (Plan)",
                subject: "I-1",
                role: "planner",
                event: "llm_round",
                detail: "ok",
                model: "m",
                input_tokens: 4000,
                output_tokens: 10,
                total_tokens: 4010,
                ..Default::default()
            },
        ),
        // Malformed measured compress row: must NOT count as a measured delta.
        activity_row(
            "2026-12-19T12-00-04",
            &ActivityRow {
                lane: "plan",
                phase: "Phase 3 (Plan)",
                subject: "I-1",
                role: "planner",
                event: "compress",
                detail: "compressed session from 4000 to bad tokens (threshold 3000)",
                model: "m",
                ..Default::default()
            },
        ),
        activity_row(
            "2026-12-19T12-00-05",
            &ActivityRow {
                lane: "plan",
                phase: "Phase 3 (Plan)",
                subject: "I-1",
                role: "planner",
                event: "llm_round",
                detail: "round 2, cache 0%, no price",
                model: "m",
                input_tokens: 2000,
                output_tokens: 10,
                total_tokens: 2010,
                ..Default::default()
            },
        ),
        // Mixed priced/unpriced role `dev` so table overflow (limit=2) and `0.0020*` are covered.
        activity_row(
            "2026-12-19T12-00-06",
            &ActivityRow {
                lane: "build",
                phase: "Phase 4 (Build)",
                subject: "D-1/T-1",
                role: "dev",
                event: "llm_round",
                detail: "round 0, cache 0%, no price",
                model: "m",
                input_tokens: 5000,
                output_tokens: 10,
                total_tokens: 5010,
                ..Default::default()
            },
        ),
        activity_row(
            "2026-12-19T12-00-09",
            &ActivityRow {
                lane: "build",
                phase: "Phase 4 (Build)",
                subject: "D-1/T-1",
                role: "dev",
                event: "llm_round",
                detail: "round 0, cache 0%",
                model: "m",
                input_tokens: 1000,
                output_tokens: 10,
                total_tokens: 1010,
                cost_usd: 0.002,
                ..Default::default()
            },
        ),
        // Long role name to verify ellipsis truncation and table overflow with limit=2.
        activity_row(
            "2026-12-19T12-00-10",
            &ActivityRow {
                lane: "build",
                phase: "Phase 4 (Build)",
                subject: "D-1/T-2",
                role: "very_long_custom_agent_name",
                event: "llm_round",
                detail: "round 1, cache 0%",
                model: "m",
                input_tokens: 3000,
                output_tokens: 10,
                total_tokens: 3010,
                cost_usd: 0.010,
                ..Default::default()
            },
        ),
        // Real error containing "has not been created yet" must NOT be treated as informational.
        activity_row(
            "2026-12-19T12-00-11",
            &ActivityRow {
                lane: "build",
                phase: "Phase 4 (Build)",
                subject: "D-1/T-2",
                role: "_dev",
                event: "tool_result",
                tool: "run_read",
                detail: r#"{"error":"Command not run: `has not been created yet` cannot be read: No such file or directory"}"#,
                ..Default::default()
            },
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
            &ActivityRow {
                lane: "plan",
                phase: "Phase 3",
                subject: "I-1",
                role: "free_role",
                event: "llm_round",
                detail: "round 0, cache 0%, no price",
                model: "m",
                input_tokens: 1000,
                output_tokens: 10,
                total_tokens: 1010,
                ..Default::default()
            },
        ),
    ];
    let log2 = dir.join("unpriced.csv");
    fs::write(&log2, format!("{}\n", unpriced_row.join("\n"))).unwrap();
    let text2 = format_text(&summarize_files(&[log2]).unwrap(), 10);
    assert!(text2.contains("n/a"), "{text2}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn normalized_efficiency_excludes_idle_gaps_and_normalizes_by_units() {
    let dir = temp_dir("normalized-efficiency");
    let lines = [
        ACTIVITY_HEADER.to_string(),
        activity_row(
            "2026-12-28T10-00-00",
            &ActivityRow {
                lane: "build",
                phase: "Phase 4",
                subject: "D-1/T-1",
                role: "PenDev",
                event: "llm_round",
                detail: "round 1",
                model: "m",
                input_tokens: 1000,
                output_tokens: 100,
                total_tokens: 1100,
                cost_usd: 0.01,
                ..Default::default()
            },
        ),
        // 60s active gap (included)
        activity_row(
            "2026-12-28T10-01-00",
            &ActivityRow {
                lane: "build",
                phase: "Phase 4",
                subject: "D-1/trim",
                role: "PenTrim",
                event: "llm_round",
                detail: "round 1",
                model: "m",
                input_tokens: 1000,
                output_tokens: 100,
                total_tokens: 1100,
                cost_usd: 0.02,
                ..Default::default()
            },
        ),
        // 15m idle gap (excluded)
        activity_row(
            "2026-12-28T10-16-00",
            &ActivityRow {
                lane: "review",
                phase: "Phase 5",
                subject: "D-2/T-2",
                role: "PenCare",
                event: "llm_round",
                detail: "round 1",
                model: "m",
                input_tokens: 1000,
                output_tokens: 100,
                total_tokens: 1100,
                cost_usd: 0.03,
                ..Default::default()
            },
        ),
    ];
    let log = dir.join("logs.csv");
    fs::write(&log, format!("{}\n", lines.join("\n"))).unwrap();
    fs::write(
        dir.join("specs.toml"),
        "[OBJ-1]\ntitle = \"a\"\n\n[OBJ-2]\ntitle = \"b\"\n",
    )
    .unwrap();
    let text = super::format::summarize_dir(&dir).unwrap().unwrap();
    assert!(
        text.contains("Active: 1m 00s (1 idle gap(s) > 2m: 15m 00s)")
            || text.contains("Active: 1m00s (1 idle gap(s) > 2m: 15m00s)"),
        "{text}"
    );
    assert!(
        text.contains("Throughput: $0.0600/min | 3.0 rounds/min"),
        "{text}"
    );
    assert!(text.contains("Objective"), "{text}");
    assert!(text.contains("Deliverable        2"), "{text}");
    assert!(text.contains("Task               2"), "{text}");
    assert!(text.contains("By phase (per OBJ):"), "{text}");
    assert!(text.contains("$ 0.0150/OBJ"), "{text}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn not_created_yet_status_is_counted_without_tool_error() {
    let dir = temp_dir("not-created-status");
    let lines = [
        ACTIVITY_HEADER.to_string(),
        activity_row(
            "2026-12-28T10-00-00",
            &ActivityRow {
                lane: "design",
                phase: "Phase 1",
                role: "PenSearch",
                event: "tool_result",
                tool: "read_architecture",
                detail: r#"{"file":"architecture.md","status":"not_created_yet","phase":"Phase 3"}"#,
                ..Default::default()
            },
        ),
    ];
    let log = dir.join("logs.csv");
    fs::write(&log, format!("{}\n", lines.join("\n"))).unwrap();
    let summary = summarize_files(&[log]).unwrap();
    assert_eq!(summary.not_created_yet, 1);
    assert_eq!(summary.total_errors, 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_fates_of_outlines_are_counted() {
    let mut rows = String::from(
        "timestamp,lane,phase,subject,role,event,tool,detail,model,input_tokens,cached_tokens,output_tokens,total_tokens,cost_usd\n",
    );
    for (event, detail) in [
        ("trace_full", "no outline yet"),
        ("trace_moved", "a.rs"),
        ("trace_waited", "12s"),
        ("trace_moved", "b.rs"),
        ("trace_waited", "3s"),
    ] {
        rows += &format!(
            "2027-01-01T02-18-16,build,Phase 4 (Build),D-1/T-1,PenTrace,{event},,{detail},,0,0,0,0,0.0\n"
        );
    }
    let dir = std::env::temp_dir().join(format!("penpen-fates-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("logs.csv");
    std::fs::write(&path, rows).unwrap();
    let text = format_text(&summarize_files(&[path]).unwrap(), 5);
    let line = "Outlines when their task started: moved=2, full=1 | waited for PenTrace: 15s";
    assert!(text.contains(line), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}
