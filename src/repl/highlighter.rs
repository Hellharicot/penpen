use super::REPL_COMMANDS;
use crate::utils::NO_COLOR;

use reedline::{Color, Highlighter, StyledText};

const MATCH_COLOR: Color = Color::Green;

pub struct ReplHighlighter;

impl ReplHighlighter {
    pub fn new() -> Self {
        Self
    }
}

impl Highlighter for ReplHighlighter {
    fn highlight(&self, line: &str, _cursor: usize) -> StyledText {
        let mut styled_text = StyledText::new();

        if *NO_COLOR {
            styled_text.push((Default::default(), line.to_string()));
        } else if let Some(longest_match) = longest_command(line) {
            let buffer_split: Vec<&str> = line.splitn(2, longest_match).collect();

            styled_text.push((Default::default(), buffer_split[0].to_string()));
            // Not rendered to text here, or reedline would show the ANSI codes.
            styled_text.push((MATCH_COLOR.into(), longest_match.to_string()));
            styled_text.push((Default::default(), buffer_split[1].to_string()));
        } else {
            styled_text.push((Default::default(), line.to_string()));
        }

        styled_text
    }
}

fn longest_command(line: &str) -> Option<&'static str> {
    let names = REPL_COMMANDS.iter().flat_map(|v| [v.name, v.shortcut]);
    let names = names.filter(|v| !v.is_empty() && line.contains(v));
    names.max_by_key(|v| v.len())
}
