use crate::base::style::{Line, Role, Span};

use unicode_width::UnicodeWidthStr;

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

/// What starts the next lines of a wrapped one: the indent, and the width of the marker of an
/// item, or the bar of a quote again.
pub(super) fn hang_of(line: &Line) -> Line {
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

/// Words go on the next line when they do not fit; one longer than a whole line is cut.
pub(super) fn wrap_line(line: &Line, hang: &Line, width: usize) -> Vec<Line> {
    wrap_line_with_joins(line, hang, width)
        .into_iter()
        .map(|(l, _)| l)
        .collect()
}

pub(super) fn wrap_line_with_joins(
    line: &Line,
    hang: &Line,
    width: usize,
) -> Vec<(Line, WrapJoin)> {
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
