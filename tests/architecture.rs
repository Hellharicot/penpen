//! Architecture rules for `src/`. The crate is a single binary, so the compiler
//! does not stop modules from depending on each other in any direction.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Dependencies between top-level modules. A new edge fails the suite, so coupling cannot
/// grow by accident. Removing a dependency also requires deleting it here, so
/// the list can only shrink.
const ALLOWED_EDGES: &[(&str, &str)] = &[
    ("chat", "client"),
    ("chat", "config"),
    ("chat", "function"),
    ("chat", "rag"),
    ("chat", "render"),
    ("chat", "utils"),
    ("client", "config"),
    ("client", "utils"),
    ("config", "utils"),
    ("first_run", "client"),
    ("first_run", "config"),
    ("first_run", "utils"),
    ("function", "client"),
    ("function", "config"),
    ("function", "utils"),
    ("harness", "chat"),
    ("harness", "client"),
    ("harness", "config"),
    ("harness", "function"),
    ("harness", "render"),
    ("harness", "utils"),
    ("main", "chat"),
    ("main", "cli"),
    ("main", "client"),
    ("main", "config"),
    ("main", "harness"),
    ("main", "render"),
    ("main", "repl"),
    ("main", "utils"),
    ("rag", "client"),
    ("rag", "config"),
    ("rag", "utils"),
    ("render", "client"),
    ("render", "config"),
    ("render", "utils"),
    ("repl", "chat"),
    ("repl", "config"),
    ("repl", "harness"),
    ("repl", "render"),
    ("repl", "utils"),
    ("serve", "chat"),
    ("serve", "client"),
    ("serve", "function"),
    ("serve", "rag"),
    ("serve", "utils"),
];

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

fn top_level_module(file: &Path) -> String {
    let relative = file.strip_prefix(src_dir()).unwrap();
    let first = relative.components().next().unwrap();
    let name = first.as_os_str().to_str().unwrap();
    name.strip_suffix(".rs").unwrap_or(name).to_string()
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

fn word_at(text: &str) -> String {
    text.chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

/// Top-level modules named by `crate::x` paths and `use crate::{x::..., y}` lists.
fn referenced_modules(code: &str) -> BTreeSet<String> {
    let mut modules = BTreeSet::new();
    for (position, _) in code.match_indices("crate::") {
        let rest = &code[position + "crate::".len()..];
        if let Some(group) = rest.strip_prefix('{') {
            let mut depth = 0;
            let mut at_item_start = true;
            for (offset, c) in group.char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' if depth == 0 => break,
                    '}' => depth -= 1,
                    ',' if depth == 0 => {
                        at_item_start = true;
                        continue;
                    }
                    c if c.is_whitespace() => continue,
                    _ if depth == 0 && at_item_start => {
                        modules.insert(word_at(&group[offset..]));
                        at_item_start = false;
                    }
                    _ => {}
                }
            }
        } else {
            let word = word_at(rest);
            if !word.is_empty() {
                modules.insert(word);
            }
        }
    }
    modules
}

#[test]
fn module_dependencies_match_the_allowed_list() {
    let mut files = Vec::new();
    rust_files(&src_dir(), &mut files);
    let module_names: BTreeSet<String> = files.iter().map(|f| top_level_module(f)).collect();

    let mut actual = BTreeSet::new();
    for file in &files {
        let from = top_level_module(file);
        let code = production_code(&fs::read_to_string(file).unwrap());
        for to in referenced_modules(&code) {
            if to != from && module_names.contains(&to) {
                actual.insert((from.clone(), to));
            }
        }
    }

    let allowed: BTreeSet<(String, String)> = ALLOWED_EDGES
        .iter()
        .map(|(from, to)| (from.to_string(), to.to_string()))
        .collect();
    let added: Vec<_> = actual.difference(&allowed).collect();
    let removed: Vec<_> = allowed.difference(&actual).collect();
    assert!(
        added.is_empty(),
        "new module dependencies are not allowed: {added:?}"
    );
    assert!(
        removed.is_empty(),
        "these dependencies are gone, delete them from ALLOWED_EDGES: {removed:?}"
    );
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
        "client/",
        "config/",
        "function/",
        "render/",
        "rag/",
        "repl/prompt.rs",
        "repl/completer.rs",
        "repl/highlighter.rs",
        "harness/activity.rs",
        "harness/oracle.rs",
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

#[test]
fn module_graph_has_no_cycle() {
    let mut edges: BTreeSet<(&str, &str)> = ALLOWED_EDGES.iter().copied().collect();
    // Repeatedly drop modules that depend on nothing that is left.
    loop {
        let blocked: BTreeSet<&str> = edges.iter().map(|(from, _)| *from).collect();
        let before = edges.len();
        edges.retain(|(_, to)| blocked.contains(to));
        if edges.len() == before {
            break;
        }
    }
    assert!(
        edges.is_empty(),
        "cycle among these dependencies: {edges:?}"
    );
}

#[test]
fn config_only_depends_on_utils() {
    let dependencies: Vec<_> = ALLOWED_EDGES
        .iter()
        .filter(|(from, _)| *from == "config")
        .collect();
    assert_eq!(dependencies, [&("config", "utils")]);
}

/// `providers` combines an auth and a format. Those two must not know each other, or
/// who uses them.
#[test]
fn client_formats_and_auth_are_independent() {
    for (folder, others) in [
        ("formats", ["client::auth", "client::providers"]),
        ("auth", ["client::formats", "client::providers"]),
    ] {
        let mut files = Vec::new();
        rust_files(&src_dir().join("client").join(folder), &mut files);
        assert!(!files.is_empty());
        for file in files {
            let code = production_code(&fs::read_to_string(&file).unwrap());
            for other in others {
                assert!(!code.contains(other), "{file:?} uses {other}");
            }
        }
    }
}

/// A vendor's format is read on its own: what several share lives in `body`,
/// `openai_dialect` or `wire`, never in another vendor's file.
#[test]
fn client_formats_do_not_use_each_other() {
    let vendors = ["bedrock", "claude", "cohere", "gemini", "mistral", "openai"];
    for vendor in vendors {
        let file = src_dir()
            .join("client/formats")
            .join(format!("{vendor}.rs"));
        let code = production_code(&fs::read_to_string(&file).unwrap());
        for other in vendors.iter().filter(|v| **v != vendor) {
            for path in [format!("super::{other}::"), format!("formats::{other}::")] {
                assert!(!code.contains(&path), "{vendor}.rs uses {path}");
            }
        }
    }
}
