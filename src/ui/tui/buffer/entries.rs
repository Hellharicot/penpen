use super::super::style::to_ratatui_style;
use super::blocks::render_markdown_with_code_boxes;
use super::messages::{
    ToolCallView, render_indented_block, render_tool_call, with_compressed_gutter,
};
use super::types::{Entry, EntryRenderCtx, RenderedLine, ReplyCache, format_elapsed};
use crate::base::icons::{ARCHIVE, CLOCK, REASONING};
use crate::base::style::{Palette, Role, Style};

use ratatui::text::{Line as RatLine, Span as RatSpan};

use std::time::{Duration, Instant};

pub(super) fn render_tool_call_entry(
    entry: &Entry,
    ctx: &EntryRenderCtx<'_>,
) -> (bool, Vec<RenderedLine>) {
    let Entry::ToolCall {
        name,
        detail,
        folded,
        started_at,
        duration,
        compressed,
        historical,
    } = entry
    else {
        unreachable!();
    };
    let tool_w = if *compressed {
        ctx.max_w.saturating_sub(2).max(10)
    } else {
        ctx.max_w
    };
    let lines = render_tool_call(
        ToolCallView {
            name,
            detail,
            folded: *folded,
            started_at: *started_at,
            duration: *duration,
            historical: *historical,
        },
        tool_w,
        ctx.palette,
        ctx.color,
    );
    let out = if *compressed {
        with_compressed_gutter(lines, ctx.palette, ctx.color)
    } else {
        lines
    };
    (!detail.is_empty(), out)
}

pub(super) fn render_compressed_summary_entry(
    summary: &str,
    folded: bool,
    ctx: &EntryRenderCtx<'_>,
    out: &mut Vec<RenderedLine>,
) {
    let header_style = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::Warning)
        },
        ctx.palette,
        ctx.color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), ctx.palette, ctx.color);
    let count = summary.lines().filter(|l| !l.trim().is_empty()).count();
    if folded {
        out.push(RenderedLine::chrome(RatLine::from(vec![RatSpan::styled(
            format!("▸ {ARCHIVE} Compressed summary ({count} items — click to expand)"),
            header_style,
        )])));
    } else {
        out.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
            format!("▾ {ARCHIVE} Compressed summary"),
            header_style,
        ))));
        render_indented_block(summary, ctx.max_w, dim, dim, out);
    }
    out.push(RenderedLine::blank());
}

pub(super) fn render_history_divider_entry(
    label: &str,
    compressed: bool,
    ctx: &EntryRenderCtx<'_>,
) -> RenderedLine {
    let style = if compressed {
        to_ratatui_style(
            Style {
                italic: true,
                ..Style::role(Role::Dim)
            },
            ctx.palette,
            ctx.color,
        )
    } else {
        to_ratatui_style(
            Style {
                bold: true,
                ..Style::role(Role::UiAccent)
            },
            ctx.palette,
            ctx.color,
        )
    };
    let text = if compressed {
        format!("───── {ARCHIVE} {label} ─────")
    } else {
        format!("───── {label} ─────")
    };
    RenderedLine::chrome(RatLine::from(RatSpan::styled(text, style)))
}

fn push_reply_reasoning_section(
    trimmed_think: &str,
    effective_show: bool,
    thinking_started: Option<Instant>,
    thinking_duration: Option<Duration>,
    cache: Option<&ReplyCache>,
    ctx: &EntryRenderCtx<'_>,
    reply_lines: &mut Vec<RenderedLine>,
) {
    let think_dur = thinking_duration.or_else(|| thinking_started.map(|ts| ts.elapsed()));
    let dur_str = think_dur.map(format_elapsed).unwrap_or_default();
    let dim = to_ratatui_style(
        Style {
            italic: true,
            ..Style::role(Role::Dim)
        },
        ctx.palette,
        ctx.color,
    );
    if effective_show {
        let label = if dur_str.is_empty() {
            format!("▾ {REASONING} Reasoning")
        } else {
            format!("▾ {REASONING} Reasoning ({dur_str})")
        };
        reply_lines.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
            label, dim,
        ))));
        if let Some(c) = cache {
            reply_lines.extend(c.thinking_body.iter().cloned());
        }
        reply_lines.push(RenderedLine::blank());
    } else {
        let count = trimmed_think.lines().count();
        let label = if dur_str.is_empty() {
            format!("▸ {REASONING} Reasoning ({count} lines — Alt+R to show)")
        } else {
            format!("▸ {REASONING} Reasoning ({count} lines · {dur_str} — Alt+R to show)")
        };
        reply_lines.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
            label, dim,
        ))));
    }
}

pub(super) fn render_reply_entry(
    entry: &mut Entry,
    ctx: &EntryRenderCtx<'_>,
) -> (bool, Vec<RenderedLine>) {
    let Entry::Reply {
        thinking,
        answer,
        streaming,
        thinking_folded,
        started_at: _,
        thinking_started,
        thinking_duration,
        finished_duration,
        compressed,
        historical,
        cache,
    } = entry
    else {
        unreachable!();
    };
    let effective_show = thinking_folded.map(|f| !f).unwrap_or(ctx.show_thinking);
    let trimmed_think = thinking.trim();
    let has_anchor = !trimmed_think.is_empty();
    let body_w = if *compressed {
        ctx.max_w.saturating_sub(2).max(10)
    } else {
        ctx.max_w
    };
    let hit = cache.as_ref().is_some_and(|c| {
        c.width == body_w as u16
            && c.effective_show_thinking == effective_show
            && c.color == ctx.color
            && c.palette == *ctx.palette
            && c.resolved_code_bg == ctx.resolved_code_bg
            && c.thinking_len == thinking.len()
            && c.answer_len == answer.len()
    });
    if !hit {
        let (thinking_body, answer_lines) = render_reply_bodies(
            trimmed_think,
            answer,
            body_w,
            ctx.palette,
            ctx.color,
            effective_show,
        );
        *cache = Some(ReplyCache {
            width: body_w as u16,
            effective_show_thinking: effective_show,
            color: ctx.color,
            palette: ctx.palette.clone(),
            resolved_code_bg: ctx.resolved_code_bg,
            thinking_len: thinking.len(),
            answer_len: answer.len(),
            thinking_body,
            answer_lines,
        });
    }
    let mut reply_lines = Vec::new();
    if has_anchor {
        push_reply_reasoning_section(
            trimmed_think,
            effective_show,
            *thinking_started,
            *thinking_duration,
            cache.as_ref(),
            ctx,
            &mut reply_lines,
        );
    }
    if let Some(c) = cache.as_ref() {
        reply_lines.extend(c.answer_lines.iter().cloned());
    }
    if !*streaming
        && !*historical
        && !answer.is_empty()
        && let Some(total) = *finished_duration
    {
        let dim = to_ratatui_style(Style::role(Role::Dim), ctx.palette, ctx.color);
        let summary = match *thinking_duration {
            Some(td) => format!(
                "  {CLOCK} {} (thinking {})",
                format_elapsed(total),
                format_elapsed(td)
            ),
            None => format!("  {CLOCK} {}", format_elapsed(total)),
        };
        reply_lines.push(RenderedLine::chrome(RatLine::from(RatSpan::styled(
            summary, dim,
        ))));
    }
    let lines = if *compressed {
        with_compressed_gutter(reply_lines, ctx.palette, ctx.color)
    } else {
        reply_lines
    };
    (has_anchor, lines)
}

fn render_reply_bodies(
    trimmed_think: &str,
    answer: &str,
    max_w: usize,
    palette: &Palette,
    color: bool,
    show_thinking: bool,
) -> (Vec<RenderedLine>, Vec<RenderedLine>) {
    let mut thinking_body = Vec::new();
    if !trimmed_think.is_empty() && show_thinking {
        let dim = to_ratatui_style(
            Style {
                italic: true,
                ..Style::role(Role::Dim)
            },
            palette,
            color,
        );
        let border = to_ratatui_style(Style::role(Role::Dim), palette, color);
        render_indented_block(trimmed_think, max_w, border, dim, &mut thinking_body);
    }
    let mut answer_lines = Vec::new();
    if !answer.is_empty() {
        render_markdown_with_code_boxes(answer, max_w, palette, color, &mut answer_lines);
    }
    (thinking_body, answer_lines)
}
