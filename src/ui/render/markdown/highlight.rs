use crate::base::decode_bin;
use crate::base::style::{Line, Role, Span, Style};

use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color as SyntectColor, FontStyle, ScopeSelectors, StyleModifier, Theme, ThemeItem,
    ThemeSettings,
};
use syntect::parsing::{SyntaxReference, SyntaxSet};

use std::str::FromStr;
use std::sync::LazyLock;

/// Comes from <https://github.com/sharkdp/bat/raw/5e77ca37e89c873e4490b42ff556370dc5c6ba4f/assets/syntaxes.bin>
const SYNTAXES: &[u8] = include_bytes!("../../../../assets/syntaxes.bin");

pub(super) static SYNTAX_SET: LazyLock<SyntaxSet> =
    LazyLock::new(|| decode_bin(SYNTAXES).expect("a valid syntaxes binary"));

/// The scopes of the code, and the role that colors them.
const CODE_SCOPES: [(&str, Role); 8] = [
    ("comment", Role::Comment),
    ("string, constant.character", Role::String),
    ("constant.numeric, constant.language", Role::Number),
    ("keyword, storage, variable.language", Role::Keyword),
    (
        "entity.name.function, support.function, meta.function-call",
        Role::Function,
    ),
    (
        "entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, support.type, support.class",
        Role::Type,
    ),
    (
        "entity.name.tag, entity.other.attribute-name",
        Role::Keyword,
    ),
    ("markup.heading", Role::Heading),
];

/// A theme whose colors are roles, so that the code takes the colors of the palette: the
/// red channel holds the index of the role, and the alpha channel is 0.
pub(super) static CODE_THEME: LazyLock<Theme> = LazyLock::new(|| {
    let role = |role: Role| SyntectColor {
        r: role.index() as u8,
        g: 0,
        b: 0,
        a: 0,
    };
    let scopes = CODE_SCOPES.iter().map(|(scopes, color)| ThemeItem {
        scope: ScopeSelectors::from_str(scopes).expect("valid scopes"),
        style: StyleModifier {
            foreground: Some(role(*color)),
            background: None,
            font_style: (*color == Role::Comment).then_some(FontStyle::ITALIC),
        },
    });
    Theme {
        settings: ThemeSettings {
            foreground: Some(role(Role::Text)),
            ..Default::default()
        },
        scopes: scopes.collect(),
        ..Default::default()
    }
});

/// Past this many lines in a block, each one is highlighted without the ones before.
pub(super) const MAX_CODE_CONTEXT: usize = 300;

/// Highlights a complete code block (in a single pass) into styled `Line`s using PenPen's palette roles.
pub fn highlight_code_lines(lang: &str, lines: &[&str]) -> Vec<Line> {
    let Some(syntax) = find_syntax(lang) else {
        return lines
            .iter()
            .map(|l| Line::new(vec![Span::plain(l.replace('\t', "    "))]))
            .collect();
    };
    let mut highlighter = HighlightLines::new(syntax, &CODE_THEME);
    lines
        .iter()
        .map(|raw| {
            let expanded = raw.replace('\t', "    ");
            let text = format!("{expanded}\n");
            let Ok(ranges) = highlighter.highlight_line(&text, &SYNTAX_SET) else {
                return Line::new(vec![Span::plain(expanded)]);
            };
            let spans: Vec<Span> = ranges
                .into_iter()
                .map(|(style, s)| (style, s.trim_end_matches('\n')))
                .filter(|(_, s)| !s.is_empty())
                .map(|(style, s)| {
                    let fg = style.foreground;
                    let role = match fg.a {
                        0 => Role::from_index(fg.r as usize),
                        _ => Role::Text,
                    };
                    let st = Style {
                        italic: style.font_style.contains(FontStyle::ITALIC),
                        ..Style::role(role)
                    };
                    Span::new(s, st)
                })
                .collect();
            Line::new(spans)
        })
        .collect()
}

pub(super) fn find_syntax(lang: &str) -> Option<&'static SyntaxReference> {
    let lang = lang.split_whitespace().next().unwrap_or_default();
    if lang.is_empty() {
        return None;
    }
    let name = match lang.to_ascii_lowercase().as_str() {
        "csharp" => Some("C#"),
        "php" => Some("PHP Source"),
        _ => None,
    };
    match name {
        Some(name) => SYNTAX_SET.find_syntax_by_name(name),
        None => SYNTAX_SET
            .find_syntax_by_token(lang)
            .or_else(|| SYNTAX_SET.find_syntax_by_extension(lang)),
    }
}
