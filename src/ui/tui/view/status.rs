use super::super::app::TuiApp;
use super::super::style::to_ratatui_style;
use crate::base::style::{Color, Role, Style};
use crate::domain::config::settings::{AutoMode, StatusSegment};
use crate::ui::mascot;

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};
use ratatui::widgets::Paragraph;

/// ANSI theme-friendly border/badge color for each auto-approval mode:
/// Normal uses the configured UI border color (defaults to terminal foreground: white on dark
/// themes, dark on light themes), reserving yellow (`Role::Warning`) for input prompts.
pub(super) fn auto_mode_color(mode: AutoMode, palette: &crate::base::style::Palette) -> Color {
    match mode {
        AutoMode::Normal => palette.color(Role::UiBorder),
        AutoMode::Test => Color::Ansi(4),
        AutoMode::YesMan => Color::Ansi(5),
        AutoMode::Yolo => Color::Ansi(1),
    }
}

const METRIC_FIELDS: &[&str] = &["tokens", "context", "cached", "cost"];

fn is_metric_segment(segment: &StatusSegment) -> bool {
    !segment.fields.is_empty()
        && segment
            .fields
            .iter()
            .all(|f| METRIC_FIELDS.contains(&f.as_str()))
}

fn is_mode_segment(segment: &StatusSegment) -> bool {
    segment.fields.len() == 1 && segment.fields[0] == "mode"
}

type StatusSegmentList = Vec<(String, StatusSegment)>;

pub(super) fn split_status_segments(
    segments: &[(String, StatusSegment)],
) -> (StatusSegmentList, StatusSegmentList) {
    let mut context = Vec::new();
    let mut metrics = Vec::new();
    for (text, seg) in segments {
        if is_metric_segment(seg) {
            metrics.push((text.clone(), seg.clone()));
        } else {
            context.push((text.clone(), seg.clone()));
        }
    }
    (context, metrics)
}

pub(super) fn strip_inline_mascot_head(text: &str, separator: &str) -> String {
    let head = mascot::head();
    let sep = format_status_sep(separator);
    let mut out = if !separator.is_empty() {
        let mid = format!("{sep}{head} ");
        let end = format!("{sep}{head}");
        let s = text.replace(&mid, &sep);
        s.strip_suffix(&end).unwrap_or(&s).to_string()
    } else {
        text.to_string()
    };
    if let Some(rest) = out.strip_prefix(&head) {
        let trimmed = rest.trim_start();
        let after_sep = if !separator.is_empty() {
            trimmed
                .strip_prefix(separator)
                .map(str::trim_start)
                .unwrap_or(trimmed)
        } else {
            trimmed
        };
        out = after_sep
            .strip_prefix("│ ")
            .unwrap_or(after_sep)
            .to_string();
    }
    out
}

fn format_status_sep(separator: &str) -> String {
    if separator.is_empty() {
        " ".to_string()
    } else {
        format!(" {separator} ")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockBg {
    /// Inverted auto-mode badge (`CHAT` / `CODE`): dark text on `auto_color` background
    /// (uses `Modifier::REVERSED` when `auto_color == Color::Default` so the pill fills
    /// with the terminal's foreground color).
    InvertedAuto,
    /// Explicit or auto-tinted solid background color.
    Color(Color),
}

fn push_text_with_sep(
    spans: &mut Vec<RatSpan<'static>>,
    text: &str,
    sep_str: &str,
    color_sep: bool,
    body_style: RatStyle,
    sep_style: RatStyle,
) {
    if !color_sep || sep_str.is_empty() || !text.contains(sep_str) {
        spans.push(RatSpan::styled(text.to_string(), body_style));
        return;
    }
    for (idx, part) in text.split(sep_str).enumerate() {
        if idx > 0 {
            spans.push(RatSpan::styled(sep_str.to_string(), sep_style));
        }
        if !part.is_empty() {
            spans.push(RatSpan::styled(part.to_string(), body_style));
        }
    }
}

struct StatusStyleCtx<'a> {
    sep_str: &'a str,
    color_sep: bool,
    auto_color: Color,
    palette: &'a crate::base::style::Palette,
    color: bool,
}

impl StatusStyleCtx<'_> {
    fn bg_as_fg(&self, b: BlockBg) -> Color {
        match b {
            BlockBg::InvertedAuto => self.auto_color,
            BlockBg::Color(c) => c,
        }
    }

    fn block_edge(&self, previous: Option<BlockBg>, bg: BlockBg) -> (&'static str, RatStyle) {
        let (edge, color, bg_color) = match (previous, bg) {
            (None, curr) => ("░▒▓", Some(self.bg_as_fg(curr)), None),
            (Some(before), BlockBg::Color(curr_c)) => {
                ("▓▒░", Some(self.bg_as_fg(before)), Some(curr_c))
            }
            (Some(before), BlockBg::InvertedAuto) if self.auto_color == Color::Default => {
                ("░▒▓", Some(Color::Default), Some(self.bg_as_fg(before)))
            }
            (Some(before), BlockBg::InvertedAuto) => {
                ("▓▒░", Some(self.bg_as_fg(before)), Some(self.auto_color))
            }
        };
        (
            edge,
            to_ratatui_style(
                Style {
                    color,
                    bg: bg_color,
                    ..Style::default()
                },
                self.palette,
                self.color,
            ),
        )
    }

    fn block_body_style(&self, segment: &StatusSegment, bg: BlockBg, is_first: bool) -> RatStyle {
        match bg {
            BlockBg::InvertedAuto if self.auto_color == Color::Default => {
                let mut st = to_ratatui_style(
                    Style {
                        color: Some(Color::Default),
                        bold: true,
                        ..Style::default()
                    },
                    self.palette,
                    self.color,
                );
                if self.color {
                    st = st.add_modifier(Modifier::REVERSED);
                }
                st
            }
            BlockBg::InvertedAuto => {
                let inverted_fg = crate::base::style::detected_terminal_bg()
                    .map(|(r, g, b)| Color::Rgb(r, g, b))
                    .unwrap_or(Color::Ansi(0));
                to_ratatui_style(
                    Style {
                        color: Some(segment.text().unwrap_or(inverted_fg)),
                        bg: Some(self.auto_color),
                        bold: true,
                        ..Style::default()
                    },
                    self.palette,
                    self.color,
                )
            }
            BlockBg::Color(c) => to_ratatui_style(
                Style {
                    color: segment.text().or(Some(Color::Default)),
                    bg: Some(c),
                    bold: is_first,
                    ..Style::default()
                },
                self.palette,
                self.color,
            ),
        }
    }

    fn push_blocks_spans(
        &self,
        cleaned: &[(String, &StatusSegment, Option<BlockBg>)],
        spans: &mut Vec<RatSpan<'static>>,
    ) {
        let (on_blocks, after): (Vec<_>, Vec<_>) = cleaned.iter().partition(|v| v.2.is_some());
        let mut previous: Option<BlockBg> = None;
        for (i, (text, segment, bg)) in on_blocks.iter().enumerate() {
            let bg = bg.expect("partitioned on Some");
            let same_bg = previous == Some(bg);
            let sep_bg = match bg {
                BlockBg::InvertedAuto => None,
                BlockBg::Color(c) => Some(c),
            };
            let sep_style = to_ratatui_style(
                Style {
                    color: Some(self.auto_color),
                    bg: sep_bg,
                    ..Style::default()
                },
                self.palette,
                self.color,
            );
            if same_bg {
                spans.push(RatSpan::styled(self.sep_str.to_string(), sep_style));
            } else {
                let (edge, edge_style) = self.block_edge(previous, bg);
                spans.push(RatSpan::styled(edge, edge_style));
            }
            let body_style = self.block_body_style(segment, bg, i == 0);
            let pad_left = if same_bg { "" } else { " " };
            let next_same_bg = on_blocks.get(i + 1).is_some_and(|n| n.2 == Some(bg));
            let pad_right = if next_same_bg { "" } else { " " };
            let padded = format!("{pad_left}{text}{pad_right}");
            let inner_sep_style = if matches!(bg, BlockBg::InvertedAuto) {
                body_style
            } else {
                sep_style
            };
            push_text_with_sep(
                spans,
                &padded,
                self.sep_str,
                self.color_sep,
                body_style,
                inner_sep_style,
            );
            previous = Some(bg);
        }
        if let Some(last) = previous {
            spans.push(RatSpan::styled(
                "▓▒░",
                to_ratatui_style(
                    Style {
                        color: Some(self.bg_as_fg(last)),
                        ..Style::default()
                    },
                    self.palette,
                    self.color,
                ),
            ));
        }
        let plain_sep = to_ratatui_style(
            Style {
                color: Some(self.auto_color),
                ..Style::default()
            },
            self.palette,
            self.color,
        );
        for (text, segment, _) in &after {
            let st = to_ratatui_style(
                Style {
                    color: segment.text(),
                    ..Style::role(Role::Dim)
                },
                self.palette,
                self.color,
            );
            push_text_with_sep(
                spans,
                &format!(" {text}"),
                self.sep_str,
                self.color_sep,
                st,
                plain_sep,
            );
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "view rendering helper takes layout rectangles and display flags directly"
)]
pub(super) fn build_status_spans(
    segments: &[(String, StatusSegment)],
    style_name: &str,
    separator: &str,
    auto_color: Color,
    default_bg: Option<Color>,
    palette: &crate::base::style::Palette,
    color: bool,
    hide_inline_head: bool,
) -> Vec<RatSpan<'static>> {
    let mut spans: Vec<RatSpan<'static>> = Vec::new();
    let sep_str = format_status_sep(separator);
    let color_sep = !separator.is_empty();
    let cleaned: Vec<(String, &StatusSegment, Option<BlockBg>)> = segments
        .iter()
        .filter_map(|(text, seg)| {
            let t = if hide_inline_head {
                strip_inline_mascot_head(text, separator)
            } else {
                text.clone()
            };
            let bg = match seg.background() {
                Some(Color::Auto) | None => {
                    if default_bg.is_some() && is_mode_segment(seg) {
                        Some(BlockBg::InvertedAuto)
                    } else {
                        default_bg.map(BlockBg::Color)
                    }
                }
                Some(explicit) => Some(BlockBg::Color(explicit)),
            };
            (!t.is_empty()).then_some((t, seg, bg))
        })
        .collect();

    if style_name == "blocks" {
        let ctx = StatusStyleCtx {
            sep_str: &sep_str,
            color_sep,
            auto_color,
            palette,
            color,
        };
        ctx.push_blocks_spans(&cleaned, &mut spans);
    } else {
        let sep = to_ratatui_style(
            Style {
                color: Some(auto_color),
                ..Style::default()
            },
            palette,
            color,
        );
        for (i, (text, segment, _)) in cleaned.iter().enumerate() {
            if i > 0 {
                spans.push(RatSpan::styled(sep_str.clone(), sep));
            }
            let st = if is_mode_segment(segment)
                && segment.background().is_none()
                && segment.text().is_none()
            {
                to_ratatui_style(
                    Style {
                        color: Some(auto_color),
                        bold: true,
                        ..Style::default()
                    },
                    palette,
                    color,
                )
            } else {
                to_ratatui_style(
                    Style {
                        color: segment.background().or(segment.text()),
                        ..Style::default()
                    },
                    palette,
                    color,
                )
            };
            push_text_with_sep(&mut spans, text, &sep_str, color_sep, st, sep);
        }
    }
    spans
}

pub(super) fn draw_metrics_bar(frame: &mut Frame, app: &TuiApp, area: Rect) {
    let palette = &app.status.palette;
    let color = app.status.color;
    let auto_color = auto_mode_color(app.status.auto_mode, palette);
    let (_, metric_segments) = split_status_segments(&app.status.segments);
    let mut spans = build_status_spans(
        &metric_segments,
        &app.status.style,
        &app.status.separator,
        auto_color,
        None,
        palette,
        color,
        false,
    );
    if !spans.is_empty() {
        spans.push(RatSpan::raw(" "));
    }
    frame.render_widget(
        Paragraph::new(RatLine::from(spans)).alignment(Alignment::Right),
        area,
    );
}
