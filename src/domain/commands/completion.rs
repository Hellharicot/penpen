//! Pure completion candidate model and `@file` token parsing.

/// One completion candidate for interactive editors (used by the Ratatui TUI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    /// Text shown in the completion menu.
    pub display: String,
    /// Value inserted into the input buffer.
    pub value: String,
    /// Optional short explanation shown next to `display`.
    pub description: String,
    /// Byte span in the input line to replace.
    pub span_start: usize,
    pub span_end: usize,
    /// Append a trailing space after inserting `value` when it does not end with one.
    pub append_whitespace: bool,
}

/// Returns `(at_byte_start, query_after_at)` when the cursor at `pos` is inside an `@file`
/// mention (preceded by start-of-line or whitespace, and not in a `:command` line).
/// Supports unclosed quotes such as `@"my dir/fi` so paths with spaces can be navigated step by step.
pub fn active_at_token(line: &str, pos: usize) -> Option<(usize, &str)> {
    let pos = pos.min(line.len());
    let prefix = &line[..pos];
    if prefix.trim_start().starts_with(':') {
        return None;
    }
    let mut token_start = 0;
    let mut quote: Option<char> = None;
    for (i, c) in prefix.char_indices() {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => {}
            None if c.is_whitespace() => {
                token_start = i + c.len_utf8();
            }
            None if matches!(c, '"' | '\'')
                && (i == token_start
                    || (i == token_start + 1 && prefix[token_start..].starts_with('@'))) =>
            {
                quote = Some(c);
            }
            None => {}
        }
    }
    let token = &prefix[token_start..];
    let after_at = token.strip_prefix('@')?;
    if let Some(q) = after_at.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let inner = &after_at[q.len_utf8()..];
        if inner.contains(q) {
            return None;
        }
        return Some((token_start, inner));
    }
    Some((token_start, after_at))
}
