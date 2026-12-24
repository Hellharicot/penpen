use super::super::style::{ansi_to_lines, to_ratatui_style};
use super::blocks::wrap_line_rendered;
use super::types::{RenderedLine, format_elapsed};
use super::wrap::{display_width, wrap_line, wrap_plain_text_joined};
use crate::base::icons::{FAILED, HOURGLASS, NEXT, OK, PAUSED, TOOLS, WARNING};
use crate::base::style::{Color, Palette, Role, Style};
use crate::domain::ui_port::{Kind, Message};
use crate::ui::mascot;
use crate::ui::render::WrapJoin;

use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};

use std::time::{Duration, Instant};

/// Renders multi-line text with `"  │ "` on every visual line (including wrapped lines).
pub(super) fn render_indented_block(
    text: &str,
    max_w: usize,
    border_style: RatStyle,
    body_style: RatStyle,
    out: &mut Vec<RenderedLine>,
) {
    let body_w = max_w.saturating_sub(4).max(1);
    for raw in text.split('\n') {
        for (seg, wrap_join) in wrap_plain_text_joined(raw, body_w) {
            let seg_w = display_width(&seg);
            let rat = RatLine::from(vec![
                RatSpan::styled("  │ ", border_style),
                RatSpan::styled(seg, body_style),
            ]);
            out.push(RenderedLine::with_bounds(rat, 4, 4 + seg_w, wrap_join));
        }
    }
}

pub(super) struct ToolCallView<'a> {
    pub(super) name: &'a str,
    pub(super) detail: &'a str,
    pub(super) folded: bool,
    pub(super) started_at: Instant,
    pub(super) duration: Option<Duration>,
    pub(super) historical: bool,
}

pub(super) fn render_tool_call(
    call: ToolCallView<'_>,
    max_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    let ToolCallView {
        name,
        detail,
        folded,
        started_at,
        duration,
        historical,
    } = call;
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let (timer_text, timer_style) = if historical {
        (String::new(), dim)
    } else {
        match duration {
            Some(d) => (format!(" ({})", format_elapsed(d)), dim),
            None => {
                let elapsed = started_at.elapsed();
                let role = if elapsed >= Duration::from_secs(30) {
                    Role::Warning
                } else {
                    Role::UiAccent
                };
                let style = to_ratatui_style(Style::role(role), palette, color);
                (format!("  {HOURGLASS} {}", format_elapsed(elapsed)), style)
            }
        }
    };
    let mut out = Vec::new();
    if detail.is_empty() {
        let prefix = format!("  {TOOLS} ");
        let prefix_w = display_width(&prefix);
        out.extend(wrap_line_rendered(
            RatLine::from(vec![
                RatSpan::styled(format!("{prefix}{name}"), dim),
                RatSpan::styled(timer_text, timer_style),
            ]),
            max_w,
            prefix_w,
            WrapJoin::Newline,
        ));
    } else if folded {
        let prefix = format!("▸ {TOOLS} ");
        let prefix_w = display_width(&prefix);
        let count = detail.lines().count();
        let unit = if count == 1 { "line" } else { "lines" };
        out.extend(wrap_line_rendered(
            RatLine::from(vec![
                RatSpan::styled(format!("{prefix}{name} ({count} {unit})"), dim),
                RatSpan::styled(timer_text, timer_style),
            ]),
            max_w,
            prefix_w,
            WrapJoin::Newline,
        ));
    } else {
        let prefix = format!("▾ {TOOLS} ");
        let prefix_w = display_width(&prefix);
        out.extend(wrap_line_rendered(
            RatLine::from(vec![
                RatSpan::styled(format!("{prefix}{name}"), dim),
                RatSpan::styled(timer_text, timer_style),
            ]),
            max_w,
            prefix_w,
            WrapJoin::Newline,
        ));
        render_indented_block(detail, max_w, dim, dim, &mut out);
    }
    out
}

fn render_heading_message(
    title: &str,
    max_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    let style = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::Heading)
        },
        palette,
        color,
    );
    let prefix = "───── ";
    let full = format!("{prefix}{title} ─────");
    let start = display_width(prefix);
    let end = start + display_width(title);
    let mut out = vec![RenderedLine::blank()];
    let wrapped = wrap_line(RatLine::from(RatSpan::styled(full, style)), max_w);
    if wrapped.len() == 1 {
        out.push(RenderedLine::with_bounds(
            wrapped.into_iter().next().unwrap(),
            start,
            end,
            WrapJoin::Newline,
        ));
        return out;
    }
    let suffix = " ─────";
    let suffix_w = display_width(suffix);
    let last_idx = wrapped.len().saturating_sub(1);
    for (idx, r) in wrapped.into_iter().enumerate() {
        let text = r.to_string();
        let w = display_width(&text);
        let (c0, join) = if idx == 0 {
            (start.min(w), WrapJoin::Newline)
        } else {
            (0, WrapJoin::Direct)
        };
        let c1 = if idx == last_idx && text.ends_with(suffix) {
            w.saturating_sub(suffix_w).max(c0)
        } else {
            w
        };
        out.push(RenderedLine::with_bounds(r, c0, c1, join));
    }
    out
}

fn message_note_lines(
    kind: &Kind,
    text: &str,
    palette: &Palette,
    color: bool,
) -> Vec<(RatLine<'static>, usize)> {
    let (icon, role) = match kind {
        Kind::Done => (OK, Role::Success),
        Kind::Next => (NEXT, Role::ListMarker),
        Kind::Paused => (PAUSED, Role::Warning),
        Kind::Warning => (WARNING, Role::Warning),
        Kind::Failed | Kind::Dim => (FAILED, Role::Error),
    };
    let icon_style = to_ratatui_style(Style::role(role), palette, color);
    let icon_prefix = format!("{icon} ");
    let icon_prefix_w = display_width(&icon_prefix);
    let mut out = Vec::new();
    for (idx, raw) in text.split('\n').enumerate() {
        let mut parsed = ansi_to_lines(raw);
        let mut line = parsed.pop().unwrap_or_default();
        let start = if idx == 0 {
            line.spans
                .insert(0, RatSpan::styled(icon_prefix.clone(), icon_style));
            icon_prefix_w
        } else {
            line.spans.insert(0, RatSpan::raw("  "));
            2
        };
        out.push((line, start));
    }
    out
}

fn message_mood_lines(
    eye: &mascot::Eye,
    fallback: char,
    text: &str,
    palette: &Palette,
    color: bool,
) -> Vec<(RatLine<'static>, usize)> {
    let (default_icon, role) = match eye {
        mascot::Eye::Happy => (OK, Role::Success),
        mascot::Eye::Surprised | mascot::Eye::PokerFace | mascot::Eye::Annoyed => {
            (WARNING, Role::Warning)
        }
        mascot::Eye::KnockedOut => (FAILED, Role::Error),
        _ => (NEXT, Role::UiAccent),
    };
    let icon = if fallback.is_whitespace() {
        default_icon
    } else {
        fallback
    };
    let style = to_ratatui_style(Style::role(role), palette, color);
    let prefix = format!("{icon} ");
    let prefix_w = display_width(&prefix);
    text.split('\n')
        .enumerate()
        .map(|(idx, raw)| {
            if idx == 0 {
                (
                    RatLine::from(vec![
                        RatSpan::styled(prefix.clone(), style),
                        RatSpan::raw(raw.to_string()),
                    ]),
                    prefix_w,
                )
            } else {
                (RatLine::from(format!("  {raw}")), 2)
            }
        })
        .collect()
}

fn message_hello_lines(
    lines: &[String],
    palette: &Palette,
    color: bool,
) -> Vec<(RatLine<'static>, usize)> {
    let accent = to_ratatui_style(
        Style {
            bold: true,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let mut out = Vec::new();
    for (idx, raw) in lines.iter().enumerate() {
        if raw.is_empty() && idx == 0 {
            continue;
        }
        let style = if idx <= 1 { accent } else { dim };
        out.push((RatLine::from(RatSpan::styled(raw.clone(), style)), 0));
    }
    out.push((
        RatLine::from(RatSpan::styled(
            "Keys: Shift+Tab mode · Alt+1..4 tabs · Alt+S split · Alt+R reasoning · Alt+T tools · Alt+A prompt · Drag to copy",
            RatStyle::default().add_modifier(Modifier::DIM),
        )),
        0,
    ));
    out.push((RatLine::default(), 0));
    out
}

pub(super) fn render_message(
    msg: &Message,
    max_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    if let Message::ToolCall { name, detail } = msg {
        return render_tool_call(
            ToolCallView {
                name,
                detail,
                folded: false,
                started_at: Instant::now(),
                duration: Some(Duration::ZERO),
                historical: false,
            },
            max_w,
            palette,
            color,
        );
    }
    if let Message::Heading(title) = msg {
        return render_heading_message(title, max_w, palette, color);
    }
    let raw_lines: Vec<(RatLine<'static>, usize)> = match msg {
        Message::Note(Kind::Dim, text) => {
            let style = to_ratatui_style(Style::role(Role::Dim), palette, color);
            text.split('\n')
                .map(|l| (RatLine::from(RatSpan::styled(l.to_string(), style)), 0))
                .collect()
        }
        Message::Note(kind, text) => message_note_lines(kind, text, palette, color),
        Message::Text(text) => ansi_to_lines(text).into_iter().map(|l| (l, 0)).collect(),
        Message::Mood {
            eye,
            fallback,
            text,
        } => {
            if text.is_empty() {
                return Vec::new();
            }
            message_mood_lines(eye, *fallback, text, palette, color)
        }
        Message::Hello(lines) => message_hello_lines(lines, palette, color),
        Message::Heading(_)
        | Message::ToolCall { .. }
        | Message::HistoryUser { .. }
        | Message::HistoryAssistant { .. }
        | Message::HistoryToolCall { .. }
        | Message::HistoryCompressedSummary(_)
        | Message::HistoryDivider { .. } => unreachable!(),
    };
    let mut wrapped = Vec::with_capacity(raw_lines.len());
    for (line, content_start) in raw_lines {
        wrapped.extend(wrap_line_rendered(
            line,
            max_w,
            content_start,
            WrapJoin::Newline,
        ));
    }
    wrapped
}

/// Prefixes every visual line of a compressed history entry with a dimmed gutter (`"┆ "`)
/// and applies `Modifier::DIM` so compressed history stands apart from active context.
pub(super) fn with_compressed_gutter(
    lines: Vec<RenderedLine>,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    let gutter_style = to_ratatui_style(Style::role(Role::Dim), palette, color);
    lines
        .into_iter()
        .map(|mut item| {
            let mut spans = Vec::with_capacity(item.rat.spans.len() + 1);
            spans.push(RatSpan::styled("┆ ", gutter_style));
            for mut span in item.rat.spans {
                span.style = span.style.add_modifier(Modifier::DIM);
                spans.push(span);
            }
            item.rat = RatLine::from(spans);
            item.copy.text.insert_str(0, "┆ ");
            if !item.copy.chrome_only {
                item.copy.content_start += 2;
                item.copy.content_end += 2;
            }
            item
        })
        .collect()
}

/// Renders a user prompt as a right-aligned, colored-background chat block matching
/// the width of the input box.
pub(super) fn render_user_block(
    text: &str,
    max_w: usize,
    block_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RenderedLine> {
    let left_pad = max_w.saturating_sub(block_w);
    let text_w = block_w.saturating_sub(3).max(1);
    let bg_color = palette.color(Role::UserBg);
    let bg = (bg_color != Color::Default).then_some(bg_color);
    let bar_style = to_ratatui_style(
        Style {
            bg,
            ..Style::role(Role::UserBar)
        },
        palette,
        color,
    );
    let text_style = to_ratatui_style(
        Style {
            bg,
            ..Style::role(Role::UserText)
        },
        palette,
        color,
    );
    let pad_style = to_ratatui_style(
        Style {
            bg,
            ..Style::default()
        },
        palette,
        color,
    );

    let mut out = Vec::new();
    for raw in text.split('\n') {
        for (seg, wrap_join) in wrap_plain_text_joined(raw, text_w) {
            let seg_w = display_width(&seg);
            let right_fill = block_w.saturating_sub(2 + seg_w);
            let mut spans = Vec::with_capacity(4);
            if left_pad > 0 {
                spans.push(RatSpan::raw(" ".repeat(left_pad)));
            }
            spans.push(RatSpan::styled("▌ ", bar_style));
            if !seg.is_empty() {
                spans.push(RatSpan::styled(seg, text_style));
            }
            if right_fill > 0 {
                spans.push(RatSpan::styled(" ".repeat(right_fill), pad_style));
            }
            let content_start = left_pad + 2;
            out.push(RenderedLine::with_bounds(
                RatLine::from(spans),
                content_start,
                content_start + seg_w,
                wrap_join,
            ));
        }
    }
    out
}
