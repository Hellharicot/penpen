//! Conversion from PenPen's styled text model (`utils::style`) and ANSI SGR strings
//! to Ratatui `Style`, `Span`, and `Line`.
use crate::base::style::{Color, Line, Palette, Span, Style};

use ratatui::style::{Color as RatColor, Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};

/// Maps PenPen's `Color` to Ratatui's `Color`, keeping ANSI 0..15 on the standard
/// 16-color terminal palette (matching SGR 30..37 / 90..97).
pub fn to_ratatui_color(color: Color) -> RatColor {
    match color {
        Color::Default | Color::Auto => RatColor::Reset,
        Color::Ansi(0) => RatColor::Black,
        Color::Ansi(1) => RatColor::Red,
        Color::Ansi(2) => RatColor::Green,
        Color::Ansi(3) => RatColor::Yellow,
        Color::Ansi(4) => RatColor::Blue,
        Color::Ansi(5) => RatColor::Magenta,
        Color::Ansi(6) => RatColor::Cyan,
        Color::Ansi(7) => RatColor::Gray,
        Color::Ansi(8) => RatColor::DarkGray,
        Color::Ansi(9) => RatColor::LightRed,
        Color::Ansi(10) => RatColor::LightGreen,
        Color::Ansi(11) => RatColor::LightYellow,
        Color::Ansi(12) => RatColor::LightBlue,
        Color::Ansi(13) => RatColor::LightMagenta,
        Color::Ansi(14) => RatColor::LightCyan,
        Color::Ansi(15) => RatColor::White,
        Color::Ansi(n) => RatColor::Indexed(n),
        Color::Rgb(r, g, b) => RatColor::Rgb(r, g, b),
    }
}

pub fn to_ratatui_style(style: Style, palette: &Palette, color: bool) -> RatStyle {
    if !color {
        return RatStyle::default();
    }
    let mut out = RatStyle::default();
    let fg = style.color.or(style.role.map(|role| palette.color(role)));
    if let Some(fg) = fg
        && fg != Color::Default
    {
        out = out.fg(to_ratatui_color(fg));
    }
    if let Some(bg) = style.bg
        && bg != Color::Default
    {
        out = out.bg(to_ratatui_color(bg));
    }
    if style.bold {
        out = out.add_modifier(Modifier::BOLD);
    }
    if style.italic {
        out = out.add_modifier(Modifier::ITALIC);
    }
    if style.underline {
        out = out.add_modifier(Modifier::UNDERLINED);
    }
    if style.strike {
        out = out.add_modifier(Modifier::CROSSED_OUT);
    }
    out
}

pub fn to_ratatui_span(span: &Span, palette: &Palette, color: bool) -> RatSpan<'static> {
    RatSpan::styled(
        span.text.clone(),
        to_ratatui_style(span.style, palette, color),
    )
}

pub fn to_ratatui_line(line: &Line, palette: &Palette, color: bool) -> RatLine<'static> {
    let spans: Vec<RatSpan<'static>> = line
        .spans
        .iter()
        .map(|span| to_ratatui_span(span, palette, color))
        .collect();
    RatLine::from(spans)
}

pub fn to_ratatui_lines(lines: &[Line], palette: &Palette, color: bool) -> Vec<RatLine<'static>> {
    lines
        .iter()
        .map(|line| to_ratatui_line(line, palette, color))
        .collect()
}

/// Parses a string that may contain ANSI SGR escape sequences (`\x1b[...m`) into
/// styled Ratatui lines so pre-painted outputs (diffs, lists, notes) never leak raw
/// escape codes into the TUI buffer.
pub fn ansi_to_lines(text: &str) -> Vec<RatLine<'static>> {
    let mut current_style = RatStyle::default();
    text.split('\n')
        .map(|raw_line| parse_ansi_line(raw_line.trim_end_matches('\r'), &mut current_style))
        .collect()
}

fn parse_ansi_line(raw_line: &str, current_style: &mut RatStyle) -> RatLine<'static> {
    let mut spans: Vec<RatSpan<'static>> = Vec::new();
    let mut chunk = String::new();
    let mut chars = raw_line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            flush_sgr_sequence(&mut chars, &mut chunk, &mut spans, current_style);
        } else {
            chunk.push(c);
        }
    }
    if !chunk.is_empty() {
        spans.push(RatSpan::styled(chunk, *current_style));
    }
    RatLine::from(spans)
}

fn flush_sgr_sequence(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    chunk: &mut String,
    spans: &mut Vec<RatSpan<'static>>,
    current_style: &mut RatStyle,
) {
    let Some(params) = consume_sgr_params(chars) else {
        return;
    };
    if !chunk.is_empty() {
        spans.push(RatSpan::styled(std::mem::take(chunk), *current_style));
    }
    apply_sgr(current_style, &params);
}

fn consume_sgr_params(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut params = String::new();
    for ch in chars.by_ref() {
        if ch.is_ascii_alphabetic() || ch == '~' {
            return (ch == 'm').then_some(params);
        }
        params.push(ch);
    }
    None
}

fn apply_extended_color(style: &mut RatStyle, codes: &[u16], i: &mut usize, is_fg: bool) {
    let Some(&mode) = codes.get(*i + 1) else {
        return;
    };
    let color = match mode {
        5 => {
            let Some(&n) = codes.get(*i + 2) else {
                return;
            };
            *i += 2;
            to_ratatui_color(Color::Ansi(n as u8))
        }
        2 => {
            let (Some(&r), Some(&g), Some(&b)) =
                (codes.get(*i + 2), codes.get(*i + 3), codes.get(*i + 4))
            else {
                return;
            };
            *i += 4;
            RatColor::Rgb(r as u8, g as u8, b as u8)
        }
        _ => return,
    };
    *style = if is_fg {
        style.fg(color)
    } else {
        style.bg(color)
    };
}

fn apply_sgr(style: &mut RatStyle, params: &str) {
    if params.is_empty() {
        *style = RatStyle::default();
        return;
    }
    let codes: Vec<u16> = params
        .split(';')
        .map(|part| part.parse::<u16>().unwrap_or(0))
        .collect();
    let mut i = 0;
    while i < codes.len() {
        match codes[i] {
            0 => *style = RatStyle::default(),
            1 => *style = style.add_modifier(Modifier::BOLD),
            2 => *style = style.add_modifier(Modifier::DIM),
            3 => *style = style.add_modifier(Modifier::ITALIC),
            4 => *style = style.add_modifier(Modifier::UNDERLINED),
            9 => *style = style.add_modifier(Modifier::CROSSED_OUT),
            22 => *style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => *style = style.remove_modifier(Modifier::ITALIC),
            24 => *style = style.remove_modifier(Modifier::UNDERLINED),
            29 => *style = style.remove_modifier(Modifier::CROSSED_OUT),
            30..=37 => *style = style.fg(to_ratatui_color(Color::Ansi((codes[i] - 30) as u8))),
            39 => *style = style.fg(RatColor::Reset),
            40..=47 => *style = style.bg(to_ratatui_color(Color::Ansi((codes[i] - 40) as u8))),
            49 => *style = style.bg(RatColor::Reset),
            90..=97 => {
                *style = style.fg(to_ratatui_color(Color::Ansi((codes[i] - 90 + 8) as u8)));
            }
            100..=107 => {
                *style = style.bg(to_ratatui_color(Color::Ansi((codes[i] - 100 + 8) as u8)));
            }
            38 | 48 => {
                let is_fg = codes[i] == 38;
                apply_extended_color(style, &codes, &mut i, is_fg);
            }
            _ => {}
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::{ansi_to_lines, to_ratatui_color, to_ratatui_line, to_ratatui_style};
    use crate::base::style::{Color, Line, Palette, Role, Span, Style};

    use ratatui::style::{Color as RatColor, Modifier, Style as RatStyle};

    #[test]
    fn maps_palette_roles_and_modifiers_to_ratatui() {
        let palette = Palette::default();
        let style = Style {
            italic: true,
            bold: true,
            bg: Some(Color::Rgb(10, 20, 30)),
            ..Style::role(Role::Error)
        };
        let converted = to_ratatui_style(style, &palette, true);
        assert_eq!(converted.fg, Some(RatColor::Red));
        assert_eq!(converted.bg, Some(RatColor::Rgb(10, 20, 30)));
        assert!(converted.add_modifier.contains(Modifier::BOLD));
        assert!(converted.add_modifier.contains(Modifier::ITALIC));

        // When color is disabled (`NO_COLOR`), styles drop cleanly.
        assert_eq!(
            to_ratatui_style(style, &palette, false),
            RatStyle::default()
        );

        assert_eq!(to_ratatui_color(Color::Ansi(8)), RatColor::DarkGray);
        assert_eq!(to_ratatui_color(Color::Default), RatColor::Reset);
    }

    #[test]
    fn converts_styled_line_round_trip() {
        let palette = Palette::default();
        let line = Line::new(vec![
            Span::plain("ok "),
            Span::new("err", Style::role(Role::Error)),
        ]);
        let rat = to_ratatui_line(&line, &palette, true);
        assert_eq!(rat.spans.len(), 2);
        assert_eq!(rat.spans[0].content, "ok ");
        assert_eq!(rat.spans[1].content, "err");
        assert_eq!(rat.spans[1].style.fg, Some(RatColor::Red));
    }

    #[test]
    fn parses_ansi_sgr_sequences_without_leaking_escapes() {
        let text = "plain \x1b[1;31mred\x1b[0m \x1b[38;2;12;34;56mrgb\x1b[0m\n\x1b[90mdim\x1b[0m";
        let lines = ansi_to_lines(text);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].spans[0].content, "plain ");
        assert_eq!(lines[0].spans[1].content, "red");
        assert_eq!(lines[0].spans[1].style.fg, Some(RatColor::Red));
        assert!(
            lines[0].spans[1]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert_eq!(lines[0].spans[3].content, "rgb");
        assert_eq!(lines[0].spans[3].style.fg, Some(RatColor::Rgb(12, 34, 56)));
        assert_eq!(lines[1].spans[0].content, "dim");
        assert_eq!(lines[1].spans[0].style.fg, Some(RatColor::DarkGray));
    }
}
