//! Architecture rules checked with `rust-analyzer`, which resolves every name (a method
//! called on a value counts as much as a path, and there is no list of links to keep up to date):
//!
//! 1. Dependencies go inward: no file may use a file above it, with no exceptions.
//! 2. No two files of `src/` may depend on each other, directly or through others.
//!
//! As it needs `rust-analyzer` and takes a while, it only runs when asked:
//!
//! ```text
//! cargo test --test coupling -- --ignored
//! ```
//!
//! - The files that implement one type count as one, so a type can be split over files.
//! - Passing a name on with `pub use` is not using it.
//! - Test code does not count. It is found from the `#[cfg(test)]` and `#[cfg(all(test, …))]`
//!   attributes, and from where rustfmt puts the closing braces.
//! - Links through files on disk, or names passed as strings, are not seen.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// A name, where `rust-analyzer` found it in a file of `src/`.
struct Occurrence {
    line: usize,
    symbol: String,
    is_definition: bool,
}

type Graph = BTreeMap<String, BTreeSet<String>>;

struct Analysis {
    graph: Graph,
    why: HashMap<(String, String), String>,
    /// Raw file-to-file links (relative to `src/`), before merging split `impl` files.
    file_links: Vec<(String, String, String)>,
}

fn analysis() -> &'static Analysis {
    static ANALYSIS: OnceLock<Analysis> = OnceLock::new();
    ANALYSIS.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        require_std_sources(root);
        let mut files = index(root);
        drop_ignored_code(root, &mut files);
        let links = links(&files);
        assert!(
            links.len() > 100,
            "only {} links found: rust-analyzer did not read the project",
            links.len()
        );
        let file_links = links
            .iter()
            .map(|((from, to), name)| {
                (
                    from.trim_start_matches("src/").to_string(),
                    to.trim_start_matches("src/").to_string(),
                    name.clone(),
                )
            })
            .collect();
        let units = units(root, &files);

        // One link between two units, with the first name that makes it, to show in a failure.
        let mut graph = Graph::new();
        let mut why = HashMap::new();
        for ((from, to), name) in &links {
            let (from, to) = (units[from].clone(), units[to].clone());
            if from != to {
                why.entry((from.clone(), to.clone()))
                    .or_insert_with(|| name.clone());
                graph.entry(from).or_default().insert(to);
            }
        }
        Analysis {
            graph,
            why,
            file_links,
        }
    })
}

/// Ancestor module files above `path` (relative to `src/`): the crate root and every
/// `<dir>.rs` / `<dir>/mod.rs` strictly above the file's directory.
fn ancestor_files(path: &str) -> BTreeSet<String> {
    let mut ancestors = BTreeSet::new();
    let Some((dir, _)) = path.rsplit_once('/') else {
        // A top-level file like `cli.rs` still sits beneath the crate root.
        if !matches!(path, "main.rs" | "lib.rs" | "mod.rs") {
            ancestors.extend(["main.rs".into(), "lib.rs".into(), "mod.rs".into()]);
        }
        return ancestors;
    };
    ancestors.extend(["main.rs".into(), "lib.rs".into(), "mod.rs".into()]);
    let mut prefix = String::new();
    for segment in dir.split('/') {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(segment);
        let rs = format!("{prefix}.rs");
        let mod_rs = format!("{prefix}/mod.rs");
        if rs != path {
            ancestors.insert(rs);
        }
        if mod_rs != path {
            ancestors.insert(mod_rs);
        }
    }
    ancestors
}

#[test]
#[ignore = "needs rust-analyzer: cargo test --test coupling -- --ignored"]
fn no_file_uses_an_ancestor() {
    let Analysis { file_links, .. } = analysis();
    let mut violations = Vec::new();
    for (from, to, name) in file_links {
        if ancestor_files(from).contains(to) {
            violations.push(format!("  {from} -> {to}    ({name})"));
        }
    }
    assert!(
        violations.is_empty(),
        "a file must never depend on a file above it:\n{}",
        violations.join("\n")
    );
}

#[test]
#[ignore = "needs rust-analyzer: cargo test --test coupling -- --ignored"]
fn layers_respect_hexagonal_boundaries() {
    let Analysis { file_links, .. } = analysis();
    let mut violations = Vec::new();
    for (from, to, name) in file_links {
        let allowed = if from.starts_with("base/") {
            to.starts_with("base/")
        } else if from.starts_with("domain/") {
            to.starts_with("base/") || to.starts_with("domain/")
        } else if from.starts_with("infra/") {
            !to.starts_with("ui/")
        } else if from.starts_with("ui/") {
            to.starts_with("base/") || to.starts_with("domain/") || to.starts_with("ui/")
        } else {
            true
        };
        if !allowed {
            violations.push(format!("  {from} -> {to}    ({name})"));
        }
    }
    assert!(
        violations.is_empty(),
        "hexagonal layer violation (base -> none, domain -> base, infra != ui, ui != infra):\n{}",
        violations.join("\n")
    );
}

#[test]
#[ignore = "needs rust-analyzer: cargo test --test coupling -- --ignored"]
fn no_files_depend_on_each_other() {
    let Analysis { graph, why, .. } = analysis();
    let mut report = String::new();
    for cycle in cycles(graph) {
        report += &format!("\n{} files depend on each other:\n", cycle.len());
        for from in &cycle {
            for to in graph[from].iter().filter(|v| cycle.contains(*v)) {
                let name = &why[&(from.clone(), to.clone())];
                report += &format!("  {from} -> {to}    ({name})\n");
            }
        }
    }
    assert!(report.is_empty(), "{report}");
}

#[test]
#[ignore = "needs rust-analyzer: cargo test --test coupling -- --ignored"]
fn no_sibling_folders_depend_on_each_other() {
    let Analysis { file_links, .. } = analysis();
    type FolderGraph = (Graph, HashMap<(String, String), String>);
    let mut graphs: BTreeMap<String, FolderGraph> = BTreeMap::new();
    for (from, to, name) in file_links {
        let from_dirs: Vec<&str> = from.split('/').collect();
        let to_dirs: Vec<&str> = to.split('/').collect();
        let from_dirs = &from_dirs[..from_dirs.len() - 1];
        let to_dirs = &to_dirs[..to_dirs.len() - 1];
        let common = from_dirs
            .iter()
            .zip(to_dirs.iter())
            .take_while(|(a, b)| a == b)
            .count();
        let (Some(&from_f), Some(&to_f)) = (from_dirs.get(common), to_dirs.get(common)) else {
            continue;
        };
        let parent = from_dirs[..common].join("/");
        let (graph, why) = graphs.entry(parent).or_default();
        why.entry((from_f.to_string(), to_f.to_string()))
            .or_insert_with(|| format!("{from} -> {to} ({name})"));
        graph
            .entry(from_f.to_string())
            .or_default()
            .insert(to_f.to_string());
    }
    let mut report = String::new();
    for (parent, (graph, why)) in &graphs {
        let scope = if parent.is_empty() {
            "src"
        } else {
            parent.as_str()
        };
        for cycle in cycles(graph) {
            append_folder_cycle(&mut report, scope, graph, why, &cycle);
        }
    }
    assert!(report.is_empty(), "{report}");
}

fn append_folder_cycle(
    report: &mut String,
    scope: &str,
    graph: &BTreeMap<String, BTreeSet<String>>,
    why: &HashMap<(String, String), String>,
    cycle: &BTreeSet<String>,
) {
    *report += &format!(
        "\n{} folders under {scope}/ depend on each other:\n",
        cycle.len()
    );
    for from in cycle {
        for to in graph[from].iter().filter(|v| cycle.contains(*v)) {
            *report += &format!(
                "  {from} -> {to}    ({})\n",
                why[&(from.clone(), to.clone())]
            );
        }
    }
}

#[test]
#[ignore = "needs rust-analyzer: cargo test --test coupling -- --ignored"]
fn leaf_modules_do_not_use_app_context() {
    let Analysis { file_links, .. } = analysis();
    let allowed_prefixes = [
        "infra/chat/",
        "infra/acp/",
        "infra/commands/",
        "infra/harness/",
    ];
    let forbidden_leaves = [
        "infra/commands/completer/",
        "infra/harness/logs/activity.rs",
        "infra/harness/sandbox/oracle.rs",
    ];
    let violations: Vec<_> = file_links
        .iter()
        .filter(|(from, to, _)| {
            to.starts_with("infra/chat/context/")
                && *from != "main.rs"
                && (forbidden_leaves
                    .iter()
                    .any(|leaf| from == leaf || (leaf.ends_with('/') && from.starts_with(leaf)))
                    || !allowed_prefixes.iter().any(|p| from.starts_with(p)))
        })
        .map(|(from, to, name)| format!("  {from} -> {to}    ({name})"))
        .collect();
    assert!(
        violations.is_empty(),
        "only orchestrators (main.rs and infra/{{chat,acp,commands,harness}}/, excluding leaf modules) may depend on infra/chat/context/:\n{}",
        violations.join("\n")
    );
}

#[test]
#[ignore = "needs rust-analyzer: cargo test --test coupling -- --ignored"]
fn infra_chat_does_not_depend_on_infra_siblings() {
    let Analysis { file_links, .. } = analysis();
    let violations: Vec<_> = file_links
        .iter()
        .filter(|(from, to, _)| {
            from.starts_with("infra/chat/")
                && to.starts_with("infra/")
                && !to.starts_with("infra/chat/")
        })
        .map(|(from, to, name)| format!("  {from} -> {to}    ({name})"))
        .collect();
    assert!(
        violations.is_empty(),
        "infra/chat/ production code must stay decoupled from other infra/ modules:\n{}",
        violations.join("\n")
    );
}

#[test]
#[ignore = "needs rust-analyzer: cargo test --test coupling -- --ignored"]
fn infra_commands_does_not_depend_on_harness_or_storage() {
    let Analysis { file_links, .. } = analysis();
    let violations: Vec<_> = file_links
        .iter()
        .filter(|(from, to, _)| {
            from.starts_with("infra/commands/")
                && (to.starts_with("infra/harness/") || to.starts_with("infra/storage/"))
        })
        .map(|(from, to, name)| format!("  {from} -> {to}    ({name})"))
        .collect();
    assert!(
        violations.is_empty(),
        "infra/commands/ production code must stay decoupled from infra/harness/ and infra/storage/:\n{}",
        violations.join("\n")
    );
}

/// Without them, `rust-analyzer` follows no call through a type of the standard library,
/// such as `Arc`, and the check would pass for lack of links.
fn require_std_sources(root: &Path) {
    let run = Command::new("rustc")
        .args(["--print", "sysroot"])
        .current_dir(root)
        .output()
        .expect("`rustc` must be installed");
    let sysroot = String::from_utf8_lossy(&run.stdout);
    assert!(
        Path::new(sysroot.trim())
            .join("lib/rustlib/src/rust/library")
            .is_dir(),
        "the sources of the standard library are missing: `rustup component add rust-src`"
    );
}

/// What `rust-analyzer` found in each file of `src/`.
fn index(root: &Path) -> BTreeMap<String, Vec<Occurrence>> {
    let output = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("coupling.scip");
    let _ = std::fs::remove_file(&output);
    let run = Command::new("rust-analyzer")
        .arg("scip")
        .arg(root)
        .arg("--output")
        .arg(&output)
        .output()
        .expect("`rust-analyzer` must be installed");
    assert!(
        run.status.success(),
        "`rust-analyzer scip` failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let bytes = std::fs::read(&output).expect("`rust-analyzer scip` wrote nothing");

    // The field numbers of `scip.proto`.
    let mut files = BTreeMap::new();
    for (_, document) in fields(&bytes).filter(|(field, _)| *field == 2) {
        let mut path = String::new();
        let mut occurrences = Vec::new();
        for (field, value) in fields(document) {
            match field {
                1 => path = String::from_utf8_lossy(value).into_owned(),
                2 => occurrences.push(occurrence(value)),
                _ => {}
            }
        }
        let path = path.replace('\\', "/");
        if path.starts_with("src/") {
            files.insert(path, occurrences);
        }
    }
    files
}

fn occurrence(message: &[u8]) -> Occurrence {
    let mut found = Occurrence {
        line: 0,
        symbol: String::new(),
        is_definition: false,
    };
    for (field, value) in fields(message) {
        match field {
            // The range, packed: it starts with the line.
            1 => found.line = varint(value).0 as usize,
            2 => found.symbol = String::from_utf8_lossy(value).into_owned(),
            3 => found.is_definition = varint(value).0 & 1 == 1,
            _ => {}
        }
    }
    found
}

/// The number at the start of `bytes`, and its length.
fn varint(bytes: &[u8]) -> (u64, usize) {
    let mut number = 0;
    for (index, byte) in bytes.iter().enumerate() {
        number |= u64::from(byte & 127) << (7 * index);
        if byte & 128 == 0 {
            return (number, index + 1);
        }
    }
    (number, bytes.len())
}

/// The fields of a protobuf message. The value of a number is given as its bytes.
fn fields(mut message: &[u8]) -> impl Iterator<Item = (u64, &[u8])> {
    std::iter::from_fn(move || {
        if message.is_empty() {
            return None;
        }
        let (key, read) = varint(message);
        message = &message[read..];
        let (start, length) = match key & 7 {
            0 => (0, varint(message).1),
            2 => {
                let (length, read) = varint(message);
                (read, length as usize)
            }
            1 => (0, 8),
            5 => (0, 4),
            other => panic!("unknown protobuf wire type {other}"),
        };
        let value = &message[start..start + length];
        message = &message[start + length..];
        Some((key >> 3, value))
    })
}

fn drop_ignored_code(root: &Path, files: &mut BTreeMap<String, Vec<Occurrence>>) {
    let mut test_files = Vec::new();
    for (path, occurrences) in files.iter_mut() {
        let source = std::fs::read_to_string(root.join(path)).unwrap();
        let (lines, modules) = test_code(&source);
        let passed_on = re_exports(&source);
        occurrences.retain(|v| !lines.contains(&v.line) && !passed_on.contains(&v.line));
        let folder = match path.strip_suffix("/mod.rs") {
            Some(folder) => folder,
            None if path == "src/main.rs" => "src",
            None => path.trim_end_matches(".rs"),
        };
        for module in modules {
            test_files.push(format!("{folder}/{module}.rs"));
            test_files.push(format!("{folder}/{module}/"));
        }
    }
    files.retain(|path, _| {
        !test_files
            .iter()
            .any(|test| path == test || (test.ends_with('/') && path.starts_with(test)))
    });
}

/// The lines that only tests compile, and the modules that only tests have in files of
/// their own.
fn test_code(source: &str) -> (BTreeSet<usize>, Vec<String>) {
    let lines: Vec<&str> = source.lines().collect();
    let (mut skipped, mut modules) = (BTreeSet::new(), Vec::new());
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index].trim_start();
        if !line.starts_with("#[cfg(test)]") && !line.starts_with("#[cfg(all(test") {
            index += 1;
            continue;
        }
        let indent = &lines[index][..lines[index].len() - line.len()];
        // Past the other attributes, to the end of the first line of the item.
        let mut end = index + 1;
        while end + 1 < lines.len()
            && (lines[end].trim_start().starts_with(['#', '/'])
                || !lines[end].trim_end().ends_with(['{', ';', '}', ',']))
        {
            end += 1;
        }
        if let Some(last) = lines.get(end) {
            let declared = last.trim().strip_suffix(';').and_then(|v| {
                let (_, name) = v.split_once("mod ")?;
                Some(name.to_string())
            });
            modules.extend(declared);
            if last.trim_end().ends_with('{') {
                end = find_block_end(&lines, end, indent);
            }
        }
        skipped.extend(index..=end);
        index = end + 1;
    }
    (skipped, modules)
}

fn find_block_end(lines: &[&str], mut end: usize, indent: &str) -> usize {
    let closing = [format!("{indent}}}"), format!("{indent}}};")];
    while end + 1 < lines.len() && !closing.iter().any(|v| lines[end] == v) {
        end += 1;
    }
    end
}

/// The lines of the `pub use` statements.
fn re_exports(source: &str) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut inside = false;
    for (index, line) in source.lines().enumerate() {
        let line = line.trim();
        inside |=
            line.starts_with("pub use ") || (line.starts_with("pub(") && line.contains(") use "));
        if inside {
            found.insert(index);
            inside = !line.ends_with(';');
        }
    }
    found
}

/// The files that define each name. Modules are left out: naming one in a path is not
/// using it.
fn definitions(files: &BTreeMap<String, Vec<Occurrence>>) -> HashMap<&str, BTreeSet<&str>> {
    let mut definitions: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for (path, occurrences) in files {
        for v in occurrences.iter().filter(|v| v.is_definition) {
            if !v.symbol.starts_with("local ") && !v.symbol.ends_with('/') {
                definitions.entry(&v.symbol).or_default().insert(path);
            }
        }
    }
    definitions
}

/// Which file uses which, with one of the names it uses.
fn links(files: &BTreeMap<String, Vec<Occurrence>>) -> BTreeMap<(String, String), String> {
    let definitions = definitions(files);
    let mut links = BTreeMap::new();
    for (path, occurrences) in files {
        for v in occurrences.iter().filter(|v| !v.is_definition) {
            let Some(defined_in) = definitions.get(v.symbol.as_str()) else {
                continue;
            };
            if defined_in.contains(path.as_str()) {
                continue;
            }
            let name = v.symbol.rsplit(' ').next().unwrap_or_default();
            for to in defined_in {
                links
                    .entry((path.clone(), to.to_string()))
                    .or_insert_with(|| format!("line {}: {name}", v.line + 1));
            }
        }
    }
    links
}

/// The unit that each file belongs to: itself, or for a file with an `impl` of a type from
/// another file, the file of that type. A unit goes by the path of its file, without `src/`.
fn units(root: &Path, files: &BTreeMap<String, Vec<Occurrence>>) -> HashMap<String, String> {
    let definitions = definitions(files);
    let mut type_of = BTreeMap::new();
    for (path, occurrences) in files {
        let source = std::fs::read_to_string(root.join(path)).unwrap();
        let lines: Vec<&str> = source.lines().collect();
        for v in occurrences.iter().filter(|v| !v.is_definition) {
            let line = lines.get(v.line).copied().unwrap_or_default();
            // Inherent `impl`s only: implementing a trait does not make a type the file's own.
            if !line.starts_with("impl") || line.contains(" for ") || !v.symbol.ends_with('#') {
                continue;
            }
            let name = v.symbol.trim_end_matches('#');
            let name = name.rsplit(['/', ' ']).next().unwrap_or_default();
            let after_impl = line.split_once(' ').map(|(_, v)| v).unwrap_or_default();
            if let Some(defined_in) = definitions.get(v.symbol.as_str())
                && after_impl.starts_with(name)
                && let Some(to) = defined_in.first()
                && *to != path
            {
                type_of.insert(path.as_str(), *to);
            }
        }
    }
    files
        .keys()
        .map(|path| {
            let unit = type_of.get(path.as_str()).copied().unwrap_or(path);
            let unit = unit.trim_start_matches("src/");
            (path.clone(), unit.to_string())
        })
        .collect()
}

fn reaches(graph: &Graph, from: &str, to: &str) -> bool {
    let (mut seen, mut next) = (BTreeSet::new(), vec![from]);
    while let Some(unit) = next.pop() {
        for target in graph.get(unit).into_iter().flatten() {
            if target == to {
                return true;
            }
            if seen.insert(target) {
                next.push(target);
            }
        }
    }
    false
}

/// The groups of units that all depend on each other.
fn cycles(graph: &Graph) -> BTreeSet<BTreeSet<String>> {
    graph
        .keys()
        .filter(|unit| reaches(graph, unit, unit))
        .map(|unit| {
            graph
                .keys()
                .filter(|other| reaches(graph, unit, other) && reaches(graph, other, unit))
                .cloned()
                .collect()
        })
        .collect()
}
