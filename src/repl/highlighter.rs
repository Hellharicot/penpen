use super::REPL_COMMANDS;

use crate::{config::GlobalConfig, utils::NO_COLOR};

use reedline::{Color, Highlighter, StyledText};

const MATCH_COLOR: Color = Color::Green;

pub struct ReplHighlighter;

impl ReplHighlighter {
    pub fn new(_config: &GlobalConfig) -> Self {
        Self
    }
}

impl Highlighter for ReplHighlighter {
    fn highlight(&self, line: &str, _cursor: usize) -> StyledText {
        let mut styled_text = StyledText::new();

        if *NO_COLOR {
            styled_text.push((Default::default(), line.to_string()));
        } else if REPL_COMMANDS.iter().any(|cmd| line.contains(cmd.name)) {
            let matches: Vec<&str> = REPL_COMMANDS
                .iter()
                .filter(|cmd| line.contains(cmd.name))
                .map(|cmd| cmd.name)
                .collect();
            let longest_match = matches.iter().fold(String::new(), |acc, &item| {
                if item.len() > acc.len() {
                    item.to_string()
                } else {
                    acc
                }
            });
            let buffer_split: Vec<&str> = line.splitn(2, &longest_match).collect();

            styled_text.push((Default::default(), buffer_split[0].to_string()));
            // Style non rendu + texte brut : reedline applique le style au
            // rendu (évite d'afficher les codes ANSI littéralement).
            styled_text.push((MATCH_COLOR.into(), longest_match));
            styled_text.push((Default::default(), buffer_split[1].to_string()));
        } else {
            styled_text.push((Default::default(), line.to_string()));
        }

        styled_text
    }
}
