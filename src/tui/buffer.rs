//! Per-circuit structured conversation buffer with cached Markdown rendering,
//! live reasoning folding, and manual-vs-auto-follow scrolling.
use super::event::StreamChunk;
use super::style::{ansi_to_lines, to_ratatui_lines, to_ratatui_style};
use crate::render::{MarkdownRender, RenderOptions, highlight_code_lines};
use crate::utils::icons::{FAILED, NEXT, OK, PAUSED, REASONING, TOOLS, WARNING};
use crate::utils::mascot;
use crate::utils::style::{Color, Line as StyledLine, Palette, Role, Style};
use crate::utils::ui::{Kind, Message};

use ratatui::style::{Modifier, Style as RatStyle};
use ratatui::text::{Line as RatLine, Span as RatSpan};
use unicode_width::UnicodeWidthChar;

use std::time::Instant;

#[derive(Debug, Clone)]
struct ReplyCache {
    width: u16,
    effective_show_thinking: bool,
    color: bool,
    palette: Palette,
    thinking_len: usize,
    answer_len: usize,
    lines: Vec<RatLine<'static>>,
}

#[derive(Debug, Clone)]
enum Entry {
    User(String),
    Command(String),
    Reply {
        thinking: String,
        answer: String,
        streaming: bool,
        thinking_folded: Option<bool>,
        cache: Option<ReplyCache>,
    },
    ToolCall {
        name: String,
        detail: String,
        folded: bool,
    },
    Styled(Vec<StyledLine>),
    Message(Message),
    Step(String),
    Error(String),
}

#[derive(Debug, Default)]
pub struct CircuitBuffer {
    entries: Vec<Entry>,
    pub scroll_from_bottom: usize,
    pub last_scroll_top: usize,
    pub fold_anchors: Vec<(usize, usize)>,
    pub default_fold_tools: bool,
    pub spinner: Option<(String, Instant)>,
    pub busy: bool,
    pub unread: usize,
}

impl CircuitBuffer {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_active(&self) -> bool {
        self.busy || self.spinner.is_some() || self.is_streaming()
    }

    pub fn is_streaming(&self) -> bool {
        matches!(self.entries.last(), Some(Entry::Reply { streaming: true, .. }))
    }

    pub fn mark_read(&mut self) {
        self.unread = 0;
    }

    pub fn bump_unread(&mut self, is_visible: bool) {
        if !is_visible {
            self.unread = self.unread.saturating_add(1);
        }
    }

    pub fn push_user(&mut self, text: String) {
        self.entries.push(Entry::User(text));
        self.scroll_from_bottom = 0;
    }

    pub fn push_command(&mut self, text: String) {
        self.entries.push(Entry::Command(text));
        self.scroll_from_bottom = 0;
    }

    pub fn push_message(&mut self, message: Message) {
        match message {
            Message::ToolCall { name, detail } => {
                self.entries.push(Entry::ToolCall {
                    name,
                    detail,
                    folded: self.default_fold_tools,
                });
            }
            other => self.entries.push(Entry::Message(other)),
        }
    }

    pub fn push_styled(&mut self, lines: Vec<StyledLine>) {
        self.entries.push(Entry::Styled(lines));
    }

    pub fn push_step(&mut self, text: String) {
        self.entries.push(Entry::Step(text));
    }

    pub fn push_error(&mut self, text: String) {
        self.entries.push(Entry::Error(text));
    }

    pub fn start_line(&mut self) {
        if let Some(Entry::Reply { streaming, .. }) = self.entries.last_mut() {
            *streaming = false;
        }
    }

    pub fn stream_start(&mut self) {
        self.entries.push(Entry::Reply {
            thinking: String::new(),
            answer: String::new(),
            streaming: true,
            thinking_folded: None,
            cache: None,
        });
    }

    pub fn stream_chunk(&mut self, chunk: StreamChunk) {
        if !self.is_streaming() && !matches!(chunk, StreamChunk::Done) {
            self.stream_start();
        }
        if let Some(Entry::Reply {
            thinking,
            answer,
            streaming,
            cache,
            ..
        }) = self.entries.last_mut()
        {
            match chunk {
                StreamChunk::Thinking(text) => {
                    thinking.push_str(&text);
                    *cache = None;
                }
                StreamChunk::Text(text) => {
                    answer.push_str(&text);
                    *cache = None;
                }
                StreamChunk::Done => {
                    *streaming = false;
                    *cache = None;
                }
            }
        }
    }

    pub fn stream_end(&mut self) {
        if let Some(Entry::Reply {
            thinking,
            answer,
            streaming,
            cache,
            ..
        }) = self.entries.last_mut()
        {
            *streaming = false;
            *cache = None;
            if thinking.is_empty() && answer.is_empty() {
                self.entries.pop();
            }
        }
    }

    pub fn set_spinner(&mut self, message: Option<String>) {
        self.spinner = message.map(|msg| (msg, Instant::now()));
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(lines);
    }

    pub fn scroll_down(&mut self, lines: usize) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_from_bottom = 0;
    }

    pub fn scroll_to_top(&mut self, total_lines: usize, view_height: usize) {
        self.scroll_from_bottom = total_lines.saturating_sub(view_height);
    }

    /// Toggles the fold state of a reasoning or tool-call header rendered at `visual_line`.
    /// Returns `true` if a foldable header was found and toggled.
    pub fn toggle_fold_at_visual_line(
        &mut self,
        visual_line: usize,
        global_show_thinking: bool,
    ) -> bool {
        let Some(&(_, entry_idx)) = self
            .fold_anchors
            .iter()
            .find(|&&(line_idx, _)| line_idx == visual_line)
        else {
            return false;
        };
        match self.entries.get_mut(entry_idx) {
            Some(Entry::ToolCall { detail, folded, .. }) if !detail.is_empty() => {
                *folded = !*folded;
                true
            }
            Some(Entry::Reply {
                thinking,
                thinking_folded,
                cache,
                ..
            }) if !thinking.trim().is_empty() => {
                let currently_shown = thinking_folded.map(|f| !f).unwrap_or(global_show_thinking);
                *thinking_folded = Some(currently_shown);
                *cache = None;
                true
            }
            _ => false,
        }
    }

    /// Folds or unfolds all tool-call detail blocks and sets the default for new tool calls (`Alt+Z`).
    pub fn set_all_tools_folded(&mut self, folded: bool) {
        self.default_fold_tools = folded;
        for entry in &mut self.entries {
            if let Entry::ToolCall {
                detail,
                folded: f,
                ..
            } = entry
                && !detail.is_empty()
            {
                *f = folded;
            }
        }
    }

    /// Resets per-reply reasoning fold overrides when the user toggles global `Alt+T` / `Ctrl+T`.
    pub fn clear_thinking_fold_overrides(&mut self) {
        for entry in &mut self.entries {
            if let Entry::Reply {
                thinking_folded,
                cache,
                ..
            } = entry
                && thinking_folded.take().is_some()
            {
                *cache = None;
            }
        }
    }

    /// Renders all entries into pre-wrapped visual lines of at most `width` cells.
    /// User prompts are rendered as right-aligned chat blocks of `user_block_width` cells.
    pub fn render_lines(
        &mut self,
        width: u16,
        user_block_width: u16,
        palette: &Palette,
        color: bool,
        show_thinking: bool,
    ) -> Vec<RatLine<'static>> {
        let max_w = width.max(10) as usize;
        let user_w = (user_block_width as usize).min(max_w).max(6.min(max_w));
        self.fold_anchors.clear();
        let mut out = Vec::new();
        for (entry_idx, entry) in self.entries.iter_mut().enumerate() {
            match entry {
                Entry::User(text) => {
                    if !out.is_empty() {
                        out.push(RatLine::default());
                    }
                    out.extend(render_user_block(text, max_w, user_w, palette, color));
                    out.push(RatLine::default());
                }
                Entry::Command(text) => {
                    let prefix_style = to_ratatui_style(Style::role(Role::UiAccent), palette, color);
                    let cmd_style = to_ratatui_style(Style::role(Role::Dim), palette, color);
                    let line = RatLine::from(vec![
                        RatSpan::styled("› ", prefix_style),
                        RatSpan::styled(text.clone(), cmd_style),
                    ]);
                    out.extend(wrap_line(line, max_w));
                }
                Entry::Reply {
                    thinking,
                    answer,
                    streaming: _,
                    thinking_folded,
                    cache,
                } => {
                    let effective_show = thinking_folded.map(|f| !f).unwrap_or(show_thinking);
                    if !thinking.trim().is_empty() {
                        self.fold_anchors.push((out.len(), entry_idx));
                    }
                    let hit = cache.as_ref().is_some_and(|c| {
                        c.width == width
                            && c.effective_show_thinking == effective_show
                            && c.color == color
                            && c.palette == *palette
                            && c.thinking_len == thinking.len()
                            && c.answer_len == answer.len()
                    });
                    if !hit {
                        let rendered = render_reply(
                            thinking,
                            answer,
                            max_w,
                            palette,
                            color,
                            effective_show,
                        );
                        *cache = Some(ReplyCache {
                            width,
                            effective_show_thinking: effective_show,
                            color,
                            palette: palette.clone(),
                            thinking_len: thinking.len(),
                            answer_len: answer.len(),
                            lines: rendered,
                        });
                    }
                    if let Some(c) = cache.as_ref() {
                        out.extend(c.lines.iter().cloned());
                    }
                }
                Entry::ToolCall {
                    name,
                    detail,
                    folded,
                } => {
                    if !detail.is_empty() {
                        self.fold_anchors.push((out.len(), entry_idx));
                    }
                    out.extend(render_tool_call(name, detail, *folded, max_w, palette, color));
                }
                Entry::Styled(lines) => {
                    for line in to_ratatui_lines(lines, palette, color) {
                        out.extend(wrap_line(line, max_w));
                    }
                }
                Entry::Message(msg) => {
                    out.extend(render_message(msg, max_w, palette, color));
                }
                Entry::Step(text) => {
                    let badge = to_ratatui_style(Style::role(Role::UiAccent), palette, color);
                    let body = to_ratatui_style(Style::role(Role::Dim), palette, color);
                    let line = RatLine::from(vec![
                        RatSpan::styled("  build │ ", badge),
                        RatSpan::styled(text.clone(), body),
                    ]);
                    out.extend(wrap_line(line, max_w));
                }
                Entry::Error(text) => {
                    let err_style = to_ratatui_style(Style::role(Role::Error), palette, color);
                    for raw in text.split('\n') {
                        out.extend(wrap_line(
                            RatLine::from(RatSpan::styled(raw.to_string(), err_style)),
                            max_w,
                        ));
                    }
                }
            }
        }
        out
    }
}

fn render_reply(
    thinking: &str,
    answer: &str,
    max_w: usize,
    palette: &Palette,
    color: bool,
    show_thinking: bool,
) -> Vec<RatLine<'static>> {
    let mut lines = Vec::new();
    let trimmed_think = thinking.trim();
    if !trimmed_think.is_empty() {
        let dim = to_ratatui_style(
            Style {
                italic: true,
                ..Style::role(Role::Dim)
            },
            palette,
            color,
        );
        let border = to_ratatui_style(Style::role(Role::Dim), palette, color);
        if show_thinking {
            lines.push(RatLine::from(RatSpan::styled(
                format!("▾ {REASONING} Reasoning"),
                dim,
            )));
            render_indented_block(trimmed_think, max_w, border, dim, &mut lines);
            lines.push(RatLine::default());
        } else {
            let count = trimmed_think.lines().count();
            lines.push(RatLine::from(RatSpan::styled(
                format!("▸ {REASONING} Reasoning ({count} lines — Ctrl+T to show)"),
                dim,
            )));
        }
    }
    if !answer.is_empty() {
        render_markdown_with_code_boxes(answer, max_w, palette, color, &mut lines);
    }
    lines
}


/// Renders multi-line text with `"  │ "` on every visual line (including wrapped lines).
fn render_indented_block(
    text: &str,
    max_w: usize,
    border_style: RatStyle,
    body_style: RatStyle,
    out: &mut Vec<RatLine<'static>>,
) {
    let body_w = max_w.saturating_sub(4).max(1);
    for raw in text.split('\n') {
        for seg in wrap_plain_text(raw, body_w) {
            out.push(RatLine::from(vec![
                RatSpan::styled("  │ ", border_style),
                RatSpan::styled(seg, body_style),
            ]));
        }
    }
}

enum AnswerSegment<'a> {
    Markdown(Vec<&'a str>),
    CodeBlock {
        lang: &'a str,
        lines: Vec<&'a str>,
        closed: bool,
    },
}

fn split_code_blocks(text: &str) -> Vec<AnswerSegment<'_>> {
    let mut segments: Vec<AnswerSegment<'_>> = Vec::new();
    let mut md_lines: Vec<&str> = Vec::new();
    let mut in_code: Option<(&str, &str, Vec<&str>)> = None;

    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if let Some((fence_char, lang, mut code_lines)) = in_code.take() {
            if trimmed.starts_with(fence_char) && trimmed.trim_end().chars().all(|c| c == fence_char.chars().next().unwrap()) {
                segments.push(AnswerSegment::CodeBlock {
                    lang,
                    lines: code_lines,
                    closed: true,
                });
            } else {
                code_lines.push(line);
                in_code = Some((fence_char, lang, code_lines));
            }
            continue;
        }
        if let Some(fence) = ["```", "~~~"].iter().find(|f| trimmed.starts_with(**f)) {
            if !md_lines.is_empty() {
                segments.push(AnswerSegment::Markdown(std::mem::take(&mut md_lines)));
            }
            let lang = trimmed[fence.len()..].trim();
            in_code = Some((*fence, lang, Vec::new()));
        } else {
            md_lines.push(line);
        }
    }

    if let Some((_, lang, code_lines)) = in_code {
        segments.push(AnswerSegment::CodeBlock {
            lang,
            lines: code_lines,
            closed: false,
        });
    } else if !md_lines.is_empty() {
        segments.push(AnswerSegment::Markdown(md_lines));
    }
    segments
}

fn render_markdown_with_code_boxes(
    answer: &str,
    max_w: usize,
    palette: &Palette,
    color: bool,
    out: &mut Vec<RatLine<'static>>,
) {
    for segment in split_code_blocks(answer) {
        match segment {
            AnswerSegment::Markdown(md_lines) => {
                let text = md_lines.join("\n");
                let opts = RenderOptions::new(palette.clone(), Some(max_w.to_string()), false, color);
                match MarkdownRender::init(opts) {
                    Ok(mut md) => {
                        let styled = md.render_styled(&text);
                        for line in to_ratatui_lines(&styled, palette, color) {
                            out.extend(wrap_line(line, max_w));
                        }
                    }
                    Err(_) => {
                        for raw in md_lines {
                            out.extend(wrap_line(RatLine::from(raw.to_string()), max_w));
                        }
                    }
                }
            }
            AnswerSegment::CodeBlock {
                lang,
                lines,
                closed,
            } => {
                render_code_box(lang, &lines, closed, max_w, palette, color, out);
            }
        }
    }
}

fn render_code_box(
    lang: &str,
    code_lines: &[&str],
    closed: bool,
    max_w: usize,
    palette: &Palette,
    color: bool,
    out: &mut Vec<RatLine<'static>>,
) {
    let box_w = max_w.max(12);
    let inner_w = box_w.saturating_sub(4).max(4);
    let code_bg_color = palette.color(Role::CodeBg);
    let code_bg = (code_bg_color != Color::Default).then_some(code_bg_color);
    let border_style = to_ratatui_style(
        Style {
            bg: code_bg,
            ..Style::role(Role::Dim)
        },
        palette,
        color,
    );
    let lang_style = to_ratatui_style(
        Style {
            bold: true,
            bg: code_bg,
            ..Style::role(Role::UiAccent)
        },
        palette,
        color,
    );
    let fill_style = to_ratatui_style(
        Style {
            bg: code_bg,
            ..Style::default()
        },
        palette,
        color,
    );

    // Top border: ╭─ lang ──────╮
    let label = lang.split_whitespace().next().unwrap_or("");
    let top_line = if label.is_empty() {
        RatLine::from(RatSpan::styled(
            format!("╭{}╮", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        ))
    } else {
        let label_w = display_width(label);
        let fill = box_w.saturating_sub(5 + label_w);
        RatLine::from(vec![
            RatSpan::styled("╭─ ", border_style),
            RatSpan::styled(label.to_string(), lang_style),
            RatSpan::styled(format!(" {}╮", "─".repeat(fill)), border_style),
        ])
    };
    out.push(top_line);

    let highlighted = highlight_code_lines(lang, code_lines);
    let rat_lines = to_ratatui_lines(&highlighted, palette, color);
    if rat_lines.is_empty() {
        out.push(RatLine::from(vec![
            RatSpan::styled("│ ", border_style),
            RatSpan::styled(" ".repeat(inner_w), fill_style),
            RatSpan::styled(" │", border_style),
        ]));
    } else {
        for rline in rat_lines {
            for wrapped in wrap_line(rline, inner_w) {
                let w: usize = wrapped
                    .spans
                    .iter()
                    .map(|s| display_width(s.content.as_ref()))
                    .sum();
                let pad = inner_w.saturating_sub(w);
                let mut spans = Vec::with_capacity(wrapped.spans.len() + 3);
                spans.push(RatSpan::styled("│ ", border_style));
                for mut span in wrapped.spans {
                    if let Some(bg) = fill_style.bg {
                        span.style = span.style.bg(bg);
                    }
                    spans.push(span);
                }
                if pad > 0 {
                    spans.push(RatSpan::styled(" ".repeat(pad), fill_style));
                }
                spans.push(RatSpan::styled(" │", border_style));
                out.push(RatLine::from(spans));
            }
        }
    }

    // Bottom border
    let bottom_line = if closed {
        RatLine::from(RatSpan::styled(
            format!("╰{}╯", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        ))
    } else {
        let fill = box_w.saturating_sub(6);
        RatLine::from(RatSpan::styled(
            format!("╰─ … {}╯", "─".repeat(fill)),
            border_style,
        ))
    };
    out.push(bottom_line);
}

fn render_tool_call(
    name: &str,
    detail: &str,
    folded: bool,
    max_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RatLine<'static>> {
    let dim = to_ratatui_style(Style::role(Role::Dim), palette, color);
    let mut out = Vec::new();
    if detail.is_empty() {
        out.extend(wrap_line(
            RatLine::from(RatSpan::styled(format!("  {TOOLS} {name}"), dim)),
            max_w,
        ));
    } else if folded {
        let count = detail.lines().count();
        let unit = if count == 1 { "line" } else { "lines" };
        out.extend(wrap_line(
            RatLine::from(RatSpan::styled(
                format!("▸ {TOOLS} {name} ({count} {unit})"),
                dim,
            )),
            max_w,
        ));
    } else {
        out.extend(wrap_line(
            RatLine::from(RatSpan::styled(format!("▾ {TOOLS} {name}"), dim)),
            max_w,
        ));
        render_indented_block(detail, max_w, dim, dim, &mut out);
    }
    out
}

fn render_message(
    msg: &Message,
    max_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RatLine<'static>> {
    if let Message::ToolCall { name, detail } = msg {
        return render_tool_call(name, detail, false, max_w, palette, color);
    }
    let raw_lines = match msg {
        Message::Note(Kind::Dim, text) => {
            let style = to_ratatui_style(Style::role(Role::Dim), palette, color);
            text.split('\n')
                .map(|l| RatLine::from(RatSpan::styled(l.to_string(), style)))
                .collect()
        }
        Message::Note(kind, text) => {
            let (icon, role) = match kind {
                Kind::Done => (OK, Role::Success),
                Kind::Next => (NEXT, Role::ListMarker),
                Kind::Paused => (PAUSED, Role::Warning),
                Kind::Warning => (WARNING, Role::Warning),
                Kind::Failed | Kind::Dim => (FAILED, Role::Error),
            };
            let icon_style = to_ratatui_style(Style::role(role), palette, color);
            let mut out = Vec::new();
            for (idx, raw) in text.split('\n').enumerate() {
                let mut parsed = ansi_to_lines(raw);
                let mut line = parsed.pop().unwrap_or_default();
                if idx == 0 {
                    line.spans
                        .insert(0, RatSpan::styled(format!("{icon} "), icon_style));
                } else {
                    line.spans.insert(0, RatSpan::raw("  "));
                }
                out.push(line);
            }
            out
        }
        Message::Text(text) => ansi_to_lines(text),
        Message::Heading(title) => {
            let style = to_ratatui_style(
                Style {
                    bold: true,
                    ..Style::role(Role::Heading)
                },
                palette,
                color,
            );
            vec![
                RatLine::default(),
                RatLine::from(RatSpan::styled(format!("───── {title} ─────"), style)),
            ]
        }
        Message::Mood {
            eye,
            fallback,
            text,
        } => {
            if text.is_empty() {
                return Vec::new();
            }
            let role = match eye {
                mascot::Eye::Happy => Role::Success,
                mascot::Eye::Surprised => Role::Warning,
                mascot::Eye::KnockedOut => Role::Error,
                _ => Role::UiAccent,
            };
            let style = to_ratatui_style(Style::role(role), palette, color);
            let prefix = if mascot::is_shown() {
                format!("( {} > ", match eye {
                    mascot::Eye::Open => 'o',
                    mascot::Eye::Closed => '-',
                    mascot::Eye::Happy => '^',
                    mascot::Eye::Surprised => '@',
                    mascot::Eye::KnockedOut => 'x',
                })
            } else {
                format!("{fallback} ")
            };
            let mut out = Vec::new();
            for (idx, raw) in text.split('\n').enumerate() {
                if idx == 0 {
                    out.push(RatLine::from(vec![
                        RatSpan::styled(prefix.clone(), style),
                        RatSpan::raw(raw.to_string()),
                    ]));
                } else {
                    out.push(RatLine::from(format!("  {raw}")));
                }
            }
            out
        }
        Message::Hello(lines) => {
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
                out.push(RatLine::from(RatSpan::styled(raw.clone(), style)));
            }
            out.push(RatLine::from(RatSpan::styled(
                "Keys: Shift+Tab mode · Alt+1/2 tabs · Alt+S split · Alt+T thinking · Alt+Z tools · Alt+A prompt · Drag to copy",
                RatStyle::default().add_modifier(Modifier::DIM),
            )));
            out.push(RatLine::default());
            out
        }
        Message::ToolCall { .. } => unreachable!(),
    };
    let mut wrapped = Vec::with_capacity(raw_lines.len());
    for line in raw_lines {
        wrapped.extend(wrap_line(line, max_w));
    }
    wrapped
}

fn display_width(text: &str) -> usize {
    text.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Renders a user prompt as a right-aligned, colored-background chat block matching
/// the width of the input box.
fn render_user_block(
    text: &str,
    max_w: usize,
    block_w: usize,
    palette: &Palette,
    color: bool,
) -> Vec<RatLine<'static>> {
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
        for seg in wrap_plain_text(raw, text_w) {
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
            out.push(RatLine::from(spans));
        }
    }
    out
}

/// Word-wraps plain text to lines of at most `max_width` display cells, preserving
/// leading indentation and falling back to character breaks for overlong words.
fn wrap_plain_text(text: &str, max_width: usize) -> Vec<String> {
    let max_width = max_width.max(1);
    if text.is_empty() || display_width(text) <= max_width {
        return vec![text.to_string()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0usize;
    let mut last_space_byte: Option<usize> = None;

    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if current_w + w > max_width && current_w > 0 {
            if let Some(split_at) = last_space_byte.take() {
                let tail = current[split_at..].trim_start().to_string();
                let head = current[..split_at].trim_end().to_string();
                lines.push(head);
                current = tail;
                current_w = display_width(&current);
                if ch.is_whitespace() && current.is_empty() {
                    continue;
                }
            } else {
                lines.push(std::mem::take(&mut current));
                current_w = 0;
                if ch.is_whitespace() {
                    continue;
                }
            }
        }
        if ch.is_whitespace() && !current.trim().is_empty() {
            last_space_byte = Some(current.len());
        }
        current.push(ch);
        current_w += w;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Soft-wraps a styled `RatLine` into visual lines of at most `max_width` terminal cells.
pub(crate) fn wrap_line(line: RatLine<'static>, max_width: usize) -> Vec<RatLine<'static>> {
    let max_width = max_width.max(1);
    if line.spans.is_empty() {
        return vec![line];
    }
    let total_w: usize = line
        .spans
        .iter()
        .map(|s| {
            s.content
                .chars()
                .map(|c| c.width().unwrap_or(0))
                .sum::<usize>()
        })
        .sum();
    if total_w <= max_width {
        return vec![line];
    }
    let mut wrapped = Vec::new();
    let mut current: Vec<RatSpan<'static>> = Vec::new();
    let mut col = 0usize;

    for span in line.spans {
        let style = span.style;
        let mut chunk = String::new();
        for ch in span.content.chars() {
            let w = ch.width().unwrap_or(0);
            if col + w > max_width && col > 0 {
                if !chunk.is_empty() {
                    current.push(RatSpan::styled(std::mem::take(&mut chunk), style));
                }
                wrapped.push(RatLine::from(std::mem::take(&mut current)));
                col = 0;
            }
            chunk.push(ch);
            col += w;
        }
        if !chunk.is_empty() {
            current.push(RatSpan::styled(chunk, style));
        }
    }
    if !current.is_empty() || wrapped.is_empty() {
        wrapped.push(RatLine::from(current));
    }
    wrapped
}

#[cfg(test)]
mod tests {
    use super::CircuitBuffer;
    use crate::tui::event::StreamChunk;
    use crate::utils::style::Palette;

    #[test]
    fn streams_thinking_and_answer_and_toggles_reasoning_visibility() {
        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking("step 1\nstep 2".into()));
        buf.stream_chunk(StreamChunk::Text("Hello **world**".into()));
        buf.stream_end();

        let palette = Palette::default();
        let shown = buf.render_lines(80, 60, &palette, true, true);
        let shown_text: String = shown.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
        assert!(shown_text.contains("step 1"));
        assert!(shown_text.contains("Hello world"));

        let folded = buf.render_lines(80, 60, &palette, true, false);
        let folded_text: String = folded.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
        assert!(!folded_text.contains("step 1"));
        assert!(folded_text.contains("2 lines"));
        assert!(folded_text.contains("Hello world"));
    }

    #[test]
    fn tracks_unread_and_scroll_position() {
        let mut buf = CircuitBuffer::default();
        buf.bump_unread(false);
        buf.bump_unread(false);
        assert_eq!(buf.unread, 2);
        buf.mark_read();
        assert_eq!(buf.unread, 0);

        buf.scroll_up(5);
        assert_eq!(buf.scroll_from_bottom, 5);
        buf.scroll_down(2);
        assert_eq!(buf.scroll_from_bottom, 3);
        buf.push_user("new".into());
        assert_eq!(buf.scroll_from_bottom, 0);
    }

    #[test]
    fn renders_user_prompt_as_right_aligned_colored_chat_block() {
        let mut buf = CircuitBuffer::default();
        buf.push_user("Hello PenPen, this is a user message that wraps cleanly across lines.".into());
        let palette = Palette::default();
        let lines = buf.render_lines(60, 40, &palette, true, true);
        // Trailing blank line after the block
        assert!(lines.len() >= 3);
        let block_lines = &lines[..lines.len() - 1];
        for line in block_lines {
            let rendered = line.to_string();
            assert_eq!(super::display_width(&rendered), 60);
            assert!(rendered.starts_with(&" ".repeat(20)));
            assert!(rendered[20..].starts_with("▌ "));
            // Every span inside the block carries the colored background.
            for span in &line.spans[1..] {
                assert_eq!(span.style.bg, Some(ratatui::style::Color::DarkGray));
            }
        }
    }

    #[test]
    fn renders_fenced_code_inside_a_bordered_code_block() {
        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Text(
            "Here is code:\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nDone.".into(),
        ));
        buf.stream_end();
        let palette = Palette::default();
        let lines = buf.render_lines(50, 35, &palette, true, true);
        let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert!(texts.iter().any(|l| l.starts_with("╭─ rust ") && l.ends_with('╮')), "{texts:?}");
        assert!(texts.iter().any(|l| l.starts_with("│ fn main()") && l.ends_with(" │")), "{texts:?}");
        assert!(texts.iter().any(|l| l.starts_with("╰─") && l.ends_with('╯')), "{texts:?}");
        assert!(texts.iter().all(|l| super::display_width(l) <= 50), "{texts:?}");
        let code_line = lines
            .iter()
            .find(|l| l.to_string().starts_with("│ fn main()"))
            .unwrap();
        assert!(
            code_line
                .spans
                .iter()
                .all(|s| s.style.bg == Some(ratatui::style::Color::Black))
        );
    }

    #[test]
    fn renders_unclosed_streaming_code_block_and_respects_no_color() {
        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Text("```python\nprint(1)".into()));
        let palette = Palette::default();

        // Still streaming: unclosed code block renders incrementally without crashing.
        let streaming_lines = buf.render_lines(40, 30, &palette, true, true);
        let texts: Vec<String> = streaming_lines.iter().map(ToString::to_string).collect();
        assert!(texts.iter().any(|l| l.starts_with("╭─ python ")), "{texts:?}");
        assert!(texts.iter().any(|l| l.contains("print(1)")), "{texts:?}");
        assert!(texts.iter().any(|l| l.starts_with("╰─") && l.contains("…")), "{texts:?}");

        // Closing chunk updates the cached render cleanly.
        buf.stream_chunk(StreamChunk::Text("\n```".into()));
        buf.stream_end();
        let closed_no_color = buf.render_lines(40, 30, &palette, false, true);
        for line in &closed_no_color {
            for span in &line.spans {
                assert_eq!(span.style.bg, None);
                assert_eq!(span.style.fg, None);
            }
        }
    }
    #[test]
    fn indents_every_wrapped_line_of_reasoning_and_tool_calls() {
        use crate::utils::icons::TOOLS;
        use crate::utils::ui::Message;

        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking(
            "The user just sent a period and there is no clear request so I should greet them briefly.".into(),
        ));
        buf.stream_end();
        buf.push_message(Message::ToolCall {
            name: "run_read".into(),
            detail: "rg --line-number --context 3 some_long_pattern src/tui/buffer.rs".into(),
        });

        let palette = Palette::default();
        let lines = buf.render_lines(36, 28, &palette, true, true);
        let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();

        // Reasoning header followed by multiple wrapped lines, EVERY ONE indented with "  │ ".
        let r_idx = texts.iter().position(|l| l.contains("Reasoning")).unwrap();
        let mut r_body = Vec::new();
        for l in &texts[r_idx + 1..] {
            if l.is_empty() {
                break;
            }
            r_body.push(l.as_str());
        }
        assert!(r_body.len() >= 2, "expected wrapped reasoning: {r_body:?}");
        assert!(r_body.iter().all(|l| l.starts_with("  │ ")), "{r_body:?}");

        // Tool call header on its own line, followed by wrapped command lines all indented with "  │ ".
        let t_idx = texts
            .iter()
            .position(|l| l == &format!("▾ {TOOLS} run_read"))
            .expect("tool header line");
        let t_body: Vec<&str> = texts[t_idx + 1..].iter().map(String::as_str).collect();
        assert!(t_body.len() >= 2, "expected wrapped tool detail: {t_body:?}");
        assert!(t_body.iter().all(|l| l.starts_with("  │ ")), "{t_body:?}");
    }

    #[test]
    fn folds_and_unfolds_tool_calls_and_reasoning_by_visual_line() {
        use crate::utils::icons::{REASONING, TOOLS};
        use crate::utils::ui::Message;

        let mut buf = CircuitBuffer::default();
        buf.stream_start();
        buf.stream_chunk(StreamChunk::Thinking("step A
step B".into()));
        buf.stream_chunk(StreamChunk::Text("Result".into()));
        buf.stream_end();
        buf.push_message(Message::ToolCall {
            name: "run_read".into(),
            detail: "line 1
line 2".into(),
        });
        buf.push_message(Message::ToolCall {
            name: "ping".into(),
            detail: String::new(),
        });

        let palette = Palette::default();
        let lines = buf.render_lines(60, 40, &palette, true, true);
        let texts: Vec<String> = lines.iter().map(ToString::to_string).collect();
        let r_line = texts
            .iter()
            .position(|l| l == &format!("▾ {REASONING} Reasoning"))
            .expect("reasoning header");
        let t_line = texts
            .iter()
            .position(|l| l == &format!("▾ {TOOLS} run_read"))
            .expect("tool header");
        assert!(texts.iter().any(|l| l == &format!("  {TOOLS} ping")));

        // Toggle tool call -> folded with ▸ and line count.
        assert!(buf.toggle_fold_at_visual_line(t_line, true));
        let after_tool_fold: Vec<String> = buf
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(after_tool_fold.iter().any(|l| l == &format!("▸ {TOOLS} run_read (2 lines)")));
        assert!(!after_tool_fold.iter().any(|l| l.contains("line 1")));

        // Toggle reasoning -> folded independently while tool stays folded.
        assert!(buf.toggle_fold_at_visual_line(r_line, true));
        let after_both: Vec<String> = buf
            .render_lines(60, 40, &palette, true, true)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(after_both.iter().any(|l| l.starts_with(&format!("▸ {REASONING} Reasoning"))));
        assert!(!after_both.iter().any(|l| l.contains("step A")));
        assert!(after_both.iter().any(|l| l == &format!("▸ {TOOLS} run_read (2 lines)")));
    }

    #[test]
    fn user_block_defaults_to_non_blue_bar_and_respects_custom_ui_palette() {
        use std::collections::HashMap;

        let mut buf = CircuitBuffer::default();
        buf.push_user("Hello".into());

        // Default palette: user bar uses terminal default (no forced blue).
        let default_palette = Palette::default();
        let lines = buf.render_lines(50, 30, &default_palette, true, true);
        let bar_span = &lines[0].spans[1];
        assert_eq!(bar_span.content, "▌ ");
        assert_eq!(bar_span.style.fg, None);

        // Custom ui colors take effect immediately.
        let ui = HashMap::from([
            ("user_bar".into(), "green".into()),
            ("user_bg".into(), "black".into()),
            ("user_text".into(), "yellow".into()),
        ]);
        let custom = Palette::from_config(&HashMap::from([("ui".into(), ui)])).unwrap();
        let custom_lines = buf.render_lines(50, 30, &custom, true, true);
        assert_eq!(custom_lines[0].spans[1].style.fg, Some(ratatui::style::Color::Green));
        assert_eq!(custom_lines[0].spans[1].style.bg, Some(ratatui::style::Color::Black));
        assert_eq!(custom_lines[0].spans[2].style.fg, Some(ratatui::style::Color::Yellow));
    }

}
