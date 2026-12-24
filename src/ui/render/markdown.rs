//! Markdown rendered into styled lines: headings, emphasis, strong, strikethrough, inline
//! code, links, lists, quotes, rules, tables, and code blocks highlighted in their language.
//!
//! It goes line by line, so that a reply can be shown as it arrives: each complete line is
//! rendered once. Only a table waits for its last row, as its columns depend on all of them.
use crate::base::decode_bin;
use crate::base::style::{Line, Palette, Role, Span, Style};

use anyhow::{Result, anyhow};
use crossterm::terminal;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use syntect::easy::HighlightLines;
use syntect::highlighting::{
    Color as SyntectColor, FontStyle, ScopeSelectors, StyleModifier, Theme, ThemeItem,
    ThemeSettings,
};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use unicode_width::UnicodeWidthStr;

use std::str::FromStr;
use std::sync::LazyLock;

/// Comes from <https://github.com/sharkdp/bat/raw/5e77ca37e89c873e4490b42ff556370dc5c6ba4f/assets/syntaxes.bin>
const SYNTAXES: &[u8] = include_bytes!("../../../assets/syntaxes.bin");

static SYNTAX_SET: LazyLock<SyntaxSet> =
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
static CODE_THEME: LazyLock<Theme> = LazyLock::new(|| {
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

/// How a wrapped visual line joins with the preceding visual line when copying text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WrapJoin {
    /// Separate logical line (join with `"\n"`).
    #[default]
    Newline,
    /// Word-wrapped continuation where whitespace was consumed at the wrap boundary (join with `" "`).
    Space,
    /// Hard-wrapped continuation mid-word or character-wrapped (join with `""`).
    Direct,
}

/// One styled line rendered by `MarkdownRender`, carrying copy-extraction metadata so TUI
/// selection skips UI chrome/gutters and rejoins soft-wrapped lines cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledWrappedLine {
    pub line: Line,
    /// First display column belonging to copyable text (skips blockquote `"│ "` or wrap hang indent).
    pub content_start: usize,
    /// True for pure decorative rules (`────────`).
    pub chrome_only: bool,
    /// How this visual line joins with the preceding line when selected continuously.
    pub wrap_join: WrapJoin,
}

#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    pub palette: Palette,
    pub wrap: Option<String>,
    pub wrap_code: bool,
    /// Without it, the text only keeps its layout.
    pub color: bool,
}

impl RenderOptions {
    pub(crate) fn new(
        palette: Palette,
        wrap: Option<String>,
        wrap_code: bool,
        color: bool,
    ) -> Self {
        Self {
            palette,
            wrap,
            wrap_code,
            color,
        }
    }
}

/// Past this many lines in a block, each one is highlighted without the ones before.
const MAX_CODE_CONTEXT: usize = 300;

pub struct MarkdownRender {
    options: RenderOptions,
    wrap_width: Option<usize>,
    /// The language of the code block, and its lines so far: the highlighter itself cannot be
    /// kept, as it cannot be sent between threads.
    code: Option<&'static SyntaxReference>,
    code_lines: Vec<String>,
    in_code: bool,
    in_think: bool,
    table: Vec<String>,
}

impl MarkdownRender {
    pub fn init(options: RenderOptions) -> Result<Self> {
        let wrap_width = match options.wrap.as_deref() {
            None | Some("no") => None,
            Some(value) => {
                let columns = terminal::size().map(|v| v.0 as usize).ok();
                match value {
                    "auto" => columns,
                    _ => {
                        let width = value
                            .parse::<usize>()
                            .map_err(|_| anyhow!("Invalid wrap value"))?;
                        Some(columns.map_or(width, |v| v.min(width)))
                    }
                }
            }
        };
        Ok(Self {
            options,
            wrap_width,
            code: None,
            code_lines: vec![],
            in_code: false,
            in_think: false,
            table: vec![],
        })
    }

    /// A whole text, such as a reply that was not streamed.
    pub fn render(&mut self, text: &str) -> String {
        let mut out: Vec<String> = text.split('\n').flat_map(|v| self.render_line(v)).collect();
        out.extend(self.flush());
        out.join("\n")
    }

    /// One complete line, as terminal text. Nothing while a table is not finished.
    pub fn render_line(&mut self, line: &str) -> Vec<String> {
        let is_code = self.in_code;
        let lines = self.lines(line);
        lines.iter().map(|v| self.print(v, is_code)).collect()
    }

    /// What waits at the end: a table without a line after it.
    pub fn flush(&mut self) -> Vec<String> {
        let table = self.take_table();
        table.iter().map(|v| self.print(v, false)).collect()
    }

    /// A whole text rendered as structured styled lines (ready for Ratatui).
    pub fn render_styled(&mut self, text: &str) -> Vec<Line> {
        self.render_styled_wrapped(text)
            .into_iter()
            .map(|v| v.line)
            .collect()
    }

    /// A whole text rendered as structured styled lines with copy/wrap metadata.
    pub fn render_styled_wrapped(&mut self, text: &str) -> Vec<StyledWrappedLine> {
        let mut out: Vec<StyledWrappedLine> = text
            .split('\n')
            .flat_map(|v| self.render_styled_wrapped_line(v))
            .collect();
        out.extend(self.flush_styled_wrapped());
        out
    }

    /// One complete line rendered as wrapped styled lines with copy metadata.
    pub fn render_styled_wrapped_line(&mut self, line: &str) -> Vec<StyledWrappedLine> {
        let is_code = self.in_code;
        let lines = self.lines(line);
        lines
            .iter()
            .flat_map(|v| self.wrap_styled_with_meta(v, is_code))
            .collect()
    }

    /// Any buffered table lines at the end of a stream, as styled lines with copy metadata.
    pub fn flush_styled_wrapped(&mut self) -> Vec<StyledWrappedLine> {
        let table = self.take_table();
        table
            .iter()
            .flat_map(|v| self.wrap_styled_with_meta(v, false))
            .collect()
    }

    fn wrap_styled_with_meta(&self, line: &Line, is_code: bool) -> Vec<StyledWrappedLine> {
        if !is_code && is_decorative_rule(line) {
            return vec![StyledWrappedLine {
                line: line.clone(),
                content_start: 0,
                chrome_only: true,
                wrap_join: WrapJoin::Newline,
            }];
        }
        let first_start = if is_code {
            0
        } else {
            blockquote_prefix_width(line)
        };
        let hang = hang_of(line);
        let hang_width: usize = hang.spans.iter().map(|v| v.text.width()).sum();
        let wrapped = match self.wrap_width {
            Some(width) if !is_code || self.options.wrap_code => {
                wrap_line_with_joins(line, &hang, width)
            }
            _ => vec![(line.clone(), WrapJoin::Newline)],
        };
        wrapped
            .into_iter()
            .enumerate()
            .map(|(idx, (l, wrap_join))| StyledWrappedLine {
                line: l,
                content_start: if idx == 0 { first_start } else { hang_width },
                chrome_only: false,
                wrap_join,
            })
            .collect()
    }

    /// Wrapped at the width, with the next lines under the text of the first: after the
    /// marker of an item, or the bar of a quote.
    fn print(&self, line: &Line, is_code: bool) -> String {
        let lines = match self.wrap_width {
            Some(width) if !is_code || self.options.wrap_code => {
                wrap_line(line, &hang_of(line), width)
            }
            _ => vec![line.clone()],
        };
        let texts = lines
            .iter()
            .map(|v| v.to_ansi(&self.options.palette, self.options.color));
        texts.collect::<Vec<_>>().join("\n")
    }

    fn lines(&mut self, line: &str) -> Vec<Line> {
        let line = line.replace('\t', "    ");
        let trimmed = line.trim_start();
        if self.in_think || trimmed.starts_with("<think>") {
            self.in_think = !line.contains("</think>");
            let style = Style {
                italic: true,
                ..Style::role(Role::Dim)
            };
            return vec![Line::new(vec![Span::new(line.clone(), style)])];
        }
        if self.in_code {
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                self.in_code = false;
                self.code = None;
                self.code_lines.clear();
                return vec![dim(&line)];
            }
            return vec![self.code_line(&line)];
        }
        if let Some(fence) = ["```", "~~~"].iter().find(|v| trimmed.starts_with(**v)) {
            let lang = trimmed[fence.len()..].trim();
            self.in_code = true;
            self.code = find_syntax(lang);
            return vec![dim(&line)];
        }
        if trimmed.starts_with('|') {
            self.table.push(line.trim().to_string());
            return vec![];
        }
        let mut out = self.take_table();
        if is_rule(trimmed) {
            let width = self.wrap_width.unwrap_or(40).min(40);
            out.push(dim(&"─".repeat(width)));
            return out;
        }
        let indent = line.len() - trimmed.len();
        let mut spans = vec![Span::plain(" ".repeat(indent))];
        spans.extend(inline(trimmed));
        out.push(Line::new(spans));
        out
    }

    fn code_line(&mut self, line: &str) -> Line {
        let Some(syntax) = self.code else {
            return Line::new(vec![Span::plain(line)]);
        };
        let mut highlighter = HighlightLines::new(syntax, &CODE_THEME);
        if self.code_lines.len() < MAX_CODE_CONTEXT {
            for before in &self.code_lines {
                let _ = highlighter.highlight_line(before, &SYNTAX_SET);
            }
            self.code_lines.push(format!("{line}\n"));
        }
        let text = format!("{line}\n");
        let Ok(ranges) = highlighter.highlight_line(&text, &SYNTAX_SET) else {
            return Line::new(vec![Span::plain(line)]);
        };
        let ranges = ranges
            .into_iter()
            .map(|(style, text)| (style, text.trim_end_matches('\n')));
        let ranges = ranges.filter(|(_, text)| !text.is_empty());
        let spans = ranges.into_iter().map(|(style, text)| {
            let fg = style.foreground;
            let role = match fg.a {
                0 => Role::from_index(fg.r as usize),
                _ => Role::Text,
            };
            let style = Style {
                italic: style.font_style.contains(FontStyle::ITALIC),
                ..Style::role(role)
            };
            Span::new(text, style)
        });
        Line::new(spans.collect())
    }

    fn take_table(&mut self) -> Vec<Line> {
        if self.table.is_empty() {
            return vec![];
        }
        let rows = std::mem::take(&mut self.table);
        table(&rows, self.wrap_width)
    }
}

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

fn dim(text: &str) -> Line {
    Line::new(vec![Span::new(text, Style::role(Role::Dim))])
}

fn is_rule(line: &str) -> bool {
    let line: String = line.chars().filter(|v| !v.is_whitespace()).collect();
    line.len() >= 3
        && ["-", "*", "_"]
            .iter()
            .any(|v| line.chars().all(|c| c.to_string() == *v))
}

fn find_syntax(lang: &str) -> Option<&'static SyntaxReference> {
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

/// The spans of one line of Markdown, with its marker: a heading, an item, a quote.
fn inline(text: &str) -> Vec<Span> {
    let mut spans = vec![];
    let (mut bold, mut italic, mut strike, mut heading, mut quote) = (0, 0, 0, None, false);
    let mut links: Vec<String> = vec![];
    let mut ordered: Option<u64> = None;
    let options = Options::ENABLE_STRIKETHROUGH;
    let style =
        |bold: i32, italic: i32, strike: i32, heading: Option<u8>, quote: bool, link: bool| {
            let role = match (heading, link, quote) {
                (Some(_), _, _) => Some(Role::Heading),
                (_, true, _) => Some(Role::Link),
                (_, _, true) => Some(Role::Quote),
                _ => None,
            };
            Style {
                role,
                bold: bold > 0 || heading.is_some(),
                italic: italic > 0 || quote,
                underline: link || heading == Some(1),
                strike: strike > 0,
                ..Style::default()
            }
        };
    let mut link_text = String::new();
    for event in Parser::new_ext(text, options) {
        let current = style(bold, italic, strike, heading, quote, !links.is_empty());
        match event {
            Event::Start(Tag::Heading { level, .. }) => heading = Some(level as u8),
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic -= 1,
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold -= 1,
            Event::Start(Tag::Strikethrough) => strike += 1,
            Event::End(TagEnd::Strikethrough) => strike -= 1,
            Event::Start(Tag::BlockQuote(_)) => {
                spans.push(Span::new("│ ", Style::role(Role::Dim)));
                quote = true;
            }
            Event::Start(Tag::List(start)) => ordered = start,
            Event::Start(Tag::Item) => {
                let marker = match ordered.as_mut() {
                    Some(n) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    None => "• ".to_string(),
                };
                spans.push(Span::new(marker, Style::role(Role::ListMarker)));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                links.push(dest_url.to_string());
                link_text.clear();
            }
            Event::End(TagEnd::Link) => {
                let url = links.pop().unwrap_or_default();
                if !url.is_empty() && url != link_text && !url.starts_with('#') {
                    spans.push(Span::new(format!(" <{url}>"), Style::role(Role::Dim)));
                }
            }
            Event::Text(text) => {
                link_text.push_str(&text);
                spans.push(Span::new(text.to_string(), current));
            }
            Event::Code(code) => {
                spans.push(Span::new(code.to_string(), Style::role(Role::InlineCode)))
            }
            Event::SoftBreak | Event::HardBreak => spans.push(Span::plain(" ")),
            Event::Html(text) | Event::InlineHtml(text) => {
                spans.push(Span::new(text.to_string(), current))
            }
            Event::Rule => spans.push(Span::new("─".repeat(40), Style::role(Role::Dim))),
            _ => {}
        }
    }
    if spans.is_empty() && !text.trim().is_empty() {
        spans.push(Span::plain(text));
    }
    spans
}

/// Rows of `| a | b |`, with their columns aligned. The row of dashes is drawn again. When
/// the table is wider than `width`, its widest columns narrow, and their cells wrap.
fn table(rows: &[String], width: Option<usize>) -> Vec<Line> {
    let cells = |row: &str| -> Vec<String> {
        let row = row.trim().trim_start_matches('|').trim_end_matches('|');
        row.split('|').map(|v| v.trim().to_string()).collect()
    };
    let is_separator = |row: &[String]| {
        row.iter()
            .all(|v| !v.is_empty() && v.chars().all(|c| matches!(c, '-' | ':' | ' ')))
    };
    let rows: Vec<Vec<String>> = rows.iter().map(|v| cells(v)).collect();
    let has_header = rows.get(1).is_some_and(|v| is_separator(v));
    let body: Vec<&Vec<String>> = rows.iter().filter(|v| !is_separator(v)).collect();
    let rendered: Vec<Vec<Vec<Span>>> = body
        .iter()
        .map(|row| row.iter().map(|cell| inline(cell)).collect())
        .collect();
    let columns = rendered.iter().map(Vec::len).max().unwrap_or_default();
    let span_width = |spans: &[Span]| spans.iter().map(|v| v.text.width()).sum::<usize>();
    let mut widths: Vec<usize> = (0..columns)
        .map(|i| {
            let cells = rendered.iter().filter_map(|v| v.get(i));
            cells.map(|v| span_width(v)).max().unwrap_or_default()
        })
        .collect();
    fit(
        &mut widths,
        width.map(|v| v.saturating_sub(3 * columns.saturating_sub(1))),
    );
    let mut lines = vec![];
    for (i, row) in rendered.into_iter().enumerate() {
        let is_header = has_header && i == 0;
        let wrapped: Vec<Vec<Line>> = widths
            .iter()
            .enumerate()
            .map(|(column, cell_width)| {
                let cell = row.get(column).cloned().unwrap_or_default();
                let cell = Line::new(cell);
                wrap_line(&cell, &Line::default(), *cell_width)
            })
            .collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
        for row_line in 0..height {
            lines.push(build_table_row_line(
                &widths, &wrapped, row_line, is_header, span_width,
            ));
        }
        if is_header {
            let rule: Vec<String> = widths.iter().map(|v| "─".repeat(*v)).collect();
            lines.push(dim(&rule.join("─┼─")));
        }
    }
    lines
}

fn build_table_row_line(
    widths: &[usize],
    wrapped: &[Vec<Line>],
    row_line: usize,
    is_header: bool,
    span_width: impl Fn(&[Span]) -> usize,
) -> Line {
    let mut spans = vec![];
    for (column, cell_width) in widths.iter().enumerate() {
        if column > 0 {
            spans.push(Span::new(" │ ", Style::role(Role::Dim)));
        }
        let part = wrapped[column].get(row_line).cloned().unwrap_or_default();
        let padding = cell_width.saturating_sub(span_width(&part.spans));
        spans.extend(part.spans.into_iter().map(|mut span| {
            span.style.bold |= is_header;
            span
        }));
        spans.push(Span::plain(" ".repeat(padding)));
    }
    Line::new(spans)
}

/// Narrows the widest columns until they fit in `room`, none under a few characters.
fn fit(widths: &mut [usize], room: Option<usize>) {
    const MIN_WIDTH: usize = 6;
    let Some(room) = room else {
        return;
    };
    while widths.iter().sum::<usize>() > room {
        let Some(widest) = (0..widths.len()).max_by_key(|i| widths[*i]) else {
            return;
        };
        if widths[widest] <= MIN_WIDTH {
            return;
        }
        widths[widest] -= 1;
    }
}

/// What starts the next lines of a wrapped one: the indent, and the width of the marker of an
/// item, or the bar of a quote again.
fn hang_of(line: &Line) -> Line {
    let mut spans = line.spans.iter().filter(|v| !v.text.is_empty());
    let mut hang = vec![];
    let mut first = spans.next();
    if let Some(span) = first.filter(|v| v.text.trim().is_empty()) {
        hang.push(Span::plain(span.text.clone()));
        first = spans.next();
    }
    if let Some(span) = first {
        let is_marker = span.style.role == Some(Role::ListMarker)
            && (span.text == "• " || span.text.trim_end().ends_with('.'));
        if is_marker {
            hang.push(Span::plain(" ".repeat(span.text.width())));
        } else if span.text == "│ " {
            hang.push(span.clone());
        }
    }
    if hang.is_empty() {
        let text = line.plain_text();
        let indent = text.len() - text.trim_start().len();
        hang.push(Span::plain(" ".repeat(indent)));
    }
    Line::new(hang)
}

/// Display width of any leading blockquote prefix(es) (`"│ "`, plus leading indent) on `line`.
fn blockquote_prefix_width(line: &Line) -> usize {
    let mut width = 0usize;
    let mut found = false;
    for span in line.spans.iter().filter(|v| !v.text.is_empty()) {
        if span.text.trim().is_empty() {
            width += span.text.width();
            continue;
        }
        if span.text == "│ " && span.style == Style::role(Role::Dim) {
            width += span.text.width();
            found = true;
            continue;
        }
        break;
    }
    if found { width } else { 0 }
}

fn is_decorative_rule(line: &Line) -> bool {
    line.spans.len() == 1
        && line.spans[0].style == Style::role(Role::Dim)
        && !line.spans[0].text.is_empty()
        && line.spans[0].text.chars().all(|c| c == '─')
}

/// Words go on the next line when they do not fit; one longer than a whole line is cut.
fn wrap_line(line: &Line, hang: &Line, width: usize) -> Vec<Line> {
    wrap_line_with_joins(line, hang, width)
        .into_iter()
        .map(|(l, _)| l)
        .collect()
}

fn wrap_line_with_joins(line: &Line, hang: &Line, width: usize) -> Vec<(Line, WrapJoin)> {
    let hang_width: usize = hang.spans.iter().map(|v| v.text.width()).sum();
    if width <= hang_width + 1 || line.plain_text().width() <= width {
        return vec![(line.clone(), WrapJoin::Newline)];
    }
    let mut lines: Vec<(Line, WrapJoin)> = vec![];
    let mut current: Vec<Span> = vec![];
    let mut current_width = 0;
    let mut is_first = true;
    let mut current_join = WrapJoin::Newline;
    for span in &line.spans {
        let mut state = WrapState {
            lines: &mut lines,
            current: &mut current,
            current_width: &mut current_width,
            is_first: &mut is_first,
            current_join: &mut current_join,
            hang: &hang.spans,
            hang_width,
            width,
        };
        wrap_span_words(&mut state, span);
    }
    if current_width > hang_width || lines.is_empty() {
        lines.push((Line::new(current), current_join));
    }
    lines
}

struct WrapState<'a> {
    lines: &'a mut Vec<(Line, WrapJoin)>,
    current: &'a mut Vec<Span>,
    current_width: &'a mut usize,
    is_first: &'a mut bool,
    current_join: &'a mut WrapJoin,
    hang: &'a [Span],
    hang_width: usize,
    width: usize,
}

impl WrapState<'_> {
    fn new_line(&mut self, consumed_space: bool) -> bool {
        let mut had_space = consumed_space;
        // The space before the break stays behind.
        if self.current.len() > 1
            && self
                .current
                .last()
                .is_some_and(|v| v.text.trim().is_empty())
        {
            self.current.pop();
            had_space = true;
        }
        self.lines
            .push((Line::new(std::mem::take(self.current)), *self.current_join));
        self.current.extend(self.hang.iter().cloned());
        *self.current_width = self.hang_width;
        had_space
    }
}

fn wrap_span_words(state: &mut WrapState<'_>, span: &Span) {
    for word in split_words(&span.text) {
        let is_space = word.trim().is_empty();
        let word_width = word.width();
        if *state.current_width + word_width > state.width
            && *state.current_width > state.hang_width
        {
            let had_space = state.new_line(is_space);
            *state.current_join = if had_space {
                WrapJoin::Space
            } else {
                WrapJoin::Direct
            };
            *state.is_first = false;
            if is_space {
                continue;
            }
        }
        if is_space && !*state.is_first && *state.current_width == state.hang_width {
            *state.current_join = WrapJoin::Space;
            continue;
        }
        let mut rest = word;
        while *state.current_width + rest.width() > state.width {
            let room = state.width - *state.current_width;
            let cut: String = take_width(rest, room.max(1));
            state.current.push(Span::new(cut.clone(), span.style));
            rest = &rest[cut.len()..];
            state.new_line(false);
            *state.current_join = WrapJoin::Direct;
            *state.is_first = false;
        }
        if !rest.is_empty() {
            state.current.push(Span::new(rest, span.style));
            *state.current_width += rest.width();
        }
    }
}

/// Words, and the spaces between them, in order.
fn split_words(text: &str) -> Vec<&str> {
    let mut words = vec![];
    let mut start = 0;
    let mut in_space = None;
    for (i, c) in text.char_indices() {
        let is_space = c == ' ';
        if in_space.is_some_and(|v| v != is_space) {
            words.push(&text[start..i]);
            start = i;
        }
        in_space = Some(is_space);
    }
    if start < text.len() {
        words.push(&text[start..]);
    }
    words
}

/// The longest start of `text` that fits in `width` columns.
fn take_width(text: &str, width: usize) -> String {
    let mut taken = String::new();
    for c in text.chars() {
        if (taken.clone() + &c.to_string()).width() > width {
            break;
        }
        taken.push(c);
    }
    if taken.is_empty() {
        taken.extend(text.chars().next());
    }
    taken
}

#[cfg(test)]
mod tests {
    use super::{MarkdownRender, RenderOptions};
    use crate::base::style::Palette;

    fn render(text: &str, color: bool) -> String {
        let options = RenderOptions::new(Palette::default(), None, false, color);
        MarkdownRender::init(options).unwrap().render(text)
    }

    #[test]
    fn markdown_is_rendered_not_shown() {
        let plain = render(
            "# Title\nSome *italic*, **bold**, ~~gone~~ and `code`.\n- one\n- two\n1. first\n> quoted\n[PenPen](https://example.com)\n---",
            false,
        );
        let lines: Vec<&str> = plain.lines().collect();
        assert_eq!(lines[0], "Title");
        assert_eq!(lines[1], "Some italic, bold, gone and code.");
        assert_eq!(lines[2], "• one");
        assert_eq!(lines[4], "1. first");
        assert_eq!(lines[5], "│ quoted");
        assert_eq!(lines[6], "PenPen <https://example.com>");
        assert!(lines[7].starts_with("───"));
        let colored = render("Some *italic* and **bold**", true);
        assert!(colored.contains("\x1b[3mitalic\x1b[0m"), "{colored:?}");
        assert!(colored.contains("\x1b[1mbold\x1b[0m"), "{colored:?}");
    }

    #[test]
    fn code_is_highlighted_with_the_palette_and_kept_as_is() {
        let text = "```rust\nfn main() { let x = \"s\"; } // done\n```";
        let plain = render(text, false);
        assert_eq!(
            plain.lines().nth(1),
            Some("fn main() { let x = \"s\"; } // done")
        );
        let colored = render(text, true);
        // Keyword, string and comment take the colors of the terminal.
        assert!(colored.contains("\x1b[35mfn"), "{colored:?}");
        assert!(colored.contains("\x1b[32m"), "{colored:?}");
        assert!(colored.contains("\x1b[3;90m"), "{colored:?}");
        // Inside a block, Markdown is not rendered.
        assert!(render("```\n**not bold**\n```", false).contains("**not bold**"));
    }

    #[test]
    fn tables_are_aligned_once_complete() {
        let plain = render(
            "| Name | Role |\n|---|---|\n| coder | changes *code* |\n| researcher | web |\nAfter",
            false,
        );
        let lines: Vec<&str> = plain.lines().collect();
        assert_eq!(lines[0], "Name       │ Role        ");
        assert!(lines[1].starts_with("───────────┼─"));
        assert_eq!(lines[2], "coder      │ changes code");
        assert_eq!(lines[4], "After");
    }

    #[test]
    fn nested_items_keep_their_indent_and_thinking_is_dim() {
        let plain = render("- top\n    - nested", false);
        assert_eq!(plain, "• top\n    • nested");
        let colored = render("<think>\nhmm\n</think>\nDone", true);
        assert!(colored.contains("\x1b[3;90mhmm"), "{colored:?}");
    }
}

#[cfg(test)]
mod overflow_tests {
    use super::{MarkdownRender, RenderOptions};
    use crate::base::style::Palette;
    use unicode_width::UnicodeWidthStr;

    fn render(text: &str, width: &str, wrap_code: bool) -> String {
        let options = RenderOptions::new(Palette::default(), Some(width.into()), wrap_code, false);
        MarkdownRender::init(options).unwrap().render(text)
    }

    #[test]
    fn long_lines_wrap_under_their_text() {
        let text = "- an item with quite a few words that cannot fit on one line\n> a quote with quite a few words in it too";
        let lines: Vec<String> = render(text, "24", false)
            .lines()
            .map(String::from)
            .collect();
        assert!(lines.iter().all(|v| v.width() <= 24), "{lines:#?}");
        assert!(lines[0].starts_with("• an item"), "{lines:#?}");
        assert!(
            lines[1].starts_with("  ") && !lines[1].starts_with("   "),
            "{lines:#?}"
        );
        let quote = lines
            .iter()
            .position(|v| v.starts_with("│ a quote"))
            .unwrap();
        assert!(lines[quote + 1].starts_with("│ "), "{lines:#?}");
        // A word longer than the line is cut, rather than overflowing.
        let long = render(&"x".repeat(50), "20", false);
        assert!(long.lines().all(|v| v.width() <= 20), "{long}");
    }

    #[test]
    fn code_keeps_its_lines_unless_asked() {
        let text = format!("```\n{}\n```", "let value = 1; ".repeat(5));
        assert!(render(&text, "20", false).lines().any(|v| v.width() > 20));
        assert!(render(&text, "20", true).lines().all(|v| v.width() <= 20));
    }

    #[test]
    fn a_wide_table_narrows_and_wraps_its_cells() {
        let text = "| Agent | What it does |\n|---|---|\n| coder | Changes the code of the current project, and checks the change |\n| researcher | Searches the web |";
        let out = render(text, "40", false);
        assert!(out.lines().all(|v| v.width() <= 40), "{out}");
        assert!(out.lines().count() > 4, "the long cell wraps: {out}");
        assert!(out.contains("researcher"), "{out}");
    }

    #[test]
    fn styled_rendering_exposes_structured_lines_with_roles() {
        use crate::base::style::Role;
        let options = RenderOptions::new(Palette::default(), None, false, true);
        let mut renderer = MarkdownRender::init(options).unwrap();
        let lines = renderer.render_styled("# Title\n\nSome `code` and **bold**");
        assert_eq!(lines.len(), 3);
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|s| s.style.role == Some(Role::Heading))
        );
        assert!(
            lines[2]
                .spans
                .iter()
                .any(|s| s.style.role == Some(Role::InlineCode))
        );
        assert!(lines[2].spans.iter().any(|s| s.style.bold));
    }

    #[test]
    fn styled_wrapped_tracks_joins_blockquote_gutters_and_rules() {
        use super::WrapJoin;
        let options = RenderOptions::new(Palette::default(), Some("18".into()), false, true);
        let mut renderer = MarkdownRender::init(options).unwrap();
        let text = "> quoted sentence that wraps\n---\n- bullet item that wraps\nhttps://example.com/verylongpath";
        let lines = renderer.render_styled_wrapped(text);

        // Blockquote lines skip `"│ "` and join with Space.
        let quote_lines: Vec<_> = lines
            .iter()
            .filter(|l| l.line.plain_text().starts_with("│ "))
            .collect();
        assert!(quote_lines.len() >= 2, "{quote_lines:?}");
        assert_eq!(quote_lines[0].content_start, 2);
        assert_eq!(quote_lines[0].wrap_join, WrapJoin::Newline);
        assert_eq!(quote_lines[1].content_start, 2);
        assert_eq!(quote_lines[1].wrap_join, WrapJoin::Space);

        // Horizontal rule is marked chrome_only.
        assert!(
            lines
                .iter()
                .any(|l| l.chrome_only && l.line.plain_text().contains('─'))
        );

        // Bullet continuation skips hanging indent (`2`) and joins with Space.
        let bullet_idx = lines
            .iter()
            .position(|l| l.line.plain_text().starts_with("• "))
            .unwrap();
        assert_eq!(lines[bullet_idx].content_start, 0);
        assert_eq!(lines[bullet_idx + 1].content_start, 2);
        assert_eq!(lines[bullet_idx + 1].wrap_join, WrapJoin::Space);

        // Hard-wrapped URL continuation joins directly with no space.
        let url_idx = lines
            .iter()
            .position(|l| l.line.plain_text().starts_with("https://"))
            .unwrap();
        assert_eq!(lines[url_idx + 1].wrap_join, WrapJoin::Direct);
    }
}
