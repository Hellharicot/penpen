//! What PenPen draws: lines of styled spans, colored by role from a palette. They print as
//! terminal colors today, and map one-to-one to the `Line` and `Span` of Ratatui later.
//!
//! By default, each role is one of the 16 colors of the terminal, so PenPen takes the look of
//! the terminal's own theme. The `colors` section of `config.yaml` overrides any of them.
use super::common::NO_COLOR;

use anyhow::{Result, bail};

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

/// The palette of the settings, for what prints outside of a reply: warnings, errors, the
/// penguin. Set at startup, and when `config.yaml` changes.
static PALETTE: LazyLock<RwLock<Palette>> = LazyLock::new(Default::default);
/// Raw terminal background RGB probed via OSC 11.
static DETECTED_TERMINAL_BG: LazyLock<RwLock<Option<(u8, u8, u8)>>> =
    LazyLock::new(|| RwLock::new(None));
/// Auto-shaded code block background computed once from the terminal's OSC 11 background color.
static DETECTED_CODE_BG: LazyLock<RwLock<Option<Color>>> = LazyLock::new(|| RwLock::new(None));

/// Records the terminal's background RGB (from OSC 11) and computes a subtle shaded code_bg.
#[cfg(unix)]
pub fn set_detected_terminal_bg(rgb: (u8, u8, u8)) {
    *DETECTED_TERMINAL_BG
        .write()
        .unwrap_or_else(|v| v.into_inner()) = Some(rgb);
    let (r, g, b) = shade_code_bg(rgb);
    *DETECTED_CODE_BG.write().unwrap_or_else(|v| v.into_inner()) = Some(Color::Rgb(r, g, b));
}

pub fn error_text(input: &str) -> String {
    paint(Role::Error, input)
}

pub fn color_text(input: &str, role: Role) -> String {
    paint(role, input)
}

pub fn dimmed_text(input: &str) -> String {
    paint(Role::Dim, input)
}

/// Returns the raw terminal background RGB if OSC 11 succeeded.
pub fn detected_terminal_bg() -> Option<(u8, u8, u8)> {
    *DETECTED_TERMINAL_BG
        .read()
        .unwrap_or_else(|v| v.into_inner())
}

/// Returns the auto-detected code block background if OSC 11 succeeded.
pub fn detected_code_bg() -> Option<Color> {
    *DETECTED_CODE_BG.read().unwrap_or_else(|v| v.into_inner())
}

/// Linearly blends `fg` into `bg` with weight `num / den` for `fg`.
pub fn blend_rgb(fg: (u8, u8, u8), bg: (u8, u8, u8), num: u32, den: u32) -> (u8, u8, u8) {
    let inv = den.saturating_sub(num);
    let mix = |a: u8, b: u8| -> u8 {
        ((u32::from(a) * num + u32::from(b) * inv + den / 2) / den).min(255) as u8
    };
    (mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2))
}

/// Approximates a `Color` as RGB for blending against `terminal_bg`.
pub fn color_to_rgb_approx(color: Color, terminal_bg: (u8, u8, u8)) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Default | Color::Auto => {
            let luma = (299 * u32::from(terminal_bg.0)
                + 587 * u32::from(terminal_bg.1)
                + 114 * u32::from(terminal_bg.2))
                / 1000;
            if luma < 128 {
                (210, 214, 224)
            } else {
                (45, 50, 62)
            }
        }
        Color::Ansi(code) => match code {
            0 => (30, 32, 40),
            1 => (224, 92, 108),
            2 => (120, 200, 130),
            3 => (230, 195, 110),
            4 => (104, 158, 240),
            5 => (190, 132, 238),
            6 => (106, 200, 212),
            7 => (205, 210, 220),
            8 => (110, 116, 132),
            9 => (240, 118, 132),
            10 => (148, 224, 156),
            11 => (244, 214, 136),
            12 => (134, 182, 250),
            13 => (210, 158, 250),
            14 => (136, 220, 230),
            _ => (238, 240, 246),
        },
    }
}

/// Computes the default status bar background by blending the active input border color
/// (~24%) into the detected terminal background (~76%). Falls back to `bright_black`
/// when OSC 11 is unavailable.
pub fn status_bar_bg(border_color: Color) -> Color {
    match detected_terminal_bg() {
        Some(term_bg) => {
            let fg_rgb = color_to_rgb_approx(border_color, term_bg);
            let (r, g, b) = blend_rgb(fg_rgb, term_bg, 24, 100);
            Color::Rgb(r, g, b)
        }
        None => Color::Ansi(8),
    }
}

/// Derives a subtle contrasting background for code blocks from the terminal's background RGB.
/// Dark themes darken slightly (or lift slightly if already near pure black); light themes tint gray.
#[cfg(any(unix, test))]
pub fn shade_code_bg((r, g, b): (u8, u8, u8)) -> (u8, u8, u8) {
    let luma = (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000;
    if luma < 24 {
        (
            r.saturating_add(16),
            g.saturating_add(16),
            b.saturating_add(20),
        )
    } else if luma < 128 {
        (
            (u32::from(r) * 74 / 100) as u8,
            (u32::from(g) * 74 / 100) as u8,
            (u32::from(b) * 74 / 100) as u8,
        )
    } else {
        (
            (u32::from(r) * 92 / 100) as u8,
            (u32::from(g) * 92 / 100) as u8,
            (u32::from(b) * 92 / 100) as u8,
        )
    }
}

pub fn set_palette(palette: Palette) {
    *PALETTE.write().unwrap_or_else(|v| v.into_inner()) = palette;
}

/// A copy of the active palette, for Ratatui widgets to resolve roles into colors.
#[expect(
    dead_code,
    reason = "kept for Ratatui widgets to snapshot the active palette"
)]
pub fn palette_snapshot() -> Palette {
    PALETTE.read().unwrap_or_else(|v| v.into_inner()).clone()
}

/// `text` in the color of `role`, unless `NO_COLOR` is set.
pub fn paint(role: Role, text: &str) -> String {
    paint_with(Style::role(role), text)
}

pub fn paint_with(style: Style, text: &str) -> String {
    let palette = PALETTE.read().unwrap_or_else(|v| v.into_inner());
    Line::new(vec![Span::new(text, style)]).to_ansi(&palette, !*NO_COLOR)
}

/// A color of the terminal's palette, by its number, or an exact one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    /// The default color of the terminal's text.
    Default,
    /// Auto-detected from the terminal (e.g. OSC 11 shaded background for `code_bg`).
    Auto,
    /// 0 to 15: black, red, green, yellow, blue, magenta, cyan, white, then their bright ones.
    Ansi(u8),
    Rgb(u8, u8, u8),
}

const ANSI_NAMES: [&str; 16] = [
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "bright_black",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_white",
];

impl Color {
    /// `blue`, `bright_black`, `default` or `#7aa2f7`.
    pub fn parse(value: &str) -> Result<Self> {
        let value = value.trim().to_lowercase();
        if value == "default" {
            return Ok(Color::Default);
        }
        if value == "auto" {
            return Ok(Color::Auto);
        }
        if let Some(index) = ANSI_NAMES.iter().position(|v| *v == value) {
            return Ok(Color::Ansi(index as u8));
        }
        let hex = value.strip_prefix('#').unwrap_or_default();
        let channel = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        match (hex.len(), channel(0), channel(2), channel(4)) {
            (6, Some(r), Some(g), Some(b)) => Ok(Color::Rgb(r, g, b)),
            _ => bail!(
                "`{value}` is not a color: use `default`, `auto`, a terminal color such as `blue` or \
                 `bright_black`, or a hex value such as `#7aa2f7`"
            ),
        }
    }

    fn fg_code(self) -> Option<String> {
        match self {
            Color::Default | Color::Auto => None,
            Color::Ansi(n) if n < 8 => Some(format!("{}", 30 + n)),
            Color::Ansi(n) => Some(format!("{}", 90 + n - 8)),
            Color::Rgb(r, g, b) => Some(format!("38;2;{r};{g};{b}")),
        }
    }

    fn bg_code(self) -> Option<String> {
        match self {
            Color::Default => None,
            Color::Auto => detected_code_bg().unwrap_or(Color::Ansi(0)).bg_code(),
            Color::Ansi(n) if n < 8 => Some(format!("{}", 40 + n)),
            Color::Ansi(n) => Some(format!("{}", 100 + n - 8)),
            Color::Rgb(r, g, b) => Some(format!("48;2;{r};{g};{b}")),
        }
    }
}

/// What a color is for: each one is an entry of the `colors` section, in its group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Text,
    Heading,
    Link,
    InlineCode,
    Quote,
    ListMarker,
    Keyword,
    String,
    Number,
    Function,
    Type,
    Comment,
    Dim,
    Success,
    Warning,
    Error,
    UiBorder,
    UiAccent,
    UserBar,
    UserBg,
    UserText,
    CodeBg,
}

/// Each role: its group and name in `colors`, its default color, and what it colors.
pub const ROLES: [(Role, &str, &str, Color, &str); 22] = [
    (
        Role::Text,
        "reply",
        "text",
        Color::Default,
        "The text of replies",
    ),
    (
        Role::Heading,
        "reply",
        "heading",
        Color::Ansi(4),
        "# Titles",
    ),
    (Role::Link, "reply", "link", Color::Ansi(6), "[Links](...)"),
    (
        Role::InlineCode,
        "reply",
        "inline_code",
        Color::Ansi(3),
        "`Code` in a sentence",
    ),
    (Role::Quote, "reply", "quote", Color::Ansi(8), "> Quotes"),
    (
        Role::ListMarker,
        "reply",
        "list_marker",
        Color::Ansi(4),
        "• and 1. before items",
    ),
    (
        Role::Keyword,
        "code",
        "keyword",
        Color::Ansi(5),
        "fn, let, if, return...",
    ),
    (
        Role::String,
        "code",
        "string",
        Color::Ansi(2),
        "\"Strings\"",
    ),
    (
        Role::Number,
        "code",
        "number",
        Color::Ansi(3),
        "42, true, null",
    ),
    (
        Role::Function,
        "code",
        "function",
        Color::Ansi(4),
        "Names of functions",
    ),
    (
        Role::Type,
        "code",
        "type",
        Color::Ansi(6),
        "Names of types and classes",
    ),
    (
        Role::Comment,
        "code",
        "comment",
        Color::Ansi(8),
        "// Comments",
    ),
    (
        Role::Dim,
        "notes",
        "dim",
        Color::Ansi(8),
        "Tool calls, hints, borders, what the model thinks",
    ),
    (
        Role::Success,
        "notes",
        "success",
        Color::Ansi(2),
        "Work done, lines added to a file",
    ),
    (
        Role::Warning,
        "notes",
        "warning",
        Color::Ansi(3),
        "Warnings",
    ),
    (
        Role::Error,
        "notes",
        "error",
        Color::Ansi(1),
        "Errors, lines removed from a file",
    ),
    (
        Role::UiBorder,
        "ui",
        "border",
        Color::Default,
        "Pane and window borders",
    ),
    (
        Role::UiAccent,
        "ui",
        "accent",
        Color::Default,
        "Active tabs, headings, and highlights",
    ),
    (
        Role::UserBar,
        "ui",
        "user_bar",
        Color::Default,
        "Left accent bar of user messages",
    ),
    (
        Role::UserBg,
        "ui",
        "user_bg",
        Color::Ansi(8),
        "Background of user messages",
    ),
    (
        Role::UserText,
        "ui",
        "user_text",
        Color::Ansi(15),
        "Text of user messages",
    ),
    (
        Role::CodeBg,
        "ui",
        "code_bg",
        Color::Auto,
        "Background of code blocks (auto via OSC 11, or color/hex)",
    ),
];

impl Role {
    pub fn index(self) -> usize {
        ROLES.iter().position(|v| v.0 == self).unwrap_or_default()
    }

    pub fn from_index(index: usize) -> Role {
        ROLES.get(index).map_or(Role::Text, |v| v.0)
    }
}

/// The color of each role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    colors: [Color; ROLES.len()],
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            colors: ROLES.map(|v| v.3),
        }
    }
}

/// The `colors` section: groups, then roles and their colors.
pub type ColorsConfig = HashMap<String, HashMap<String, String>>;

impl Palette {
    pub fn from_config(colors: &ColorsConfig) -> Result<Self> {
        let mut palette = Self::default();
        for (group, entries) in colors {
            if !ROLES.iter().any(|v| v.1 == group) {
                bail!("`colors.{group}` is not a group: use reply, code, notes or ui");
            }
            palette.apply_group(group, entries)?;
        }
        Ok(palette)
    }

    fn apply_group(&mut self, group: &str, entries: &HashMap<String, String>) -> Result<()> {
        for (key, value) in entries {
            let found = ROLES.iter().position(|v| v.1 == group && v.2 == key);
            let Some(index) = found else {
                let keys: Vec<_> = ROLES.iter().filter(|v| v.1 == group).map(|v| v.2).collect();
                bail!(
                    "`colors.{group}.{key}` is not a color: use {}",
                    keys.join(", ")
                );
            };
            let color = Color::parse(value);
            self.colors[index] =
                color.map_err(|e| anyhow::anyhow!("`colors.{group}.{key}`: {e}"))?;
        }
        Ok(())
    }

    pub fn color(&self, role: Role) -> Color {
        match self.colors[role.index()] {
            Color::Auto => match role {
                Role::CodeBg => detected_code_bg().unwrap_or(Color::Ansi(0)),
                _ => Color::Default,
            },
            other => other,
        }
    }
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "orthogonal terminal SGR text attributes"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub role: Option<Role>,
    /// Instead of that of the role, such as those of a segment of the status line.
    pub color: Option<Color>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Style {
    pub fn role(role: Role) -> Self {
        Self {
            role: Some(role),
            ..Default::default()
        }
    }

    fn codes(self, palette: &Palette) -> Vec<String> {
        let mut codes = vec![];
        if self.bold {
            codes.push("1".to_string());
        }
        if self.italic {
            codes.push("3".to_string());
        }
        if self.underline {
            codes.push("4".to_string());
        }
        if self.strike {
            codes.push("9".to_string());
        }
        let color = self.color.or(self.role.map(|v| palette.color(v)));
        codes.extend(color.and_then(Color::fg_code));
        codes.extend(self.bg.and_then(Color::bg_code));
        codes
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

impl Span {
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }

    pub fn plain(text: impl Into<String>) -> Self {
        Self::new(text, Style::default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub spans: Vec<Span>,
}

impl Line {
    pub fn new(spans: Vec<Span>) -> Self {
        Self { spans }
    }

    pub fn plain_text(&self) -> String {
        self.spans.iter().map(|v| v.text.as_str()).collect()
    }

    /// With the escape codes of the terminal, or without when there is no color.
    pub fn to_ansi(&self, palette: &Palette, color: bool) -> String {
        if !color {
            return self.plain_text();
        }
        let mut out = String::new();
        for span in &self.spans {
            let codes = span.style.codes(palette);
            match codes.is_empty() {
                true => out.push_str(&span.text),
                false => out.push_str(&format!("\x1b[{}m{}\x1b[0m", codes.join(";"), span.text)),
            }
        }
        out
    }
}

/// Without the escape codes of the terminal.
#[cfg(test)]
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let _ = chars.by_ref().find(char::is_ascii_alphabetic);
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Color, Line, Palette, Role, Span, Style};

    use std::collections::HashMap;

    #[test]
    fn colors_are_those_of_the_terminal_unless_the_user_chooses() {
        let palette = Palette::default();
        assert_eq!(palette.color(Role::Error), Color::Ansi(1));
        assert_eq!(palette.color(Role::Text), Color::Default);
        let group = |group: &str, key: &str, value: &str| {
            let entries = HashMap::from([(key.to_string(), value.to_string())]);
            HashMap::from([(group.to_string(), entries)])
        };
        let mine = Palette::from_config(&group("reply", "heading", "#7aa2f7")).unwrap();
        assert_eq!(mine.color(Role::Heading), Color::Rgb(0x7a, 0xa2, 0xf7));
        assert_eq!(mine.color(Role::Link), Color::Ansi(6));
        let error = Palette::from_config(&group("reply", "keyword", "blue")).unwrap_err();
        assert!(error.to_string().contains("list_marker"), "{error}");
        let error = Palette::from_config(&group("status", "x", "blue")).unwrap_err();
        assert!(
            error.to_string().contains("reply, code, notes or ui"),
            "{error}"
        );
        assert!(Color::parse("#12345").is_err() && Color::parse("blu").is_err());
        assert_eq!(palette.color(Role::UiBorder), Color::Default);
        assert_eq!(palette.color(Role::UiAccent), Color::Default);
        assert_eq!(palette.color(Role::UserBar), Color::Default);
        let ui_mine = Palette::from_config(&group("ui", "user_bar", "#a6e3a1")).unwrap();
        assert_eq!(ui_mine.color(Role::UserBar), Color::Rgb(0xa6, 0xe3, 0xa1));
    }

    #[test]
    fn a_line_prints_with_or_without_color() {
        let style = Style {
            italic: true,
            ..Style::role(Role::Error)
        };
        let line = Line::new(vec![Span::plain("a "), Span::new("b", style)]);
        let palette = Palette::default();
        assert_eq!(line.to_ansi(&palette, true), "a \x1b[3;31mb\x1b[0m");
        assert_eq!(line.to_ansi(&palette, false), "a b");
    }

    #[test]
    fn code_bg_auto_parses_and_shades_dark_black_and_light_themes() {
        assert_eq!(Color::parse("auto").unwrap(), Color::Auto);
        // Dark theme (Catppuccin Mocha #1e1e2e) darkens slightly.
        let (r, g, b) = super::shade_code_bg((30, 30, 46));
        assert!(r < 30 && g < 30 && b < 46, "got ({r},{g},{b})");
        // Pure black lifts slightly so code boxes stay distinct.
        let (r0, g0, b0) = super::shade_code_bg((0, 0, 0));
        assert!(r0 > 0 && g0 > 0 && b0 > 0, "got ({r0},{g0},{b0})");
        // Light theme (#ffffff) tints subtly darker.
        let (rl, gl, bl) = super::shade_code_bg((255, 255, 255));
        assert!(
            rl < 255 && rl > 220 && gl == rl && bl == rl,
            "got ({rl},{gl},{bl})"
        );
    }

    #[test]
    fn status_bar_bg_blends_border_color_with_terminal_background() {
        let blended = super::blend_rgb((104, 158, 240), (30, 30, 46), 24, 100);
        // Should move from (30, 30, 46) toward blue (104, 158, 240)
        assert!(blended.0 > 30 && blended.0 < 104);
        assert!(blended.1 > 30 && blended.1 < 158);
        assert!(blended.2 > 46 && blended.2 < 240);
        assert!(
            blended.2 > blended.0,
            "blue channel should dominate: {blended:?}"
        );
    }
}
