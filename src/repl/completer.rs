use super::{REPL_COMMANDS, ReplCommand};
use crate::chat::Conversation;
use crate::config::settings::Shared;
use crate::utils::fuzzy_filter;

use reedline::{Completer, CompletionResult, Span, Suggestion};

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
                cmd.is_valid(state)
                    && (command_filter.len() == 1 || cmd.name.starts_with(&command_filter[..2]))
            })
            .collect();
        let commands = fuzzy_filter(commands, |v| v.name, &command_filter);

        if parts_len > 1 {
            let span = Span::new(parts[parts_len - 1].1, pos);
            let args_line = &line[parts[1].1..];
            let args: Vec<&str> = parts.iter().skip(1).map(|(v, _)| *v).collect();
            suggestions.extend(
                self.conversation
                    .read()
                    .repl_complete(cmd, &args, args_line)
                    .iter()
                    .map(|(value, description)| {
                        let description = description.as_deref().unwrap_or_default();
                        create_suggestion(value, description, span)
                    }),
            )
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

pub struct ReplCompleter {
    conversation: Shared<Conversation>,
    commands: Vec<ReplCommand>,
    groups: HashMap<&'static str, usize>,
}

impl ReplCompleter {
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
    use super::{REPL_COMMANDS, ReplCompleter};
    use crate::chat::AppContext;
    use crate::chat::Conversation;
    use crate::chat::StateFlags;
    use crate::config::WorkingMode;
    use reedline::Completer;

    #[test]
    fn test_session_completion_available_in_chat_with_active_session() {
        // Étape 5 : `:session <TAB>` propose list_sessions() en CHAT même avec
        // une session active (SESSION ou SESSION_EMPTY), car le filtre
        // `is_valid(state)` autorise `:session` pour tous les états CHAT.
        let mut config = Conversation::default();
        config.working_mode = WorkingMode::Repl;
        {
            let mut cfg = config.clone();
            cfg.session = Some(crate::chat::session::Session::new(&cfg, "temp"));
            config = cfg;
        }
        let global: AppContext = AppContext::new(config);
        let mut completer = ReplCompleter::new(&global.conversation);

        for state in [
            StateFlags::empty(),
            StateFlags::SESSION_EMPTY,
            StateFlags::SESSION,
        ] {
            let cmd = REPL_COMMANDS.iter().find(|c| c.name == ":session").unwrap();
            assert!(
                cmd.is_valid(state),
                ":session doit être valide en CHAT (flags={state:?})"
            );
        }

        // La complétion de `:session ` délègue à repl_complete -> list_sessions().
        let suggestions = completer.complete(":session ", 9).suggestions().to_vec();
        assert!(
            suggestions.iter().all(|s| !s.value.is_empty()),
            "les suggestions ne doivent pas être vides"
        );
    }
}

#[test]
fn test_split_line() {
    assert_eq!(split_line(":role coder"), vec![(":role", 0), ("coder", 6)],);
    assert_eq!(
        split_line(" :role   coder"),
        vec![(":role", 1), ("coder", 9)],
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
