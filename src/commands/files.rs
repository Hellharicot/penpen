//! Finding workspace files and inline `@path` mentions.
use std::path::Path;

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
