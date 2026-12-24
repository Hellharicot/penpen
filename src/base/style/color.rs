use anyhow::{Result, bail};

use std::sync::{LazyLock, RwLock};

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

    pub(super) fn fg_code(self) -> Option<String> {
        match self {
            Color::Default | Color::Auto => None,
            Color::Ansi(n) if n < 8 => Some(format!("{}", 30 + n)),
            Color::Ansi(n) => Some(format!("{}", 90 + n - 8)),
            Color::Rgb(r, g, b) => Some(format!("38;2;{r};{g};{b}")),
        }
    }

    pub(super) fn bg_code(self) -> Option<String> {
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
