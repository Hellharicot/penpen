use super::paths::{complete_files, complete_inline_path};
use crate::base::fuzzy_filter;
use crate::domain::commands::catalog::{COMMAND_SPECS, canonical_command};
use crate::domain::commands::completion::CompletionCandidate;
use crate::domain::conversation::model_choice::{ModelChoice, ModelStatus};
use crate::domain::conversation::state_flags::StateFlags;
use crate::infra::chat::Conversation;

use std::collections::HashMap;
use std::path::Path;

/// Computes full REPL completions (commands, subcommands, `:set` keys/values, `:model`/`:m`,
/// `:files`/`:f` paths, `:session`/`:s`, `:tab`/`:t`, `:agent`/`:a`, `:open`/`:o`, `:auto`)
/// at byte offset `pos` in `line`.
pub fn complete_line(
    conversation: &Conversation,
    line: &str,
    pos: usize,
    harness_dir: &dyn Fn() -> Option<std::path::PathBuf>,
) -> Vec<CompletionCandidate> {
    let pos = pos.min(line.len());
    let line = &line[..pos];
    let mut parts = split_line(line);
    if parts.is_empty() {
        return vec![];
    }
    if parts[0].0 == r#":::"# {
        parts.remove(0);
    }
    if parts.is_empty() {
        return vec![];
    }
    let (cmd, cmd_start) = parts[0];
    if !cmd.starts_with(':') {
        return complete_inline_path(line, pos);
    }
    let canonical_cmd = canonical_command(cmd);

    if canonical_cmd == ":files" && parts.len() > 1 {
        let start = parts[1].1;
        return complete_files(&line[start..], start, pos);
    }

    let state = conversation.state();
    let mut out = Vec::new();
    if parts.len() > 1 {
        let span_start = parts[parts.len() - 1].1;
        let args_line = &line[parts[1].1..];
        let args: Vec<&str> = parts.iter().skip(1).map(|(v, _)| *v).collect();
        if args.len() == 1 {
            out.extend(complete_subcommands(
                canonical_cmd,
                state,
                args[0],
                span_start,
                pos,
            ));
            if canonical_cmd == ":model" {
                let choices = conversation.model_choices();
                out.extend(complete_models(choices, args[0], span_start, pos));
            }
            if canonical_cmd == ":open"
                && conversation.working_mode.is_dev()
                && let Some(dir) = harness_dir()
            {
                out.extend(complete_open_args(&dir, args[0], span_start, pos));
            }
        }
        let values = conversation.repl_complete(canonical_cmd, &args, args_line);
        out.extend(map_repl_values(values, span_start, pos));
    }

    if out.is_empty() && parts.len() > 1 {
        out = complete_inline_path(line, pos);
    }
    if out.is_empty() {
        out = complete_command_names(&parts, state, cmd_start, pos);
    }
    out
}

fn complete_subcommands(
    canonical_cmd: &str,
    state: StateFlags,
    typed: &str,
    span_start: usize,
    pos: usize,
) -> Vec<CompletionCandidate> {
    COMMAND_SPECS
        .iter()
        .filter_map(|command| {
            let action = command
                .name
                .strip_prefix(canonical_cmd)
                .and_then(|s| s.strip_prefix(' '))?;
            (action.starts_with(typed) && command.is_valid(state)).then(|| CompletionCandidate {
                display: action.to_string(),
                value: action.to_string(),
                description: command.description.to_string(),
                span_start,
                span_end: pos,
                append_whitespace: false,
            })
        })
        .collect()
}

fn complete_open_args(
    dir: &Path,
    typed: &str,
    span_start: usize,
    pos: usize,
) -> Vec<CompletionCandidate> {
    let entries = crate::infra::commands::dev::blackboard_file_entries(dir);
    let filtered = if typed.is_empty() {
        entries
    } else {
        fuzzy_filter(entries, |(name, _)| name.as_str(), typed)
    };
    filtered
        .into_iter()
        .map(|(name, desc)| CompletionCandidate {
            display: name.clone(),
            value: name,
            description: desc,
            span_start,
            span_end: pos,
            append_whitespace: false,
        })
        .collect()
}

fn map_repl_values(
    values: Vec<(String, Option<String>)>,
    span_start: usize,
    pos: usize,
) -> Vec<CompletionCandidate> {
    values
        .into_iter()
        .map(|(value, description)| {
            let display = value.trim_end().to_string();
            CompletionCandidate {
                display,
                value,
                description: description.unwrap_or_default(),
                span_start,
                span_end: pos,
                append_whitespace: false,
            }
        })
        .collect()
}

fn complete_command_names(
    parts: &[(&str, usize)],
    state: StateFlags,
    cmd_start: usize,
    pos: usize,
) -> Vec<CompletionCandidate> {
    let mut groups: HashMap<&'static str, usize> = HashMap::new();
    for c in COMMAND_SPECS.iter() {
        *groups.entry(c.name).or_insert(0) += 1;
    }
    let command_filter = parts
        .iter()
        .take(2)
        .map(|(v, _)| *v)
        .collect::<Vec<&str>>()
        .join(" ");
    let commands: Vec<_> = COMMAND_SPECS
        .iter()
        .filter(|c| {
            let is_shown = parts.len() > 1 || !c.name.contains(' ');
            c.is_valid(state)
                && is_shown
                && (command_filter.len() == 1 || c.name.starts_with(&command_filter[..2]))
        })
        .collect();
    fuzzy_filter(commands, |v| v.name, &command_filter)
        .into_iter()
        .map(|c| {
            let has_group = groups.get(c.name).copied().unwrap_or_default() > 1;
            let value = if has_group {
                c.name.to_string()
            } else {
                format!("{} ", c.name)
            };
            CompletionCandidate {
                display: c.name.to_string(),
                value,
                description: c.description.to_string(),
                span_start: cmd_start,
                span_end: pos,
                append_whitespace: false,
            }
        })
        .collect()
}

/// Sorted by status: the current one, then the active ones, then the others.
fn complete_models(
    choices: Vec<ModelChoice>,
    typed: &str,
    span_start: usize,
    span_end: usize,
) -> Vec<CompletionCandidate> {
    let mut choices = fuzzy_filter(choices, |v| v.id.as_str(), typed);
    // Keeps the best matches first within each kind.
    choices.sort_by_key(|v| match v.status {
        ModelStatus::Current => 0,
        ModelStatus::Active => 1,
        ModelStatus::Available => 2,
    });
    choices
        .into_iter()
        .map(|choice| {
            let display = format!("{}  {}", choice.icons, choice.id);
            CompletionCandidate {
                display,
                value: choice.id,
                description: choice.description,
                span_start,
                span_end,
                append_whitespace: false,
            }
        })
        .collect()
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
    use super::super::paths::{complete_at_mention, complete_files, complete_inline_path};
    use super::{complete_models, split_line};
    use crate::domain::commands::completion::active_at_token;
    use crate::domain::conversation::model_choice::{ModelChoice, ModelStatus};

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
            let found = complete_models(choices.clone(), typed, 0, 0);
            found.into_iter().map(|v| v.value).collect()
        };
        assert_eq!(names("a:"), ["a:now", "a:active", "a:other"]);
        assert_eq!(names("b"), ["b:active"]);
        let found = complete_models(choices.clone(), "now", 0, 0);
        assert_eq!(found[0].display, "\u{f06e}      a:now");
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
    fn inline_paths_complete_inside_free_text() {
        let line = "Look at src/mai";
        let found = complete_inline_path(line, line.len());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].value, "src/main.rs");
        assert_eq!(found[0].span_start, 8);
        assert_eq!(found[0].span_end, line.len());
        assert!(found[0].append_whitespace);

        // Trailing space in free text does not trigger a directory dump.
        assert!(complete_inline_path("Look at ", 8).is_empty());

        // Directory completion does not append trailing space so Tab can keep drilling down.
        let dir_line = "Open sr";
        let dir_found = complete_inline_path(dir_line, dir_line.len());
        assert!(
            dir_found
                .iter()
                .any(|c| c.value == "src/" && !c.append_whitespace)
        );
    }

    #[test]
    fn files_are_completed_where_they_are_typed() {
        // Tests run at the root of the crate.
        let found = |args: &str| {
            let found = complete_files(args, 6, 6 + args.len());
            found
                .into_iter()
                .map(|v| (v.value, v.span_start, v.append_whitespace))
                .collect::<Vec<_>>()
        };
        assert_eq!(found("Cargo.to"), [("Cargo.toml".to_string(), 6, true)]);
        assert_eq!(found("Cargo.toml sr"), [("src/".to_string(), 17, false)]);
        assert_eq!(found("src/mai"), [("src/main.rs".to_string(), 6, true)]);
        assert!(found("Cargo.toml -- sr").is_empty());
    }

    #[test]
    fn at_mentions_fuzzy_complete_and_extract_existing_paths_only() {
        // Active `@` token detection ignores emails and `:commands`
        assert_eq!(active_at_token("@main", 5), Some((0, "main")));
        assert_eq!(active_at_token("see @src/ma", 11), Some((4, "src/ma")));
        assert_eq!(active_at_token("foo@bar", 7), None);
        assert_eq!(active_at_token(":agent @foo", 11), None);

        // Step-by-step ZSH-style funnel: `@as` -> `assets/`, `@assets/s` -> `search/` first, then file
        let step1 = complete_at_mention("read @as", 8).unwrap();
        assert_eq!(step1.len(), 1);
        assert_eq!(step1[0].display, "assets/");
        assert_eq!(step1[0].value, "@assets/");
        assert!(!step1[0].append_whitespace);

        let step2 = complete_at_mention("read @assets/s", 14).unwrap();
        assert_eq!(step2[0].display, "search/");
        assert_eq!(step2[0].value, "@assets/search/");
        assert!(!step2[0].append_whitespace);
        assert!(
            step2
                .iter()
                .any(|c| c.display == "syntaxes.bin" && c.append_whitespace)
        );

        let step3 = complete_at_mention("read @assets/search/t", 21).unwrap();
        assert_eq!(step3.len(), 1);
        assert_eq!(step3[0].display, "tavily.yaml");
        assert_eq!(step3[0].value, "@assets/search/tavily.yaml");
        assert!(step3[0].append_whitespace);

        // Prefix completion finds `Cargo.toml`
        let cands = complete_at_mention("read @Carg", 10).unwrap();
        assert!(
            cands
                .iter()
                .any(|c| c.display == "Cargo.toml" && c.value == "@Cargo.toml")
        );

        // Recursive fuzzy fallback still finds deep files when nothing matches at current level
        let deep = complete_at_mention("read @tavily", 12).unwrap();
        assert!(
            deep.iter()
                .any(|c| c.value == "@assets/search/tavily.yaml" && c.append_whitespace)
        );

        // Extraction picks existing files, handles trailing punctuation, skips unknown @mentions
        let extracted = crate::infra::sys::files::extract_at_mention_paths(
            "Compare @Cargo.toml, @src/main.rs! Ignore @nonexistent_user and foo@bar.com",
        );
        assert_eq!(extracted, vec!["Cargo.toml", "src/main.rs"]);
    }
}
