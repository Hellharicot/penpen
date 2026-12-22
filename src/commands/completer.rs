use super::parse::{last_word, quote_word};
use super::{REPL_COMMANDS, canonical_command};
use crate::chat::{Conversation, ModelChoice, ModelStatus};
use crate::utils::{complete_path, fuzzy_filter, resolve_home_dir};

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

/// Computes full REPL completions (commands, subcommands, `:set` keys/values, `:model`/`:m`,
/// `:files`/`:f` paths, `:session`/`:s`, `:tab`/`:t`, `:agent`/`:a`, `:open`/`:o`, `:auto`)
/// at byte offset `pos` in `line`.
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
    let canonical_cmd = canonical_command(cmd);

    if canonical_cmd == ":files" && parts.len() > 1 {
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
                if let Some(action) = command
                    .name
                    .strip_prefix(canonical_cmd)
                    .and_then(|s| s.strip_prefix(' '))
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
        if canonical_cmd == ":model" && args.len() == 1 {
            let choices = conversation.model_choices();
            out.extend(complete_models(choices, args[0], span_start, pos));
        }
        if canonical_cmd == ":open"
            && args.len() == 1
            && conversation.working_mode.is_dev()
            && let Ok(dir) = crate::harness::workspace::project::project_harness_dir()
        {
            let entries = super::dev::blackboard_file_entries(&dir);
            let typed = args[0];
            let filtered = if typed.is_empty() {
                entries
            } else {
                fuzzy_filter(entries, |(name, _)| name.as_str(), typed)
            };
            out.extend(
                filtered
                    .into_iter()
                    .map(|(name, desc)| CompletionCandidate {
                        display: name.clone(),
                        value: name,
                        description: desc,
                        span_start,
                        span_end: pos,
                        append_whitespace: false,
                    }),
            );
        }
        let values = conversation.repl_complete(canonical_cmd, &args, args_line);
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
            !matches!(
                name,
                ".git" | "target" | "node_modules" | ".venv" | "__pycache__"
            )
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

fn is_path_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// Lists immediate children `(is_dir, name)` of `dir`, respecting `.gitignore` and skipping `.git`.
/// Hidden entries are only included when `show_hidden` is true.
fn list_directory_entries(dir: &Path, show_hidden: bool) -> Vec<(bool, String)> {
    if !dir.is_dir() {
        return vec![];
    }
    let mut entries = Vec::new();
    let walker = ignore::WalkBuilder::new(dir)
        .hidden(!show_hidden)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .follow_links(true)
        .max_depth(Some(1))
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_str().unwrap_or("");
            name != ".git"
        })
        .build();
    for entry in walker.flatten() {
        if entry.depth() == 0 {
            continue;
        }
        let Some(name) = entry.file_name().to_str() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let is_dir = entry.file_type().is_some_and(|ft| ft.is_dir()) || entry.path().is_dir();
        entries.push((is_dir, name.to_string()));
    }
    entries.sort_by(|(a_dir, a_name), (b_dir, b_name)| {
        b_dir
            .cmp(a_dir)
            .then_with(|| a_name.to_lowercase().cmp(&b_name.to_lowercase()))
            .then_with(|| a_name.cmp(b_name))
    });
    entries
}

/// Formats an `@path` completion value, keeping opening quotes unclosed for directories
/// with spaces so step-by-step completion can continue inside them.
fn format_at_value(path: &str, is_dir: bool) -> Option<String> {
    let is_plain = !path.contains(|c: char| c.is_whitespace() || "\"'`".contains(c))
        && (cfg!(windows) || !path.contains('\\'));
    if is_plain {
        return Some(format!("@{path}"));
    }
    let quote = ['"', '\''].into_iter().find(|v| !path.contains(*v))?;
    if is_dir {
        Some(format!("@{quote}{path}"))
    } else {
        Some(format!("@{quote}{path}{quote}"))
    }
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

/// Completes `@path` mentions step-by-step like ZSH (one directory level at a time,
/// directories first with trailing `/` and no trailing space so Tab can funnel deeper).
/// Falls back to fuzzy matching within the current directory, then recursive workspace
/// fuzzy matching when no prefix matches exist at the current level.
pub fn complete_at_mention(line: &str, pos: usize) -> Option<Vec<CompletionCandidate>> {
    const MAX_RESULTS: usize = 60;
    let (at_start, query) = active_at_token(line, pos)?;
    let sep_idx = query.rfind(is_path_separator).map_or(0, |i| i + 1);
    let (dir_prefix, segment) = query.split_at(sep_idx);

    if matches!(segment, "~" | "..") && (dir_prefix.is_empty() || segment == "..") {
        let path = format!("{query}/");
        return Some(vec![CompletionCandidate {
            display: format!("{segment}/"),
            value: format_at_value(&path, true)?,
            description: String::new(),
            span_start: at_start,
            span_end: pos,
            append_whitespace: false,
        }]);
    }

    let searched = if dir_prefix.is_empty() {
        ".".to_string()
    } else {
        resolve_home_dir(dir_prefix)
    };
    let searched_path = Path::new(&searched);
    let entries = list_directory_entries(searched_path, segment.starts_with('.'));

    let matched_entries: Vec<(bool, String)> = if segment.is_empty() {
        entries.into_iter().take(MAX_RESULTS).collect()
    } else {
        let lower_seg = segment.to_lowercase();
        let mut prefix_matches: Vec<(bool, String)> = entries
            .iter()
            .filter(|(_, name)| name.to_lowercase().starts_with(&lower_seg))
            .cloned()
            .collect();
        if !prefix_matches.is_empty() {
            // Directories first, then exact-case prefix before case-insensitive, then alphabetical.
            prefix_matches.sort_by(|(a_dir, a_name), (b_dir, b_name)| {
                let a_exact = a_name.starts_with(segment);
                let b_exact = b_name.starts_with(segment);
                b_dir
                    .cmp(a_dir)
                    .then_with(|| b_exact.cmp(&a_exact))
                    .then_with(|| a_name.to_lowercase().cmp(&b_name.to_lowercase()))
                    .then_with(|| a_name.cmp(b_name))
            });
            prefix_matches.into_iter().take(MAX_RESULTS).collect()
        } else {
            // Same-directory fuzzy fallback when no prefix matches.
            fuzzy_filter(entries, |(_, name)| name.as_str(), segment)
                .into_iter()
                .take(MAX_RESULTS)
                .collect()
        }
    };

    if !matched_entries.is_empty() {
        let candidates = matched_entries
            .into_iter()
            .filter_map(|(is_dir, name)| {
                let display = if is_dir { format!("{name}/") } else { name };
                let full_path = format!("{dir_prefix}{display}");
                let value = format_at_value(&full_path, is_dir)?;
                Some(CompletionCandidate {
                    display,
                    value,
                    description: String::new(),
                    span_start: at_start,
                    span_end: pos,
                    append_whitespace: !is_dir,
                })
            })
            .collect();
        return Some(candidates);
    }

    // Recursive workspace fuzzy fallback when the user jumps straight to a nested filename
    // (only for relative workspace paths so we never recursively walk `/` or `$HOME`).
    if !segment.is_empty()
        && searched_path.is_dir()
        && !dir_prefix.starts_with('/')
        && !dir_prefix.starts_with('~')
        && !dir_prefix.starts_with("..")
    {
        let files = list_workspace_files(searched_path)
            .into_iter()
            .map(|path| path.replace(std::path::MAIN_SEPARATOR, "/"))
            .collect::<Vec<_>>();
        let dir_prefix = dir_prefix.replace(std::path::MAIN_SEPARATOR, "/");
        let candidates = fuzzy_filter(files, |s| s.as_str(), segment)
            .into_iter()
            .take(MAX_RESULTS)
            .filter_map(|rel| {
                let full_path = format!("{dir_prefix}{rel}");
                let value = format_at_value(&full_path, false)?;
                Some(CompletionCandidate {
                    display: rel,
                    value,
                    description: String::new(),
                    span_start: at_start,
                    span_end: pos,
                    append_whitespace: true,
                })
            })
            .collect();
        return Some(candidates);
    }

    Some(vec![])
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
                    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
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
        assert_eq!(super::active_at_token("@main", 5), Some((0, "main")));
        assert_eq!(
            super::active_at_token("see @src/ma", 11),
            Some((4, "src/ma"))
        );
        assert_eq!(super::active_at_token("foo@bar", 7), None);
        assert_eq!(super::active_at_token(":agent @foo", 11), None);

        // Step-by-step ZSH-style funnel: `@as` -> `assets/`, `@assets/s` -> `search/` first, then file
        let step1 = super::complete_at_mention("read @as", 8).unwrap();
        assert_eq!(step1.len(), 1);
        assert_eq!(step1[0].display, "assets/");
        assert_eq!(step1[0].value, "@assets/");
        assert!(!step1[0].append_whitespace);

        let step2 = super::complete_at_mention("read @assets/s", 14).unwrap();
        assert_eq!(step2[0].display, "search/");
        assert_eq!(step2[0].value, "@assets/search/");
        assert!(!step2[0].append_whitespace);
        assert!(
            step2
                .iter()
                .any(|c| c.display == "syntaxes.bin" && c.append_whitespace)
        );

        let step3 = super::complete_at_mention("read @assets/search/t", 21).unwrap();
        assert_eq!(step3.len(), 1);
        assert_eq!(step3[0].display, "tavily.yaml");
        assert_eq!(step3[0].value, "@assets/search/tavily.yaml");
        assert!(step3[0].append_whitespace);

        // Prefix completion finds `Cargo.toml`
        let cands = super::complete_at_mention("read @Carg", 10).unwrap();
        assert!(
            cands
                .iter()
                .any(|c| c.display == "Cargo.toml" && c.value == "@Cargo.toml")
        );

        // Recursive fuzzy fallback still finds deep files when nothing matches at current level
        let deep = super::complete_at_mention("read @tavily", 12).unwrap();
        assert!(
            deep.iter()
                .any(|c| c.value == "@assets/search/tavily.yaml" && c.append_whitespace)
        );

        // Extraction picks existing files, handles trailing punctuation, skips unknown @mentions
        let extracted = super::extract_at_mention_paths(
            "Compare @Cargo.toml, @src/main.rs! Ignore @nonexistent_user and foo@bar.com",
        );
        assert_eq!(extracted, vec!["Cargo.toml", "src/main.rs"]);
    }
}
