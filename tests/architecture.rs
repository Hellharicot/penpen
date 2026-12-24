//! Architecture rules for `src/`. Module dependency direction and cycles are enforced
//! semantically by `tests/coupling.rs` via `rust-analyzer`.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Removes `//` comments and the bodies of top-level `#[cfg(test)] mod` blocks.
/// Relies on rustfmt placing the closing brace of those blocks in column 0.
fn production_code(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let mut kept = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let is_test_mod = lines[index].trim() == "#[cfg(test)]"
            && lines
                .get(index + 1)
                .is_some_and(|next| next.starts_with("mod ") || next.starts_with("pub mod "));
        if is_test_mod && lines[index + 1].trim_end().ends_with('{') {
            index += 2;
            while index < lines.len() && !lines[index].starts_with('}') {
                index += 1;
            }
        } else if !lines[index].trim_start().starts_with("//") {
            kept.push(lines[index]);
        }
        index += 1;
    }
    kept.join("\n")
}

/// `#[macro_use]` is a glob import for macros, and clippy has no lint for the
/// local-module form. Wildcard `use` statements are denied by clippy itself.
#[test]
fn macros_are_imported_by_name() {
    let mut files = Vec::new();
    rust_files(&src_dir(), &mut files);
    let offenders: Vec<_> = files
        .iter()
        .filter(|file| {
            fs::read_to_string(file).unwrap().lines().any(|line| {
                let line = line.trim();
                line.starts_with("#[macro_use") || line.starts_with("#[macro_export")
            })
        })
        .collect();
    assert!(offenders.is_empty(), "macro_use found in {offenders:?}");
}

/// `AppContext` bundles every settings part, for code that coordinates several.
/// These modules each need one or two parts, so they must ask for just those.
#[test]
fn leaf_modules_do_not_take_the_whole_app_context() {
    let leaf_paths = [
        "domain/client/",
        "domain/commands/",
        "domain/config/",
        "domain/conversation/",
        "domain/harness/",
        "domain/session/",
        "domain/tools/",
        "infra/client/",
        "infra/storage/",
        "infra/tools/",
        "ui/render/",
        "infra/commands/completer/",
        "infra/harness/logs/activity.rs",
        "infra/harness/sandbox/oracle.rs",
    ];
    let mut files = Vec::new();
    rust_files(&src_dir(), &mut files);
    let offenders: Vec<_> = files
        .iter()
        .filter(|file| {
            let relative = file.strip_prefix(src_dir()).unwrap();
            let relative = relative.to_string_lossy().replace('\\', "/");
            leaf_paths.iter().any(|leaf| relative.starts_with(leaf))
        })
        .filter(|file| production_code(&fs::read_to_string(file).unwrap()).contains("AppContext"))
        .collect();
    assert!(offenders.is_empty(), "AppContext used in {offenders:?}");
}

/// Folders of `providers/` that are one provider each.
const PROVIDERS: [&str; 4] = ["anthropic", "google", "mistral", "openai"];

fn providers_dir() -> PathBuf {
    src_dir().join("infra").join("client").join("providers")
}

fn code_of(folder: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    rust_files(folder, &mut files);
    assert!(!files.is_empty(), "no Rust file in {folder:?}");
    let read = |file: PathBuf| {
        let code = production_code(&fs::read_to_string(&file).unwrap());
        (file, code)
    };
    files.into_iter().map(read).collect()
}

/// A provider has its own requests and replies: there is no folder for those that several
/// would share.
#[test]
fn every_folder_is_one_provider() {
    for entry in fs::read_dir(providers_dir()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(
            !path.is_dir() || PROVIDERS.contains(&name),
            "add providers/{name} to PROVIDERS in tests/architecture.rs"
        );
    }
}

/// Shared code, the files at the root of `providers/`, names no provider. Only `list.rs`, the list of providers, does.
#[test]
fn shared_provider_code_names_no_provider() {
    let mut shared = Vec::new();
    for entry in fs::read_dir(providers_dir()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if path.is_file() && name != "mod.rs" && name != "list.rs" {
            let code = production_code(&fs::read_to_string(&path).unwrap());
            shared.push((path, code));
        }
    }
    for (file, code) in shared {
        for provider in PROVIDERS {
            for path in [
                format!("providers::{provider}::"),
                format!("super::{provider}::"),
            ] {
                assert!(!code.contains(&path), "{file:?} uses {path}");
            }
        }
    }
}

/// A provider reads on its own, and a change of one breaks no other.
#[test]
fn providers_use_no_other_provider() {
    for provider in PROVIDERS {
        for (file, code) in code_of(&providers_dir().join(provider)) {
            for other in PROVIDERS.iter().filter(|v| **v != provider) {
                let path = format!("providers::{other}::");
                assert!(!code.contains(&path), "{file:?} uses {path}");
            }
        }
    }
}

/// Providers say what to send; moving the bytes is `transport`'s job.
#[test]
fn providers_do_not_use_transport() {
    for (file, code) in code_of(&providers_dir()) {
        assert!(!code.contains("transport::"), "{file:?} uses transport");
    }
}

/// `chat` offers DEV mode a socket (`chat::DevMode`) and an agent namespace
/// (`_role`); what runs DEV mode is not its business.
#[test]
fn chat_does_not_name_the_harness() {
    let mut files = Vec::new();
    rust_files(&src_dir().join("infra").join("chat"), &mut files);
    for file in files.into_iter().filter(|v| !v.ends_with("tests.rs")) {
        let code = production_code(&fs::read_to_string(&file).unwrap());
        for line in code.lines() {
            let code = line.split("//").next().unwrap();
            assert!(!code.contains("harness"), "{file:?}: {line}");
            assert!(!code.contains("Harness"), "{file:?}: {line}");
        }
    }
}

/// PenPen says what happens and asks its questions through `utils::ui` (ADR 0002), so that a
/// terminal UI can replace the REPL without touching the logic. Only the terminal's own
/// output prints: the UI itself, the drawings of the mascot, the rendering of replies, and
/// the plain answers of `--info` and the `--list-*` options, which are meant to be piped.
#[test]
fn only_the_terminal_prints_or_prompts() {
    let terminal = ["ui/terminal.rs", "ui/mascot/", "ui/render/", "main.rs"];
    let mut files = Vec::new();
    rust_files(&src_dir(), &mut files);
    let forbidden = ["println!", "print!(", "eprintln!", "eprint!(", "inquire::"];
    let mut offenders = vec![];
    for file in &files {
        let relative = file
            .strip_prefix(src_dir())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let is_test_file = relative.ends_with("tests.rs") || relative.ends_with("_tests.rs");
        if is_test_file || terminal.iter().any(|v| relative.starts_with(v)) {
            continue;
        }
        let code = production_code(&fs::read_to_string(file).unwrap());
        for (number, line) in code.lines().enumerate() {
            if forbidden.iter().any(|v| line.contains(v)) {
                offenders.push(format!("{relative}:{}: {}", number + 1, line.trim()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "use utils::ui instead:\n{}",
        offenders.join("\n")
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Punct(char),
    Literal,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    line: usize,
}

/// Scans Rust source into tokens, skipping comments and folding string/char literals so
/// structural checks never trip on comments, strings, or lifetimes.
#[expect(
    clippy::too_many_lines,
    reason = "test helper scanner kept intact for clarity"
)]
fn rust_tokens(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    let mut line = 1;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment.
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Nested block comment.
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i + 2, &mut line);
            continue;
        }
        // Raw string literal: r"...", r#"..."#, br"...", br#"..."#, cr"...", cr#"..."#.
        let raw_start = if b == b'r' {
            Some(i + 1)
        } else if (b == b'b' || b == b'c') && bytes.get(i + 1) == Some(&b'r') {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut j) = raw_start {
            let mut hashes = 0usize;
            while bytes.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if bytes.get(j) == Some(&b'"') {
                i = skip_raw_string(bytes, j + 1, hashes, &mut line);
                tokens.push(Token {
                    kind: TokenKind::Literal,
                    line,
                });
                continue;
            }
        }
        // Raw identifier: r#ident (normalized to `ident`).
        if b == b'r'
            && bytes.get(i + 1) == Some(&b'#')
            && source[i + 2..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
        {
            let j = scan_ident_end(source, i + 2);
            tokens.push(Token {
                kind: TokenKind::Ident(source[i + 2..j].to_string()),
                line,
            });
            i = j;
            continue;
        }
        // Normal, byte, or C string literal.
        let str_start = if b == b'"' {
            Some(i + 1)
        } else if (b == b'b' || b == b'c') && bytes.get(i + 1) == Some(&b'"') {
            Some(i + 2)
        } else {
            None
        };
        if let Some(j) = str_start {
            i = skip_string_literal(bytes, j, &mut line);
            tokens.push(Token {
                kind: TokenKind::Literal,
                line,
            });
            continue;
        }
        // Char literal (or byte char literal), distinguishing lifetimes like `'a`.
        let char_start = if b == b'\'' {
            Some(i + 1)
        } else if b == b'b' && bytes.get(i + 1) == Some(&b'\'') {
            Some(i + 2)
        } else {
            None
        };
        if let Some(next) = char_start.and_then(|j| skip_char_literal(source, bytes, j)) {
            tokens.push(Token {
                kind: TokenKind::Literal,
                line,
            });
            i = next;
            continue;
        }
        // Raw identifier: r#ident.
        if b == b'r'
            && bytes.get(i + 1) == Some(&b'#')
            && source[i + 2..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
        {
            let j = scan_ident_end(source, i + 2);
            tokens.push(Token {
                kind: TokenKind::Ident(source[i..j].to_string()),
                line,
            });
            i = j;
            continue;
        }
        // Identifier or keyword (Unicode-aware).
        if source[i..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        {
            let j = scan_ident_end(source, i);
            tokens.push(Token {
                kind: TokenKind::Ident(source[i..j].to_string()),
                line,
            });
            i = j;
            continue;
        }
        // Number literal.
        if b.is_ascii_digit() {
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Literal,
                line,
            });
            i = j;
            continue;
        }
        let ch = source[i..].chars().next().unwrap();
        tokens.push(Token {
            kind: TokenKind::Punct(ch),
            line,
        });
        i += ch.len_utf8();
    }
    tokens
}

fn skip_balanced(tokens: &[Token], start: usize, open: char, close: char) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while i < tokens.len() {
        match tokens[i].kind {
            TokenKind::Punct(c) if c == open => depth += 1,
            TokenKind::Punct(c) if c == close => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    tokens.len()
}

fn skip_visibility(tokens: &[Token], mut i: usize) -> usize {
    if let Some(Token {
        kind: TokenKind::Ident(name),
        ..
    }) = tokens.get(i)
        && name == "pub"
    {
        i += 1;
        if let Some(Token {
            kind: TokenKind::Punct('('),
            ..
        }) = tokens.get(i)
        {
            i = skip_balanced(tokens, i, '(', ')');
        }
    }
    i
}

/// Every `mod.rs` is only a table of contents: module declarations (`mod name;`) and
/// imports/re-exports (`use ...;`), with no logic, types, constants, or inline module bodies.
#[test]
fn mod_rs_only_declares_modules_and_imports() {
    let mut files = Vec::new();
    rust_files(&src_dir(), &mut files);
    files.sort();
    let mut offenders = Vec::new();

    for file in files
        .into_iter()
        .filter(|f| f.file_name().is_some_and(|n| n == "mod.rs"))
    {
        let relative = file
            .strip_prefix(src_dir())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let source = fs::read_to_string(&file).unwrap();
        check_mod_rs_file(&relative, &source, &mut offenders);
    }

    assert!(
        offenders.is_empty(),
        "mod.rs files may only contain `mod` declarations and `use` statements:\n{}",
        offenders.join("\n")
    );
}

fn check_mod_rs_file(relative: &str, source: &str, offenders: &mut Vec<String>) {
    let lines: Vec<&str> = source.lines().collect();
    let tokens = rust_tokens(source);
    let mut i = 0;

    while i < tokens.len() {
        // Skip outer (`#[...]`) and inner (`#![...]`) attributes.
        if let Some(next) = skip_attribute_at(&tokens, i) {
            i = next;
            continue;
        }

        let stmt_line = tokens[i].line;
        let j = skip_visibility(&tokens, i);
        match parse_mod_rs_statement(&tokens, j) {
            Some(next) => i = next,
            None => {
                let text = lines.get(stmt_line - 1).copied().unwrap_or("").trim();
                offenders.push(format!("{relative}:{stmt_line}: {text}"));
                break;
            }
        }
    }
}

fn skip_attribute_at(tokens: &[Token], i: usize) -> Option<usize> {
    if tokens[i].kind != TokenKind::Punct('#') {
        return None;
    }
    let mut next = i + 1;
    if tokens.get(next).map(|t| &t.kind) == Some(&TokenKind::Punct('!')) {
        next += 1;
    }
    if tokens.get(next).map(|t| &t.kind) == Some(&TokenKind::Punct('[')) {
        return Some(skip_balanced(tokens, next, '[', ']'));
    }
    None
}

fn parse_mod_rs_statement(tokens: &[Token], j: usize) -> Option<usize> {
    match tokens.get(j).map(|t| &t.kind) {
        Some(TokenKind::Ident(kw)) if kw == "mod" => {
            let is_decl = matches!(
                tokens.get(j + 1).map(|t| &t.kind),
                Some(TokenKind::Ident(_))
            ) && tokens.get(j + 2).map(|t| &t.kind) == Some(&TokenKind::Punct(';'));
            is_decl.then_some(j + 3)
        }
        Some(TokenKind::Ident(kw)) if kw == "use" => {
            let mut k = j + 1;
            while k < tokens.len() && tokens[k].kind != TokenKind::Punct(';') {
                k += 1;
            }
            (k < tokens.len()).then_some(k + 1)
        }
        _ => None,
    }
}

fn skip_block_comment(bytes: &[u8], mut i: usize, line: &mut usize) -> usize {
    let mut depth = 1usize;
    while i < bytes.len() && depth > 0 {
        if bytes[i] == b'\n' {
            *line += 1;
            i += 1;
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    i
}

fn skip_raw_string(bytes: &[u8], mut j: usize, hashes: usize, line: &mut usize) -> usize {
    while j < bytes.len() {
        if bytes[j] == b'\n' {
            *line += 1;
            j += 1;
        } else if bytes[j] == b'"'
            && bytes[j + 1..].len() >= hashes
            && bytes[j + 1..j + 1 + hashes].iter().all(|c| *c == b'#')
        {
            return j + 1 + hashes;
        } else {
            j += 1;
        }
    }
    j
}

fn skip_string_literal(bytes: &[u8], mut j: usize, line: &mut usize) -> usize {
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            if bytes.get(j + 1) == Some(&b'\n') {
                *line += 1;
            }
            j = (j + 2).min(bytes.len());
        } else if bytes[j] == b'"' {
            return j + 1;
        } else {
            if bytes[j] == b'\n' {
                *line += 1;
            }
            j += 1;
        }
    }
    j
}

fn skip_char_literal(source: &str, bytes: &[u8], j: usize) -> Option<usize> {
    if bytes.get(j) == Some(&b'\\') {
        let mut k = j + 1;
        while k < bytes.len() && bytes[k] != b'\'' && bytes[k] != b'\n' {
            k += if bytes[k] == b'\\' { 2 } else { 1 };
        }
        return (bytes.get(k) == Some(&b'\'')).then_some(k + 1);
    }
    let mut chars = source[j..].chars();
    let ch = chars.next()?;
    (chars.next() == Some('\'')).then_some(j + ch.len_utf8() + 1)
}

fn scan_ident_end(source: &str, mut j: usize) -> usize {
    while let Some(ch) = source[j..].chars().next() {
        if ch.is_alphanumeric() || ch == '_' {
            j += ch.len_utf8();
        } else {
            break;
        }
    }
    j
}

const FORBIDDEN_DOMAIN_PATHS: &[&[&str]] = &[
    &["std", "fs"],
    &["std", "env"],
    &["std", "net"],
    &["std", "process"],
    &["std", "io"],
    &["std", "thread"],
    &["reqwest"],
    &["crossterm"],
    &["inquire"],
    &["tokio"],
    &["log"],
    &["ratatui"],
    &["rustyline"],
    &["syntect"],
    &["arboard"],
    &["notify"],
    &["dirs"],
    &["which"],
    &["crate", "infra"],
    &["crate", "ui"],
    &["crate", "chat"],
    &["crate", "commands"],
    &["crate", "harness"],
];

fn expand_use_tree(
    tokens: &[Token],
    mut i: usize,
    prefix: &[String],
    out: &mut Vec<(usize, Vec<String>)>,
) -> usize {
    let mut path = prefix.to_vec();
    while i < tokens.len() {
        match &tokens[i].kind {
            TokenKind::Punct(';') | TokenKind::Punct(',') | TokenKind::Punct('}') => {
                if !path.is_empty() {
                    out.push((tokens[i].line, path));
                }
                return i;
            }
            TokenKind::Punct(':')
                if tokens.get(i + 1).map(|t| &t.kind) == Some(&TokenKind::Punct(':')) =>
            {
                i += 2;
            }
            TokenKind::Punct('{') => {
                return expand_use_group(tokens, i + 1, &path, out);
            }
            TokenKind::Ident(kw) if kw == "as" => {
                // Skip alias target (`as name`).
                i += 2;
            }
            TokenKind::Ident(seg) if seg == "self" => {
                i += 1;
            }
            TokenKind::Ident(seg) => {
                path.push(seg.clone());
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    i
}

fn expand_use_group(
    tokens: &[Token],
    mut i: usize,
    path: &[String],
    out: &mut Vec<(usize, Vec<String>)>,
) -> usize {
    while i < tokens.len() && tokens[i].kind != TokenKind::Punct('}') {
        i = expand_use_tree(tokens, i, path, out);
        if tokens.get(i).map(|t| &t.kind) == Some(&TokenKind::Punct(',')) {
            i += 1;
        }
    }
    i + 1
}

fn record_forbidden_use_paths(
    paths: Vec<(usize, Vec<String>)>,
    forbidden: &[&[&str]],
    offenders: &mut Vec<(usize, String)>,
) {
    for (line, path) in paths {
        for rule in forbidden {
            if path.len() >= rule.len()
                && rule
                    .iter()
                    .zip(path.iter())
                    .all(|(expected, actual)| actual == expected)
            {
                offenders.push((line, rule.join("::")));
            }
        }
    }
}

fn matches_path_tail(tokens: &[Token], start: usize, tail: &[&str]) -> bool {
    let mut pos = start;
    for seg in tail {
        let sep = matches!(
            (
                tokens.get(pos).map(|t| &t.kind),
                tokens.get(pos + 1).map(|t| &t.kind)
            ),
            (Some(TokenKind::Punct(':')), Some(TokenKind::Punct(':')))
        );
        let ident = matches!(
            tokens.get(pos + 2).map(|t| &t.kind),
            Some(TokenKind::Ident(name)) if name == seg
        );
        if !sep || !ident {
            return false;
        }
        pos += 3;
    }
    true
}

fn find_forbidden_paths(source: &str, forbidden: &[&[&str]]) -> Vec<(usize, String)> {
    let code = production_code(source);
    let tokens = rust_tokens(&code);
    let mut offenders = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if let Token {
            kind: TokenKind::Ident(kw),
            ..
        } = &tokens[i]
            && kw == "use"
        {
            let mut paths = Vec::new();
            let end = expand_use_tree(&tokens, i + 1, &[], &mut paths);
            record_forbidden_use_paths(paths, forbidden, &mut offenders);
            i = end.saturating_add(1);
            continue;
        }
        let Some(Token {
            kind: TokenKind::Ident(first),
            line,
        }) = tokens.get(i)
        else {
            i += 1;
            continue;
        };
        for path in forbidden {
            if path[0] != first.as_str() {
                continue;
            }
            let matched = if path.len() == 1 {
                matches!(
                    (
                        tokens.get(i + 1).map(|t| &t.kind),
                        tokens.get(i + 2).map(|t| &t.kind)
                    ),
                    (Some(TokenKind::Punct(':')), Some(TokenKind::Punct(':')))
                )
            } else {
                matches_path_tail(&tokens, i + 1, &path[1..])
            };
            if matched {
                offenders.push((*line, path.join("::")));
            }
        }
        i += 1;
    }
    offenders
}

fn find_forbidden_domain_imports(source: &str) -> Vec<(usize, String)> {
    find_forbidden_paths(source, FORBIDDEN_DOMAIN_PATHS)
}

fn ui_forbidden_paths_for(relative: &str) -> Vec<Vec<&'static str>> {
    // Module depth of `relative` under `src/`:
    // - `infra/mod.rs` is `crate::infra` -> `super` is `crate` (depth 1).
    // - `infra/chat/foo.rs` is `crate::infra::chat::foo` -> `super::super::super` is `crate` (depth 3).
    let parts: Vec<&str> = relative.split('/').collect();
    let depth = if parts.last() == Some(&"mod.rs") {
        parts.len().saturating_sub(1)
    } else {
        parts.len()
    };
    let mut rules = vec![vec!["crate", "ui"]];
    if depth > 0 {
        let mut rel = vec!["super"; depth];
        rel.push("ui");
        rules.push(rel);
    }
    rules
}

/// Logic and infrastructure modules must talk to the user interface only through
/// `crate::domain::ui_port`, never by importing `crate::ui::*` directly.
#[test]
fn logic_does_not_import_ui() {
    let mut offenders = Vec::new();
    for dir in ["infra"] {
        let mut files = Vec::new();
        rust_files(&src_dir().join(dir), &mut files);
        files.sort();
        for file in files {
            let relative = file
                .strip_prefix(src_dir())
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let rules = ui_forbidden_paths_for(&relative);
            let rule_slices: Vec<&[&str]> = rules.iter().map(Vec::as_slice).collect();
            let source = fs::read_to_string(&file).unwrap();
            for (line, path) in find_forbidden_paths(&source, &rule_slices) {
                offenders.push(format!("{relative}:{line}: {path}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "infra/ must use crate::domain::ui_port instead of crate::ui:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn logic_ui_scanner_handles_raw_and_relative_paths() {
    let rules = ui_forbidden_paths_for("chat/conversation/foo.rs");
    let rule_slices: Vec<&[&str]> = rules.iter().map(Vec::as_slice).collect();
    let bad = r#"
        use crate::r#ui::Terminal;
        use super::super::super::ui::mascot;
        fn demo() {
            let _ = super::super::super::r#ui::mascot::head();
        }
    "#;
    let found = find_forbidden_paths(bad, &rule_slices);
    assert_eq!(found.len(), 3, "expected 3 matches, got {found:?}");

    let infra_rules = ui_forbidden_paths_for("infra/chat/conversation/foo.rs");
    let infra_slices: Vec<&[&str]> = infra_rules.iter().map(Vec::as_slice).collect();
    let infra_bad = r#"
        use crate::r#ui::Terminal;
        use super::super::super::super::ui::mascot;
        fn demo() {
            let _ = super::super::super::super::r#ui::mascot::head();
        }
    "#;
    let infra_found = find_forbidden_paths(infra_bad, &infra_slices);
    assert_eq!(
        infra_found.len(),
        3,
        "expected 3 matches for infra/chat depth, got {infra_found:?}"
    );
}

/// `src/domain/` must stay pure: no I/O, runtime, logging, UI, or outward crate layer imports.
#[test]
fn domain_has_no_io_or_adapter_imports() {
    let mut files = Vec::new();
    rust_files(&src_dir().join("domain"), &mut files);
    files.sort();
    let mut offenders = Vec::new();
    for file in files {
        let relative = file
            .strip_prefix(src_dir())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let source = fs::read_to_string(&file).unwrap();
        for (line, path) in find_forbidden_domain_imports(&source) {
            offenders.push(format!("{relative}:{line}: {path}"));
        }
    }
    assert!(
        offenders.is_empty(),
        "src/domain/ must remain pure (no I/O, runtime, logging, or adapter imports):\n{}",
        offenders.join("\n")
    );
}

#[test]
fn domain_purity_scanner_handles_grouped_and_inline_paths() {
    let bad = r#"
        use std::{fs, io::Write, thread};
        use crate::{infra::client, ui::{self, mascot}};
        use which;
        fn demo() {
            let _ = std::env::var("X");
            tokio::spawn(async {});
        }
    "#;
    let found: Vec<String> = find_forbidden_domain_imports(bad)
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    for expected in [
        "std::fs",
        "std::io",
        "std::thread",
        "crate::infra",
        "crate::ui",
        "which",
        "std::env",
        "tokio",
    ] {
        assert!(
            found.iter().any(|p| p == expected),
            "expected {expected} in {found:?}"
        );
    }

    let ok = r#"
        // use std::fs::File;
        struct Info { log: String, dirs: Vec<String>, which: bool }
        fn msg() -> &'static str { "which std::fs tokio::spawn" }
    "#;
    assert!(find_forbidden_domain_imports(ok).is_empty());
}

/// Computes file-level `crate::infra::*` and `super::*` rules (inline `mod` blocks are
/// covered semantically by `tests/coupling.rs`).
fn infra_forbidden_paths_for(relative: &str, targets: &[&'static str]) -> Vec<Vec<&'static str>> {
    let parts: Vec<&str> = relative.split('/').collect();
    let depth = if parts.last() == Some(&"mod.rs") {
        parts.len().saturating_sub(2)
    } else {
        parts.len().saturating_sub(1)
    };
    let mut rules = Vec::new();
    for &target in targets {
        rules.push(vec!["crate", "infra", target]);
        if depth > 0 {
            let mut rel = vec!["super"; depth];
            rel.push(target);
            rules.push(rel);
        }
    }
    rules
}

/// `src/infra/commands/` stays decoupled from `infra::harness` and `infra::storage` via ports.
#[test]
fn infra_commands_does_not_import_harness_or_storage() {
    let mut files = Vec::new();
    rust_files(&src_dir().join("infra").join("commands"), &mut files);
    files.sort();
    let mut offenders = Vec::new();
    for file in files {
        let relative = file
            .strip_prefix(src_dir())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let rules = infra_forbidden_paths_for(&relative, &["harness", "storage"]);
        let rule_refs: Vec<&[&str]> = rules.iter().map(Vec::as_slice).collect();
        let source = production_code(&fs::read_to_string(&file).unwrap());
        for (line, path) in find_forbidden_paths(&source, &rule_refs) {
            offenders.push(format!("{relative}:{line}: {path}"));
        }
    }
    assert!(
        offenders.is_empty(),
        "infra/commands/ must go through CommandHarness and ConfigStore instead of infra::harness/infra::storage:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn infra_relative_scanner_tracks_module_depth() {
    assert_eq!(
        infra_forbidden_paths_for("infra/commands/mod.rs", &["harness"]),
        vec![vec!["crate", "infra", "harness"], vec!["super", "harness"]]
    );
    assert_eq!(
        infra_forbidden_paths_for("infra/commands/agent.rs", &["harness"]),
        vec![
            vec!["crate", "infra", "harness"],
            vec!["super", "super", "harness"]
        ]
    );
    assert_eq!(
        infra_forbidden_paths_for("infra/commands/completer/mod.rs", &["storage"]),
        vec![
            vec!["crate", "infra", "storage"],
            vec!["super", "super", "storage"]
        ]
    );
    assert_eq!(
        infra_forbidden_paths_for("infra/commands/completer/line.rs", &["storage"]),
        vec![
            vec!["crate", "infra", "storage"],
            vec!["super", "super", "super", "storage"]
        ]
    );
}

/// Top-level `src/` stays strictly locked to the four hexagonal layers plus `main.rs`.
#[test]
fn src_top_level_contains_only_four_layers_and_main() {
    let mut entries: Vec<String> = fs::read_dir(src_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        vec!["base", "domain", "infra", "main.rs", "ui"],
        "src/ must contain only base/, domain/, infra/, ui/, and main.rs"
    );
}
