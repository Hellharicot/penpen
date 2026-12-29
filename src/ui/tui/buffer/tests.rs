use super::circuit::CircuitBuffer;
use super::types::{CopyLine, format_elapsed};
use super::wrap::display_width;
use crate::base::style::Palette;
use crate::ui::tui::event::StreamChunk;

use ratatui::text::Line as RatLine;

#[test]
fn streams_thinking_and_answer_and_toggles_reasoning_visibility() {
    let mut buf = CircuitBuffer::default();
    buf.stream_start();
    buf.stream_chunk(StreamChunk::Thinking("step 1\nstep 2".into()));
    buf.stream_chunk(StreamChunk::Text("Hello **world**".into()));
    buf.stream_end();

    let palette = Palette::default();
    let shown = buf.render_lines(80, 60, &palette, true, true);
    let shown_text: String = shown
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(shown_text.contains("step 1"));
    assert!(shown_text.contains("Hello world"));

    let folded = buf.render_lines(80, 60, &palette, true, false);
    let folded_text: String = folded
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!folded_text.contains("step 1"));
    assert!(folded_text.contains("2 lines"));
    assert!(folded_text.contains("Hello world"));
}

#[test]
fn tracks_unread_and_scroll_position() {
    let mut buf = CircuitBuffer::default();
    buf.bump_unread(false);
    buf.bump_unread(false);
    assert_eq!(buf.unread, 2);
    buf.mark_read();
    assert_eq!(buf.unread, 0);

    buf.scroll_up(5);
    assert_eq!(buf.scroll_from_bottom, 5);
    buf.scroll_down(2);
    assert_eq!(buf.scroll_from_bottom, 3);
    buf.push_user("new".into());
    assert_eq!(buf.scroll_from_bottom, 0);
}

#[test]
fn renders_user_prompt_as_right_aligned_colored_chat_block() {
    let mut buf = CircuitBuffer::default();
    buf.push_user("Hello PenPen, this is a user message that wraps cleanly across lines.".into());
    let palette = Palette::default();
    let lines = buf.render_lines(60, 40, &palette, true, true);
    // Trailing blank line after the block
    assert!(lines.len() >= 3);
    let block_lines = &lines[..lines.len() - 1];
    for line in block_lines {
        let rendered = line.to_string();
        assert_eq!(display_width(&rendered), 60);
        assert!(rendered.starts_with(&" ".repeat(20)));
        assert!(rendered[20..].starts_with("▌ "));
        // Every span inside the block carries the colored background.
        for span in &line.spans[1..] {
            assert_eq!(span.style.bg, Some(ratatui::style::Color::DarkGray));
        }
    }
}

#[test]
fn renders_fenced_code_inside_a_bordered_code_block() {
    let mut buf = CircuitBuffer::default();
    buf.stream_start();
    buf.stream_chunk(StreamChunk::Text(
        "Here is code:\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nDone.".into(),
    ));
    buf.stream_end();
    let palette = Palette::default();
    let lines = buf.render_lines(50, 35, &palette, true, true);
    let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();
    assert!(
        texts
            .iter()
            .any(|l| l.starts_with("╭─ rust ") && l.ends_with('╮')),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|l| l.starts_with("│ fn main()") && l.ends_with(" │")),
        "{texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|l| l.starts_with("╰─") && l.ends_with('╯')),
        "{texts:?}"
    );
    assert!(texts.iter().all(|l| display_width(l) <= 50), "{texts:?}");
    let code_line = lines
        .iter()
        .find(|l| l.to_string().starts_with("│ fn main()"))
        .unwrap();
    assert!(
        code_line
            .spans
            .iter()
            .all(|s| s.style.bg == Some(ratatui::style::Color::Black))
    );
}

#[test]
fn renders_unclosed_streaming_code_block_and_respects_no_color() {
    let mut buf = CircuitBuffer::default();
    buf.stream_start();
    buf.stream_chunk(StreamChunk::Text("```python\nprint(1)".into()));
    let palette = Palette::default();

    // Still streaming: unclosed code block renders incrementally without crashing.
    let streaming_lines = buf.render_lines(40, 30, &palette, true, true);
    let texts: Vec<String> = streaming_lines.iter().map(ToString::to_string).collect();
    assert!(
        texts.iter().any(|l| l.starts_with("╭─ python ")),
        "{texts:?}"
    );
    assert!(texts.iter().any(|l| l.contains("print(1)")), "{texts:?}");
    assert!(
        texts.iter().any(|l| l.starts_with("╰─") && l.contains("…")),
        "{texts:?}"
    );

    // Closing chunk updates the cached render cleanly.
    buf.stream_chunk(StreamChunk::Text("\n```".into()));
    buf.stream_end();
    let closed_no_color = buf.render_lines(40, 30, &palette, false, true);
    for line in &closed_no_color {
        for span in &line.spans {
            assert_eq!(span.style.bg, None);
            assert_eq!(span.style.fg, None);
        }
    }
}

#[test]
fn indents_every_wrapped_line_of_reasoning_and_tool_calls() {
    use crate::base::icons::TOOLS;
    use crate::domain::ui_port::Message;

    let mut buf = CircuitBuffer::default();
    buf.stream_start();
    buf.stream_chunk(StreamChunk::Thinking(
        "The user just sent a period and there is no clear request so I should greet them briefly."
            .into(),
    ));
    buf.stream_end();
    buf.push_message(Message::ToolCall {
        name: "run_read".into(),
        detail: "rg --line-number --context 3 some_long_pattern src/tui/buffer.rs".into(),
    });

    let palette = Palette::default();
    let lines = buf.render_lines(36, 28, &palette, true, true);
    let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();

    // Reasoning header followed by multiple wrapped lines, EVERY ONE indented with "  │ ".
    let r_idx = texts.iter().position(|l| l.contains("Reasoning")).unwrap();
    let mut r_body = Vec::new();
    for l in &texts[r_idx + 1..] {
        if l.is_empty() {
            break;
        }
        r_body.push(l.as_str());
    }
    assert!(r_body.len() >= 2, "expected wrapped reasoning: {r_body:?}");
    assert!(r_body.iter().all(|l| l.starts_with("  │ ")), "{r_body:?}");

    // Tool call header on its own line (with live timer), followed by wrapped command lines all indented with "  │ ".
    let t_idx = texts
        .iter()
        .position(|l| l.starts_with(&format!("▾ {TOOLS} run_read")))
        .expect("tool header line");
    let t_body: Vec<&str> = texts[t_idx + 1..].iter().map(String::as_str).collect();
    assert!(
        t_body.len() >= 2,
        "expected wrapped tool detail: {t_body:?}"
    );
    assert!(t_body.iter().all(|l| l.starts_with("  │ ")), "{t_body:?}");
}

#[test]
fn folds_and_unfolds_tool_calls_and_reasoning_by_visual_line() {
    use crate::base::icons::{REASONING, TOOLS};
    use crate::domain::ui_port::Message;

    let mut buf = CircuitBuffer::default();
    buf.stream_start();
    buf.stream_chunk(StreamChunk::Thinking(
        "step A
step B"
            .into(),
    ));
    buf.stream_chunk(StreamChunk::Text("Result".into()));
    buf.stream_end();
    buf.push_message(Message::ToolCall {
        name: "run_read".into(),
        detail: "line 1
line 2"
            .into(),
    });
    buf.push_message(Message::ToolCall {
        name: "ping".into(),
        detail: String::new(),
    });

    let palette = Palette::default();
    let lines = buf.render_lines(60, 40, &palette, true, true);
    let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();
    let r_line = texts
        .iter()
        .position(|l| l.starts_with(&format!("▾ {REASONING} Reasoning")))
        .expect("reasoning header");
    let t_line = texts
        .iter()
        .position(|l| l.starts_with(&format!("▾ {TOOLS} run_read")))
        .expect("tool header");
    assert!(
        texts
            .iter()
            .any(|l| l.starts_with(&format!("  {TOOLS} ping")))
    );

    // Toggle tool call -> folded with ▸ and line count.
    assert!(buf.toggle_fold_at_visual_line(t_line, true));
    let after_tool_fold: Vec<String> = buf
        .render_lines(60, 40, &palette, true, true)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        after_tool_fold
            .iter()
            .any(|l| l.starts_with(&format!("▸ {TOOLS} run_read (2 lines)")))
    );
    assert!(!after_tool_fold.iter().any(|l| l.contains("line 1")));

    // Toggle reasoning -> folded independently while tool stays folded.
    assert!(buf.toggle_fold_at_visual_line(r_line, true));
    let after_both: Vec<String> = buf
        .render_lines(60, 40, &palette, true, true)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        after_both
            .iter()
            .any(|l| l.starts_with(&format!("▸ {REASONING} Reasoning")))
    );
    assert!(!after_both.iter().any(|l| l.contains("step A")));
    assert!(
        after_both
            .iter()
            .any(|l| l.starts_with(&format!("▸ {TOOLS} run_read (2 lines)")))
    );
}

#[test]
fn user_block_defaults_to_non_blue_bar_and_respects_custom_ui_palette() {
    use std::collections::HashMap;

    let mut buf = CircuitBuffer::default();
    buf.push_user("Hello".into());

    // Default palette: user bar uses terminal default (no forced blue).
    let default_palette = Palette::default();
    let lines = buf.render_lines(50, 30, &default_palette, true, true);
    let bar_span = &lines[0].spans[1];
    assert_eq!(bar_span.content, "▌ ");
    assert_eq!(bar_span.style.fg, None);

    // Custom ui colors take effect immediately.
    let ui = HashMap::from([
        ("user_bar".into(), "green".into()),
        ("user_bg".into(), "black".into()),
        ("user_text".into(), "yellow".into()),
    ]);
    let custom = Palette::from_config(&HashMap::from([("ui".into(), ui)])).unwrap();
    let custom_lines = buf.render_lines(50, 30, &custom, true, true);
    assert_eq!(
        custom_lines[0].spans[1].style.fg,
        Some(ratatui::style::Color::Green)
    );
    assert_eq!(
        custom_lines[0].spans[1].style.bg,
        Some(ratatui::style::Color::Black)
    );
    assert_eq!(
        custom_lines[0].spans[2].style.fg,
        Some(ratatui::style::Color::Yellow)
    );
}

#[test]
fn tracks_reply_and_tool_elapsed_durations() {
    use crate::domain::ui_port::Message;
    use std::time::Duration;

    assert_eq!(format_elapsed(Duration::from_millis(450)), "0.5s");
    assert_eq!(format_elapsed(Duration::from_secs(14)), "14s");
    assert_eq!(format_elapsed(Duration::from_secs(75)), "1m 15s");

    let mut buf = CircuitBuffer::default();
    buf.stream_start();
    buf.stream_chunk(StreamChunk::Thinking("hmm".into()));
    assert_eq!(buf.live_stream_status().map(|(s, _)| s), Some("Thinking"));
    buf.stream_chunk(StreamChunk::Text("answer".into()));
    assert_eq!(buf.live_stream_status().map(|(s, _)| s), Some("Responding"));
    buf.stream_end();
    assert!(buf.live_stream_status().is_none());

    buf.push_message(Message::ToolCall {
        name: "run_read".into(),
        detail: "ls".into(),
    });
    assert_eq!(
        buf.active_tools()
            .into_iter()
            .map(|(n, _)| n)
            .collect::<Vec<_>>(),
        vec!["run_read"]
    );
    let palette = Palette::default();
    let running_lines: Vec<String> = buf
        .render_lines(60, 40, &palette, true, true)
        .iter()
        .map(ToString::to_string)
        .collect();
    let hourglass = crate::base::icons::HOURGLASS.to_string();
    let clock = crate::base::icons::CLOCK.to_string();
    assert!(
        running_lines
            .iter()
            .any(|l| l.contains("run_read") && l.contains(&hourglass)),
        "{running_lines:?}"
    );
    assert!(
        running_lines.iter().any(|l| l.contains(&clock)),
        "{running_lines:?}"
    );

    buf.push_message(Message::ToolCall {
        name: "ask_pensearch".into(),
        detail: "q".into(),
    });
    assert_eq!(
        buf.active_tools()
            .into_iter()
            .map(|(n, _)| n)
            .collect::<Vec<_>>(),
        vec!["run_read", "ask_pensearch"]
    );
    buf.tool_end();

    buf.tool_end();
    assert!(buf.active_tools().is_empty());
    let done_lines: Vec<String> = buf
        .render_lines(60, 40, &palette, true, true)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        done_lines
            .iter()
            .any(|l| l.contains("run_read") && !l.contains(&hourglass) && l.contains("s)")),
        "{done_lines:?}"
    );
}

#[test]
fn mood_message_uses_icon_without_mascot_head_in_events() {
    use crate::base::icons::OK;
    use crate::domain::ui_port::Message;
    use crate::ui::mascot::Eye;

    let mut buf = CircuitBuffer::default();
    buf.push_message(Message::Mood {
        eye: Eye::Happy,
        fallback: OK,
        text: "deliverable D-1 reviewed.".into(),
    });
    let palette = Palette::default();
    let rendered: String = buf
        .render_lines(60, 40, &palette, true, true)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains(&format!("{OK} deliverable D-1 reviewed.")),
        "{rendered}"
    );
    assert!(
        !rendered.contains("*;;,"),
        "must not draw mascot crest: {rendered}"
    );
    assert!(
        !rendered.contains("( ^ >"),
        "must not draw mascot head: {rendered}"
    );
}

#[test]
fn scroll_stays_anchored_when_scrolled_up_and_new_lines_arrive() {
    let mut buf = CircuitBuffer::default();
    // Start at bottom with 50 lines in a 20-line viewport (max_scroll = 30).
    assert_eq!(buf.resolve_scroll_top(50, 20, 80), 30);
    // Auto-follows bottom when at scroll_from_bottom == 0.
    assert_eq!(buf.resolve_scroll_top(55, 20, 80), 35);

    // User scrolls up 10 lines -> scroll_top = 25.
    buf.scroll_up(10);
    assert_eq!(buf.resolve_scroll_top(55, 20, 80), 25);

    // Streaming adds 7 new lines -> viewport MUST NOT move down (stays at 25).
    assert_eq!(buf.resolve_scroll_top(62, 20, 80), 25);
    assert_eq!(buf.scroll_from_bottom, 17);

    // Another 12 lines arrive -> viewport still pinned at 25.
    assert_eq!(buf.resolve_scroll_top(74, 20, 80), 25);
    assert_eq!(buf.scroll_from_bottom, 29);

    // Returning to bottom resumes auto-follow.
    buf.scroll_to_bottom();
    assert_eq!(buf.resolve_scroll_top(74, 20, 80), 54);
    assert_eq!(buf.resolve_scroll_top(80, 20, 80), 60);
}

#[test]
fn compressed_history_renders_with_distinct_gutter_and_foldable_summary() {
    use crate::domain::ui_port::Message;

    let mut buf = CircuitBuffer::default();
    buf.push_message(Message::HistoryDivider {
        label: "Compressed history (1 turn)".into(),
        compressed: true,
    });
    buf.push_message(Message::HistoryUser {
        text: "old prompt".into(),
        compressed: true,
    });
    buf.push_message(Message::HistoryAssistant {
        thinking: String::new(),
        answer: "old reply".into(),
        compressed: true,
    });
    buf.push_message(Message::HistoryCompressedSummary(
        "- INTENT: keep history".into(),
    ));
    buf.push_message(Message::HistoryDivider {
        label: "Active context (1 turn)".into(),
        compressed: false,
    });
    buf.push_message(Message::HistoryUser {
        text: "active prompt".into(),
        compressed: false,
    });

    let palette = Palette::default();
    let lines: Vec<String> = buf
        .render_lines(60, 40, &palette, true, true)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("┆ ") && l.contains("old prompt")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("┆ ") && l.contains("old reply")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("Compressed summary")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| !l.starts_with("┆ ") && l.contains("active prompt")),
        "{lines:?}"
    );
}

#[test]
fn incremental_render_cache_handles_extras_streaming_empty_pop_and_folds() {
    use crate::domain::ui_port::Message;

    let palette = Palette::default();
    let mut buf = CircuitBuffer::default();
    buf.push_user("hello".into());
    buf.push_message(Message::ToolCall {
        name: "run_read".into(),
        detail: "line1\nline2".into(),
    });
    buf.tool_end();
    buf.ensure_rendered(60, 40, &palette, true, true);
    let base_count = buf.rendered_line_count();
    let base_copy_len = buf.last_copy_lines.len();
    assert_eq!(base_count, base_copy_len);

    // Repeated transient spinner lines must replace, never accumulate.
    let extra_rat = vec![RatLine::from("spinner")];
    let extra_copy = vec![CopyLine::chrome("spinner".into())];
    buf.set_extra_copy_lines(&extra_copy);
    buf.set_extra_copy_lines(&extra_copy);
    assert_eq!(buf.last_copy_lines.len(), base_copy_len + 1);
    let slice = buf.rendered_slice_with_extras(base_count.saturating_sub(1), 3, &extra_rat);
    assert_eq!(slice.last().unwrap().to_string(), "spinner");

    // Cache hit clears stale transient copy lines before returning.
    buf.ensure_rendered(60, 40, &palette, true, true);
    assert_eq!(buf.last_copy_lines.len(), base_copy_len);

    // Empty streaming reply popped by stream_end leaves rendered lines unchanged.
    buf.stream_start();
    buf.ensure_rendered(60, 40, &palette, true, true);
    buf.stream_end();
    buf.ensure_rendered(60, 40, &palette, true, true);
    assert_eq!(buf.rendered_line_count(), base_count);

    // Streaming text and fold toggle invalidate only what changed.
    buf.stream_chunk(StreamChunk::Text("reply".into()));
    buf.stream_end();
    buf.ensure_rendered(60, 40, &palette, true, true);
    let with_reply = buf.rendered_line_count();
    assert!(with_reply > base_count);
    let tool_anchor = buf.fold_anchors[0].0;
    assert!(buf.toggle_fold_at_visual_line(tool_anchor, true));
    buf.ensure_rendered(60, 40, &palette, true, true);
    assert!(buf.rendered_line_count() < with_reply);
    assert_eq!(buf.last_copy_lines.len(), buf.rendered_line_count());

    // set_all_tools_folded unfolds again.
    buf.set_all_tools_folded(false);
    buf.ensure_rendered(60, 40, &palette, true, true);
    assert_eq!(buf.rendered_line_count(), with_reply);

    // Partial invalidation keeps later fold anchors aligned with rendered lines.
    buf.stream_start();
    buf.stream_chunk(StreamChunk::Thinking("step 1\nstep 2".into()));
    buf.stream_chunk(StreamChunk::Text("final".into()));
    buf.stream_end();
    buf.ensure_rendered(60, 40, &palette, true, true);
    assert_eq!(buf.fold_anchors.len(), 2);
    let before_fold_total = buf.rendered_line_count();
    let before_second_anchor = buf.fold_anchors[1].0;
    assert!(buf.toggle_fold_at_visual_line(buf.fold_anchors[0].0, true));
    buf.ensure_rendered(60, 40, &palette, true, true);
    let folded_delta = before_fold_total - buf.rendered_line_count();
    assert!(folded_delta > 0);
    assert_eq!(buf.fold_anchors[1].0, before_second_anchor - folded_delta);
    assert_eq!(buf.last_copy_lines.len(), buf.rendered_line_count());
}
