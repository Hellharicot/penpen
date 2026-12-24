use super::color::{Color, ROLES, Role, detected_code_bg};
use crate::base::terminal::NO_COLOR;

use anyhow::{Result, bail};

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

/// The palette of the settings, for what prints outside of a reply: warnings, errors, the
/// penguin. Set at startup, and when `config.yaml` changes.
static PALETTE: LazyLock<RwLock<Palette>> = LazyLock::new(Default::default);

pub fn error_text(input: &str) -> String {
    paint(Role::Error, input)
}

pub fn color_text(input: &str, role: Role) -> String {
    paint(role, input)
}

pub fn dimmed_text(input: &str) -> String {
    paint(Role::Dim, input)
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
    use super::super::color::{Color, Role, blend_rgb, shade_code_bg};
    use super::{Line, Palette, Span, Style};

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
        let (r, g, b) = shade_code_bg((30, 30, 46));
        assert!(r < 30 && g < 30 && b < 46, "got ({r},{g},{b})");
        // Pure black lifts slightly so code boxes stay distinct.
        let (r0, g0, b0) = shade_code_bg((0, 0, 0));
        assert!(r0 > 0 && g0 > 0 && b0 > 0, "got ({r0},{g0},{b0})");
        // Light theme (#ffffff) tints subtly darker.
        let (rl, gl, bl) = shade_code_bg((255, 255, 255));
        assert!(
            rl < 255 && rl > 220 && gl == rl && bl == rl,
            "got ({rl},{gl},{bl})"
        );
    }

    #[test]
    fn status_bar_bg_blends_border_color_with_terminal_background() {
        let blended = blend_rgb((104, 158, 240), (30, 30, 46), 24, 100);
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
