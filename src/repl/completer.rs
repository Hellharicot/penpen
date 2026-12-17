use super::parse::{last_word, quote_word};
use super::REPL_COMMANDS;
use crate::chat::{Conversation, ModelChoice, ModelStatus};
use crate::utils::{complete_path, fuzzy_filter};

use std::collections::HashMap;
use std::path::Path;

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

/// Computes full REPL completions (commands, subcommands, `:set` keys/values, `:model`,
/// `:files`/`:f` paths, `:session`, `:agent`/`:a`, `:auto`) at byte offset `pos` in `line`.
pub fn complete_line(
    conversation: &Conversation,
    line: &str,
    pos: usize,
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

    if matches!(cmd, ":files" | ":f" | ":file") && parts.len() > 1 {
        let start = parts[1].1;
        return complete_files(&line[start..], start, pos);
    }

    let state = conversation.state();
    let mut groups: HashMap<&'static str, usize> = HashMap::new();
    for c in REPL_COMMANDS.iter() {
        *groups.entry(c.name).or_insert(0) += 1;
    }

    let command_filter = parts
        .iter()
        .take(2)
        .map(|(v, _)| *v)
        .collect::<Vec<&str>>()
        .join(" ");
    let commands: Vec<_> = REPL_COMMANDS
        .iter()
        .filter(|c| {
            let is_shown = parts.len() > 1 || !c.name.contains(' ');
            c.is_valid(state)
                && is_shown
                && (command_filter.len() == 1 || c.name.starts_with(&command_filter[..2]))
        })
        .collect();
    let commands = fuzzy_filter(commands, |v| v.name, &command_filter);

    let mut out = Vec::new();
    if parts.len() > 1 {
        let span_start = parts[parts.len() - 1].1;
        let args_line = &line[parts[1].1..];
        let args: Vec<&str> = parts.iter().skip(1).map(|(v, _)| *v).collect();
        if args.len() == 1 {
            for command in REPL_COMMANDS.iter() {
                if let Some(action) = command.name.strip_prefix(cmd).and_then(|s| s.strip_prefix(' '))
                    && action.starts_with(args[0])
                    && command.is_valid(state)
                {
                    out.push(CompletionCandidate {
                        display: action.to_string(),
                        value: action.to_string(),
                        description: command.description.to_string(),
                        span_start,
                        span_end: pos,
                        append_whitespace: false,
                    });
                }
            }
        }
        if cmd == ":model" && args.len() == 1 {
            let choices = conversation.model_choices();
            out.extend(complete_models(choices, args[0], span_start, pos));
        }
        if cmd == ":open" && args.len() == 1 && conversation.working_mode.is_dev()
            && let Ok(dir) = crate::harness::project_harness_dir()
        {
            let entries = super::commands::dev::blackboard_file_entries(&dir);
            let typed = args[0];
            let filtered = if typed.is_empty() {
                entries
            } else {
                fuzzy_filter(entries, |(name, _)| name.as_str(), typed)
            };
            out.extend(filtered.into_iter().map(|(name, desc)| CompletionCandidate {
                display: name.clone(),
                value: name,
                description: desc,
                span_start,
                span_end: pos,
                append_whitespace: false,
            }));
        }
        let values = conversation.repl_complete(cmd, &args, args_line);
        out.extend(values.into_iter().map(|(value, description)| {
            let display = value.trim_end().to_string();
            CompletionCandidate {
                display,
                value,
                description: description.unwrap_or_default(),
                span_start,
                span_end: pos,
                append_whitespace: false,
            }
        }));
    }

    if out.is_empty() && parts.len() > 1 {
        out = complete_inline_path(line, pos);
    }
    if out.is_empty() {
        out.extend(commands.into_iter().map(|c| {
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
        }));
    }
    out
}

/// Lists workspace files under `root` respecting `.gitignore` and skipping build/VCS dirs.
pub fn list_workspace_files(root: &Path) -> Vec<String> {
    const MAX_FILES: usize = 2500;
    let mut files = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .max_depth(Some(8))
        .filter_entry(|entry| {
            let name = entry.file_name().to_str().unwrap_or("");
            !matches!(name, ".git" | "target" | "node_modules" | ".venv" | "__pycache__")
        })
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path().strip_prefix(root).unwrap_or(entry.path());
        let s = path.display().to_string();
        let s = s.strip_prefix("./").unwrap_or(&s).to_string();
        if !s.is_empty() {
            files.push(s);
            if files.len() >= MAX_FILES {
                break;
            }
        }
    }
    files.sort();
    files
}

/// Returns `(at_byte_start, query_after_at)` when the cursor at `pos` is inside an `@file`
/// mention (preceded by start-of-line or whitespace, and not in a `:command` line).
pub fn active_at_token(line: &str, pos: usize) -> Option<(usize, &str)> {
    let pos = pos.min(line.len());
    let prefix = &line[..pos];
    if prefix.trim_start().starts_with(':') {
        return None;
    }
    let token_start = prefix
        .rfind(|c: char| c.is_whitespace())
        .map_or(0, |i| i + prefix[i..].chars().next().map_or(1, char::len_utf8));
    let token = &prefix[token_start..];
    let query = token.strip_prefix('@')?;
    Some((token_start, query))
}

/// Fuzzy-completes workspace files for an inline `@query` mention ending at `pos`.
pub fn complete_at_mention(line: &str, pos: usize) -> Option<Vec<CompletionCandidate>> {
    let (at_start, query) = active_at_token(line, pos)?;
    let files = list_workspace_files(Path::new("."));
    let matched: Vec<String> = if query.is_empty() {
        files.into_iter().take(40).collect()
    } else {
        fuzzy_filter(files, |s| s.as_str(), query)
            .into_iter()
            .take(40)
            .collect()
    };
    let candidates = matched
        .into_iter()
        .filter_map(|path| {
            let quoted = quote_word(&path)?;
            Some(CompletionCandidate {
                display: path,
                value: format!("@{quoted}"),
                description: String::new(),
                span_start: at_start,
                span_end: pos,
                append_whitespace: true,
            })
        })
        .collect();
    Some(candidates)
}

/// Extracts existing filesystem paths referenced inline as `@path` (or `@"path with spaces"`).
/// Non-existent `@mentions` (such as `@alice` or `@decorator`) are ignored cleanly.
pub fn extract_at_mention_paths(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let prev_ok = i == 0
                || text[..i]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | ',' | ';'));
            if prev_ok && i + 1 < bytes.len() {
                let rest = &text[i + 1..];
                let (raw, consumed) = if let Some(after_q) = rest.strip_prefix('"') {
                    match after_q.find('"') {
                        Some(end) => (&after_q[..end], 1 + end + 1),
                        None => (after_q, rest.len()),
                    }
                } else if let Some(after_q) = rest.strip_prefix('\'') {
                    match after_q.find('\'') {
                        Some(end) => (&after_q[..end], 1 + end + 1),
                        None => (after_q, rest.len()),
                    }
                } else {
                    let end = rest
                        .find(|c: char| c.is_whitespace())
                        .unwrap_or(rest.len());
                    (&rest[..end], end)
                };
                if !raw.is_empty() {
                    let candidate = if Path::new(raw).exists() {
                        Some(raw)
                    } else {
                        let trimmed = raw.trim_end_matches(|c: char| {
                            matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}')
                        });
                        (!trimmed.is_empty() && Path::new(trimmed).exists()).then_some(trimmed)
                    };
                    if let Some(found) = candidate {
                        let s = found.to_string();
                        if !out.contains(&s) {
                            out.push(s);
                        }
                    }
                }
                i += 1 + consumed;
                continue;
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

/// Extracts the last whitespace-delimited (or quoted) token ending at `pos` and completes
/// matching filesystem paths (or `@file` fuzzy mentions). Returns empty when the token is
/// empty so pressing Tab after a space in free text does not dump the working directory.
pub fn complete_inline_path(line: &str, pos: usize) -> Vec<CompletionCandidate> {
    let pos = pos.min(line.len());
    if let Some(at_cands) = complete_at_mention(line, pos) {
        return at_cands;
    }
    let prefix = &line[..pos];
    let (start, typed) = extract_inline_token(prefix);
    if typed.is_empty() {
        return vec![];
    }
    complete_path(&typed)
        .into_iter()
        .filter_map(|found| {
            let is_dir = found.is_dir();
            let value = quote_word(&found.path)?;
            Some(CompletionCandidate {
                display: found.name,
                value,
                description: String::new(),
                span_start: start,
                span_end: pos,
                append_whitespace: !is_dir,
            })
        })
        .collect()
}

fn extract_inline_token(text: &str) -> (usize, String) {
    let mut start = 0;
    let mut word = String::new();
    let mut quote = None;
    let mut is_escaped = false;
    for (i, c) in text.char_indices() {
        match quote {
            Some(open) if open == c => quote = None,
            Some(_) => word.push(c),
            None if c.is_whitespace() && !is_escaped => {
                word.clear();
                start = i + c.len_utf8();
            }
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c == '\\' && !cfg!(windows) && !is_escaped => {
                is_escaped = true;
                continue;
            }
            None => word.push(c),
        }
        is_escaped = false;
    }
    (start, word)
}

/// The files for the word at the end of `args`, which start at `offset` in the line.
fn complete_files(args: &str, offset: usize, pos: usize) -> Vec<CompletionCandidate> {
    let Some((start, typed)) = last_word(args) else {
        return vec![];
    };
    complete_path(&typed)
        .into_iter()
        .filter_map(|found| {
            let is_dir = found.is_dir();
            let value = quote_word(&found.path)?;
            Some(CompletionCandidate {
                display: found.name,
                value,
                description: String::new(),
                span_start: offset + start,
                span_end: pos,
                // A directory goes on with what is in it.
                append_whitespace: !is_dir,
            })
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
    use super::{complete_files, complete_models, split_line};
    use crate::chat::{ModelChoice, ModelStatus};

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
        let found = super::complete_inline_path(line, line.len());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].value, "src/main.rs");
        assert_eq!(found[0].span_start, 8);
        assert_eq!(found[0].span_end, line.len());
        assert!(found[0].append_whitespace);

        // Trailing space in free text does not trigger a directory dump.
        assert!(super::complete_inline_path("Look at ", 8).is_empty());

        // Directory completion does not append trailing space so Tab can keep drilling down.
        let dir_line = "Open sr";
        let dir_found = super::complete_inline_path(dir_line, dir_line.len());
        assert!(dir_found.iter().any(|c| c.value == "src/" && !c.append_whitespace));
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
        assert_eq!(super::active_at_token("@main", 5), Some((0, "main")));
        assert_eq!(super::active_at_token("see @src/ma", 11), Some((4, "src/ma")));
        assert_eq!(super::active_at_token("foo@bar", 7), None);
        assert_eq!(super::active_at_token(":agent @foo", 11), None);

        // Fuzzy completion finds `Cargo.toml`
        let cands = super::complete_at_mention("read @Carg", 10).unwrap();
        assert!(cands.iter().any(|c| c.display == "Cargo.toml" && c.value == "@Cargo.toml"));

        // Extraction picks existing files, handles trailing punctuation, skips unknown @mentions
        let extracted = super::extract_at_mention_paths(
            "Compare @Cargo.toml, @src/main.rs! Ignore @nonexistent_user and foo@bar.com",
        );
        assert_eq!(extracted, vec!["Cargo.toml", "src/main.rs"]);
    }
}
