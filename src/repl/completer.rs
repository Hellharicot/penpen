use super::completion_menu::with_header;
use super::parse::{last_word, quote_word};
use super::{REPL_COMMANDS, ReplCommand};
use crate::chat::{Conversation, ModelChoice, ModelStatus, StateFlags};
use crate::config::settings::Shared;
use crate::utils::{complete_path, fuzzy_filter};

use reedline::{Color, Completer, CompletionResult, Span, Suggestion};

use std::collections::HashMap;

impl Completer for ReplCompleter {
    fn complete(&mut self, line: &str, pos: usize) -> CompletionResult {
        let mut suggestions = vec![];
        let line = &line[0..pos];
        let mut parts = split_line(line);
        if parts.is_empty() {
            return CompletionResult::fresh(suggestions);
        }
        if parts[0].0 == r#":::"# {
            parts.remove(0);
        }

        let parts_len = parts.len();
        if parts_len == 0 {
            return CompletionResult::fresh(suggestions);
        }
        let (cmd, cmd_start) = parts[0];

        if !cmd.starts_with(':') {
            return CompletionResult::fresh(suggestions);
        }

        if let Some(agent_prefix) = cmd.strip_prefix(":@") {
            let agents = crate::chat::list_agents()
                .into_iter()
                .filter(|name| name.starts_with(agent_prefix))
                .map(|name| (format!(":@{name} "), ""))
                .collect::<Vec<_>>();
            let span = Span::new(cmd_start, pos);
            suggestions.extend(
                agents
                    .into_iter()
                    .map(|(value, description)| create_suggestion(&value, description, span)),
            );
            return CompletionResult::fresh(suggestions);
        }

        if cmd == ":file" && parts_len > 1 {
            let start = parts[1].1;
            return CompletionResult::fresh(complete_files(&line[start..], start, pos));
        }

        let state = self.conversation.read().state();

        let command_filter = parts
            .iter()
            .take(2)
            .map(|(v, _)| *v)
            .collect::<Vec<&str>>()
            .join(" ");
        let commands: Vec<_> = self
            .commands
            .iter()
            .filter(|cmd| {
                // The actions come once their thing is typed.
                let is_shown = parts_len > 1 || !cmd.name.contains(' ');
                cmd.is_valid(state)
                    && is_shown
                    && (command_filter.len() == 1 || cmd.name.starts_with(&command_filter[..2]))
            })
            .collect();
        let commands = fuzzy_filter(commands, |v| v.name, &command_filter);

        if parts_len > 1 {
            let span = Span::new(parts[parts_len - 1].1, pos);
            let args_line = &line[parts[1].1..];
            let args: Vec<&str> = parts.iter().skip(1).map(|(v, _)| *v).collect();
            if args.len() == 1 {
                suggestions.extend(self.complete_actions(cmd, args[0], state, span));
            }
            if cmd == ":model" && args.len() == 1 {
                let choices = self.conversation.read().model_choices();
                suggestions.extend(complete_models(choices, args[0], span));
            }
            let values = match cmd {
                ":reload" => complete_archives(&args),
                _ => self
                    .conversation
                    .read()
                    .repl_complete(cmd, &args, args_line),
            };
            suggestions.extend(values.iter().map(|(value, description)| {
                let description = description.as_deref().unwrap_or_default();
                create_suggestion(value, description, span)
            }))
        }

        if suggestions.is_empty() {
            let span = Span::new(cmd_start, pos);
            suggestions.extend(commands.iter().map(|cmd| {
                let name = cmd.name;
                let description = cmd.description;
                let has_group = self.groups.get(name).map(|v| *v > 1).unwrap_or_default();
                let name = if has_group {
                    name.to_string()
                } else {
                    format!("{name} ")
                };
                create_suggestion(&name, description, span)
            }))
        }
        CompletionResult::fresh(suggestions)
    }
}

/// The files for the word at the end of `args`, which start at `offset` in the line.
fn complete_files(args: &str, offset: usize, pos: usize) -> Vec<Suggestion> {
    let Some((start, typed)) = last_word(args) else {
        return vec![];
    };
    let span = Span::new(offset + start, pos);
    let suggestions = complete_path(&typed).into_iter().filter_map(|found| {
        let is_dir = found.is_dir();
        Some(Suggestion {
            display_override: Some(found.name),
            style: is_dir.then(|| Color::Blue.bold()),
            // A directory goes on with what is in it.
            append_whitespace: !is_dir,
            ..create_suggestion(&quote_word(&found.path)?, "", span)
        })
    });
    suggestions.collect()
}

/// In color: the current one, then the active ones, then the others.
fn complete_models(choices: Vec<ModelChoice>, typed: &str, span: Span) -> Vec<Suggestion> {
    let header = ModelChoice::header();
    let mut choices = fuzzy_filter(choices, |v| v.id.as_str(), typed);
    // Keeps the best matches first within each kind.
    choices.sort_by_key(|v| match v.status {
        ModelStatus::Current => 0,
        ModelStatus::Active => 1,
        ModelStatus::Available => 2,
    });
    let suggestions = choices.into_iter().map(|choice| {
        let style = match choice.status {
            ModelStatus::Current => Color::Green.bold(),
            ModelStatus::Active => Color::Default.bold(),
            ModelStatus::Available => Color::Default.dimmed(),
        };
        let icons = format!("{}  ", choice.icons);
        let indent = icons.chars().count();
        // Where the menu shows what was typed: it would not count the icons well.
        let found = choice.id.to_lowercase().find(&typed.to_lowercase());
        let matches = found.map_or(0..0, |v| v..v + typed.len());
        let suggestion = Suggestion {
            style: Some(style),
            display_override: Some(format!("{icons}{}", choice.id)),
            match_indices: Some(matches.map(|v| v + indent).collect()),
            ..create_suggestion(&choice.id, &choice.description, span)
        };
        with_header(suggestion, &format!("{:indent$}model", ""), &header)
    });
    suggestions.collect()
}

fn complete_archives(args: &[&str]) -> Vec<(String, Option<String>)> {
    let [filter] = args else {
        return vec![];
    };
    let archives = crate::harness::archive::list_archives().unwrap_or_default();
    let values = archives
        .into_iter()
        .map(|v| (v.name.clone(), Some(v.description())))
        .collect();
    fuzzy_filter(values, |v: &(String, Option<String>)| v.0.as_str(), filter)
}

pub struct ReplCompleter {
    conversation: Shared<Conversation>,
    commands: Vec<ReplCommand>,
    groups: HashMap<&'static str, usize>,
}

impl ReplCompleter {
    /// What can be done now, before the names of the things.
    fn complete_actions(
        &self,
        cmd: &str,
        typed: &str,
        state: StateFlags,
        span: Span,
    ) -> Vec<Suggestion> {
        let actions = self.commands.iter().filter_map(|command| {
            let action = command.name.strip_prefix(cmd)?.strip_prefix(' ')?;
            let is_match = action.starts_with(typed) && command.is_valid(state);
            is_match.then(|| Suggestion {
                style: Some(Color::Cyan.normal()),
                ..create_suggestion(action, command.description, span)
            })
        });
        actions.collect()
    }

    pub fn new(conversation: &Shared<Conversation>) -> Self {
        let mut groups = HashMap::new();

        let commands: Vec<ReplCommand> = REPL_COMMANDS.to_vec();

        for cmd in REPL_COMMANDS.iter() {
            let name = cmd.name;
            if let Some(count) = groups.get(name) {
                groups.insert(name, count + 1);
            } else {
                groups.insert(name, 1);
            }
        }

        Self {
            conversation: conversation.clone(),
            commands,
            groups,
        }
    }
}

fn create_suggestion(value: &str, description: &str, span: Span) -> Suggestion {
    let description = if description.is_empty() {
        None
    } else {
        Some(description.to_string())
    };
    Suggestion {
        value: value.to_string(),
        display_override: None,
        description,
        style: None,
        extra: None,
        span,
        append_whitespace: false,
        match_indices: None,
    }
}

fn split_line(line: &str) -> Vec<(&str, usize)> {
    let mut parts = vec![];
    let mut part_start = None;
    for (i, ch) in line.char_indices() {
        if ch == ' ' {
            if let Some(s) = part_start {
                parts.push((&line[s..i], s));
                part_start = None;
            }
        } else if part_start.is_none() {
            part_start = Some(i)
        }
    }
    if let Some(s) = part_start {
        parts.push((&line[s..], s));
    } else {
        parts.push(("", line.len()))
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::{complete_files, complete_models, split_line};
    use crate::chat::{ModelChoice, ModelStatus};

    use reedline::Span;

    #[test]
    fn models_are_sorted_by_status_then_match() {
        let choice = |id: &str, status| ModelChoice {
            id: id.into(),
            icons: "\u{f06e}    ".into(),
            description: String::new(),
            status,
        };
        let choices = vec![
            choice("a:other", ModelStatus::Available),
            choice("a:active", ModelStatus::Active),
            choice("a:now", ModelStatus::Current),
            choice("b:active", ModelStatus::Active),
        ];
        let names = |typed: &str| -> Vec<String> {
            let found = complete_models(choices.clone(), typed, Span::new(0, 0));
            found.into_iter().map(|v| v.value).collect()
        };
        assert_eq!(names("a:"), ["a:now", "a:active", "a:other"]);
        assert_eq!(names("b"), ["b:active"]);
        let found = complete_models(choices.clone(), "now", Span::new(0, 0));
        let shown = found[0].display_value();
        assert_eq!(shown, "\u{f06e}      a:now");
        let matches = found[0].match_indices.as_ref().unwrap().iter();
        let matches: String = matches.filter_map(|v| shown.chars().nth(*v)).collect();
        assert_eq!(matches, "now");
    }

    #[test]
    fn test_split_line() {
        assert_eq!(
            split_line(":agent coder"),
            vec![(":agent", 0), ("coder", 7)],
        );
        assert_eq!(
            split_line(" :agent   coder"),
            vec![(":agent", 1), ("coder", 10)],
        );
        assert_eq!(
            split_line(":set highlight "),
            vec![(":set", 0), ("highlight", 5), ("", 15)],
        );
        assert_eq!(
            split_line(":set highlight t"),
            vec![(":set", 0), ("highlight", 5), ("t", 15)],
        );
    }

    #[test]
    fn files_are_completed_where_they_are_typed() {
        // Tests run at the root of the crate.
        let found = |args: &str| {
            let found = complete_files(args, 6, 6 + args.len());
            let found = found
                .into_iter()
                .map(|v| (v.value, v.span.start, v.append_whitespace));
            found.collect::<Vec<_>>()
        };
        assert_eq!(found("Cargo.to"), [("Cargo.toml".to_string(), 6, true)]);
        assert_eq!(found("Cargo.toml sr"), [("src/".to_string(), 17, false)]);
        assert_eq!(found("src/mai"), [("src/main.rs".to_string(), 6, true)]);
        assert!(found("Cargo.toml -- sr").is_empty());
    }
}
