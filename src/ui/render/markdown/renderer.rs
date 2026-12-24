use super::highlight::{CODE_THEME, MAX_CODE_CONTEXT, SYNTAX_SET, find_syntax};
use super::inline::{blockquote_prefix_width, dim, inline, is_decorative_rule, is_rule};
use super::table::table;
use super::wrap::{StyledWrappedLine, WrapJoin, hang_of, wrap_line, wrap_line_with_joins};
use crate::base::style::{Line, Palette, Role, Span, Style};

use anyhow::{Result, anyhow};
use crossterm::terminal;
use syntect::easy::HighlightLines;
use syntect::highlighting::FontStyle;
use syntect::parsing::SyntaxReference;
use unicode_width::UnicodeWidthStr;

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
