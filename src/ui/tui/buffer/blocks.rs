use super::super::style::{to_ratatui_lines, to_ratatui_style};
use super::types::{CopyLine, RenderedLine};
use super::wrap::{display_width, wrap_line};
use crate::base::style::{Color, Palette, Role, Style};
use crate::ui::render::{MarkdownRender, RenderOptions, WrapJoin, highlight_code_lines};

use ratatui::style::Style as RatStyle;
use ratatui::text::{Line as RatLine, Span as RatSpan};

use std::time::{Duration, Instant};

use super::super::event::StreamChunk;

enum AnswerSegment<'a> {
    Markdown(Vec<&'a str>),
    CodeBlock {
        lang: &'a str,
        lines: Vec<&'a str>,
        closed: bool,
    },
}

fn split_code_blocks(text: &str) -> Vec<AnswerSegment<'_>> {
    let mut segments: Vec<AnswerSegment<'_>> = Vec::new();
    let mut md_lines: Vec<&str> = Vec::new();
    let mut in_code: Option<(&str, &str, Vec<&str>)> = None;

    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if let Some((fence_char, lang, mut code_lines)) = in_code.take() {
            if trimmed.starts_with(fence_char)
                && trimmed
                    .trim_end()
                    .chars()
                    .all(|c| c == fence_char.chars().next().unwrap())
            {
                segments.push(AnswerSegment::CodeBlock {
                    lang,
                    lines: code_lines,
                    closed: true,
                });
            } else {
                code_lines.push(line);
                in_code = Some((fence_char, lang, code_lines));
            }
            continue;
        }
        if let Some(fence) = ["```", "~~~"].iter().find(|f| trimmed.starts_with(**f)) {
            if !md_lines.is_empty() {
                segments.push(AnswerSegment::Markdown(std::mem::take(&mut md_lines)));
            }
            let lang = trimmed[fence.len()..].trim();
            in_code = Some((*fence, lang, Vec::new()));
        } else {
            md_lines.push(line);
        }
    }

    if let Some((_, lang, code_lines)) = in_code {
        segments.push(AnswerSegment::CodeBlock {
            lang,
            lines: code_lines,
            closed: false,
        });
    } else if !md_lines.is_empty() {
        segments.push(AnswerSegment::Markdown(md_lines));
    }
    segments
}

pub(super) struct ReplyChunkTarget<'a> {
    pub(super) streaming: &'a mut bool,
    pub(super) thinking: &'a mut String,
    pub(super) answer: &'a mut String,
    pub(super) started_at: Instant,
    pub(super) thinking_started: &'a mut Option<Instant>,
    pub(super) thinking_duration: &'a mut Option<Duration>,
    pub(super) finished_duration: &'a mut Option<Duration>,
}

pub(super) fn apply_stream_chunk(chunk: StreamChunk, target: ReplyChunkTarget<'_>) {
    match chunk {
        StreamChunk::Thinking(text) => {
            target.thinking_started.get_or_insert_with(Instant::now);
            target.thinking.push_str(&text);
        }
        StreamChunk::Text(text) => {
            finish_thinking_timer(target.thinking_duration, *target.thinking_started);
            target.answer.push_str(&text);
        }
        StreamChunk::Done => {
            *target.streaming = false;
            finish_thinking_timer(target.thinking_duration, *target.thinking_started);
            if target.finished_duration.is_none() {
                *target.finished_duration = Some(target.started_at.elapsed());
            }
        }
    }
}

fn finish_thinking_timer(
    thinking_duration: &mut Option<Duration>,
    thinking_started: Option<Instant>,
) {
    if thinking_duration.is_none()
        && let Some(ts) = thinking_started
    {
        *thinking_duration = Some(ts.elapsed());
    }
}

pub(super) fn wrap_line_rendered(
    line: RatLine<'static>,
    max_width: usize,
    first_content_start: usize,
    first_wrap_join: WrapJoin,
) -> Vec<RenderedLine> {
    wrap_line(line, max_width)
        .into_iter()
        .enumerate()
        .map(|(idx, rat)| {
            let text = rat.to_string();
            let w = display_width(&text);
            let (content_start, wrap_join) = if idx == 0 {
                (first_content_start.min(w), first_wrap_join)
            } else {
                (0, WrapJoin::Direct)
            };
            RenderedLine {
                rat,
                copy: CopyLine::with_bounds(text, content_start, w, wrap_join),
            }
        })
        .collect()
}

fn render_markdown_segment(
    md_lines: &[&str],
    max_w: usize,
    palette: &Palette,
    color: bool,
    out: &mut Vec<RenderedLine>,
) {
    let text = md_lines.join("\n");
    let opts = RenderOptions::new(palette.clone(), Some(max_w.to_string()), false, color);
    let Ok(mut md) = MarkdownRender::init(opts) else {
        for raw in md_lines {
            out.extend(wrap_line_rendered(
                RatLine::from(raw.to_string()),
                max_w,
                0,
                WrapJoin::Newline,
            ));
        }
        return;
    };
    for item in md.render_styled_wrapped(&text) {
        let rat = to_ratatui_lines(&[item.line], palette, color)
            .into_iter()
            .next()
            .unwrap_or_default();
        if item.chrome_only {
            for r in wrap_line(rat, max_w) {
                out.push(RenderedLine::chrome(r));
            }
        } else {
            out.extend(wrap_line_rendered(
                rat,
                max_w,
                item.content_start,
                item.wrap_join,
            ));
        }
    }
}

fn paint_code_box_spans(
    spans: Vec<RatSpan<'static>>,
    bg: Option<ratatui::style::Color>,
) -> Vec<RatSpan<'static>> {
    let Some(bg) = bg else {
        return spans;
    };
    spans
        .into_iter()
        .map(|mut span| {
            span.style = span.style.bg(bg);
            span
        })
        .collect()
}

pub(super) fn render_markdown_with_code_boxes(
    answer: &str,
    max_w: usize,
    palette: &Palette,
    color: bool,
    out: &mut Vec<RenderedLine>,
) {
    for segment in split_code_blocks(answer) {
        match segment {
            AnswerSegment::Markdown(md_lines) => {
                render_markdown_segment(&md_lines, max_w, palette, color, out);
            }
            AnswerSegment::CodeBlock {
                lang,
                lines,
                closed,
            } => {
                render_code_box(lang, &lines, closed, max_w, palette, color, out);
            }
        }
    }
}

fn push_code_box_body(
    rat_lines: Vec<RatLine<'static>>,
    inner_w: usize,
    border_style: RatStyle,
    fill_style: RatStyle,
    out: &mut Vec<RenderedLine>,
) {
    if rat_lines.is_empty() {
        let rat = RatLine::from(vec![
            RatSpan::styled("│ ", border_style),
            RatSpan::styled(" ".repeat(inner_w), fill_style),
            RatSpan::styled(" │", border_style),
        ]);
        out.push(RenderedLine::with_bounds(rat, 2, 2, WrapJoin::Newline));
        return;
    }
    for rline in rat_lines {
        for (wrap_idx, wrapped) in wrap_line(rline, inner_w).into_iter().enumerate() {
            let w: usize = wrapped
                .spans
                .iter()
                .map(|s| display_width(s.content.as_ref()))
                .sum();
            let pad = inner_w.saturating_sub(w);
            let mut spans = Vec::with_capacity(wrapped.spans.len() + 3);
            spans.push(RatSpan::styled("│ ", border_style));
            spans.extend(paint_code_box_spans(wrapped.spans, fill_style.bg));
            if pad > 0 {
                spans.push(RatSpan::styled(" ".repeat(pad), fill_style));
            }
            spans.push(RatSpan::styled(" │", border_style));
            let join = if wrap_idx == 0 {
                WrapJoin::Newline
            } else {
                WrapJoin::Direct
            };
            out.push(RenderedLine::with_bounds(
                RatLine::from(spans),
                2,
                2 + w,
                join,
            ));
        }
    }
}

fn render_code_box(
    lang: &str,
    code_lines: &[&str],
    closed: bool,
    max_w: usize,
    palette: &Palette,
    color: bool,
    out: &mut Vec<RenderedLine>,
) {
    let box_w = max_w.max(12);
    let inner_w = box_w.saturating_sub(4).max(4);
    let code_bg_color = palette.color(Role::CodeBg);
    let code_bg = (code_bg_color != Color::Default).then_some(code_bg_color);
    let border_style = to_ratatui_style(
        Style {
            bg: code_bg,
            ..Style::role(Role::Dim)
        },
        palette,
        color,
    );
    let lang_style = to_ratatui_style(
        Style {
            bold: true,
            bg: code_bg,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let fill_style = to_ratatui_style(
        Style {
            bg: code_bg,
            ..Style::default()
        },
        palette,
        color,
    );

    // Top border: ╭─ lang ──────╮
    let label = lang.split_whitespace().next().unwrap_or("");
    let top_line = if label.is_empty() {
        RatLine::from(RatSpan::styled(
            format!("╭{}╮", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        ))
    } else {
        let label_w = display_width(label);
        let fill = box_w.saturating_sub(5 + label_w);
        RatLine::from(vec![
            RatSpan::styled("╭─ ", border_style),
            RatSpan::styled(label.to_string(), lang_style),
            RatSpan::styled(format!(" {}╮", "─".repeat(fill)), border_style),
        ])
    };
    out.push(RenderedLine::chrome(top_line));

    let highlighted = highlight_code_lines(lang, code_lines);
    let rat_lines = to_ratatui_lines(&highlighted, palette, color);
    push_code_box_body(rat_lines, inner_w, border_style, fill_style, out);

    // Bottom border
    let bottom_line = if closed {
        RatLine::from(RatSpan::styled(
            format!("╰{}╯", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        ))
    } else {
        let fill = box_w.saturating_sub(6);
        RatLine::from(RatSpan::styled(
            format!("╰─ … {}╯", "─".repeat(fill)),
            border_style,
        ))
    };
    out.push(RenderedLine::chrome(bottom_line));
}
