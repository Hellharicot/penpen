use crate::base::{fuzzy_filter, resolve_home_dir};
use crate::domain::commands::completion::{CompletionCandidate, active_at_token};
use crate::domain::commands::parse::{last_word, quote_word};
use crate::infra::sys::complete_path;
use crate::infra::sys::files::list_workspace_files;

use std::path::Path;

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
            None if c.is_whitespace() && !is_escaped => {
                word.clear();
                start = i + c.len_utf8();
            }
            None if matches!(c, '"' | '\'') => quote = Some(c),
            None if c == '\\' && !cfg!(windows) && !is_escaped => {
                is_escaped = true;
                continue;
            }
            _ => word.push(c),
        }
        is_escaped = false;
    }
    (start, word)
}

/// The files for the word at the end of `args`, which start at `offset` in the line.
pub(super) fn complete_files(args: &str, offset: usize, pos: usize) -> Vec<CompletionCandidate> {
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
