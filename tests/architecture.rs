//! Architecture rules for `src/`. The crate is a single binary, so the compiler
//! does not stop modules from depending on each other in any direction.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Dependencies between top-level modules. A new edge fails the suite, so coupling cannot
/// grow by accident. Removing a dependency also requires deleting it here, so
/// the list can only shrink.
const ALLOWED_EDGES: &[(&str, &str)] = &[
    ("acp", "chat"),
    ("acp", "client"),
    ("acp", "config"),
    ("acp", "utils"),
    ("chat", "client"),
    ("chat", "config"),
    ("chat", "function"),
    ("chat", "render"),
    ("chat", "utils"),
    ("client", "config"),
    ("cli", "completion"),
    ("client", "utils"),
    ("completion", "chat"),
    ("completion", "client"),
    ("completion", "config"),
    ("config", "utils"),
    ("first_run", "client"),
    ("first_run", "config"),
    ("first_run", "model_picker"),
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
    ("main", "acp"),
    ("main", "chat"),
    ("main", "cli"),
    ("main", "client"),
    ("main", "config"),
    ("main", "harness"),
    ("main", "render"),
    ("main", "commands"),
    ("main", "tui"),
    ("main", "utils"),
    ("model_picker", "client"),
    ("model_picker", "config"),
    ("model_picker", "utils"),
    ("render", "client"),
    ("render", "config"),
    ("render", "utils"),
    ("commands", "chat"),
    ("commands", "config"),
    ("commands", "harness"),
    ("commands", "model_picker"),
    ("commands", "render"),
    ("commands", "utils"),
    ("tui", "chat"),
    ("tui", "config"),
    ("tui", "harness"),
    ("tui", "model_picker"),
    ("tui", "render"),
    ("tui", "commands"),
    ("tui", "utils"),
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
        "commands/completer.rs",
        "harness/logs/activity.rs",
        "harness/sandbox/oracle.rs",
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

/// Folders of `providers/` that are one provider each.
const PROVIDERS: [&str; 4] = ["anthropic", "google", "mistral", "openai"];

fn providers_dir() -> PathBuf {
    src_dir().join("client").join("providers")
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

/// Shared code, the files at the root of `providers/`, names no provider. Only `mod.rs`, the list of providers, does.
#[test]
fn shared_provider_code_names_no_provider() {
    let mut shared = Vec::new();
    for entry in fs::read_dir(providers_dir()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if path.is_file() && name != "mod.rs" {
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
    rust_files(&src_dir().join("chat"), &mut files);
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
    let terminal = ["utils/ui.rs", "utils/mascot.rs", "render/", "main.rs"];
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
