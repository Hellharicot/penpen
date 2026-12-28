//! `_tester` only adds tests: no line of the branch changes, even in its copy, or what it
//! reports would be about other code, or weaker tests, than those of the branch.
use crate::domain::harness::scope::is_always_in_scope;
use crate::infra::tools::edit::Edit;
use crate::infra::tools::snapshot::Snapshot;

use anyhow::Result;

const TEST_FOLDERS: [&str; 11] = [
    "__fixtures__",
    "__mocks__",
    "__snapshots__",
    "__tests__",
    "e2e",
    "fixtures",
    "spec",
    "test",
    "testdata",
    "test_data",
    "tests",
];

/// After a command in the copy: puts back the files of the branch that it changed otherwise.
/// Those it made can stay, as all goes with the copy. Returns the files it put back.
pub fn undo_changes(original: &Snapshot, after: &Snapshot) -> Result<Vec<String>> {
    let mut undone = vec![];
    for file in original.changed(after)? {
        // Tools write the lock files.
        if is_always_in_scope(&file) && !file.ends_with(".gitignore") {
            continue;
        }
        // Not text: it cannot be an addition.
        let stays = match (original.read(&file), after.read(&file)) {
            (Ok(None), _) => true,
            (Ok(Some(before)), Ok(Some(now))) => adds_tests(&file, Some(&before), &now),
            _ => false,
        };
        if !stays {
            undone.push(file);
        }
    }
    original.restore(after, &undone)?;
    Ok(undone)
}

/// Whether an edit only adds tests to the original, as `_tester` may. It can then change what
/// it added.
pub fn edit_adds_tests(edit: &Edit, original: &Snapshot) -> Result<bool> {
    Ok(match edit.proposed_text() {
        Some((name, after)) => adds_tests(name, original.read(name)?.as_deref(), after),
        None => false,
    })
}

/// Whether `after` is `original` with tests added. `original` is `None` for a new file.
pub fn adds_tests(file: &str, original: Option<&str>, after: &str) -> bool {
    let before = original.unwrap_or_default();
    let is_in_tests = is_test_file(file)
        || file.ends_with(".rs") && without_test_modules(before) == without_test_modules(after);
    is_in_tests && keeps_lines(before, after)
}

/// Whether all the lines of `before` are still there, in their order.
fn keeps_lines(before: &str, after: &str) -> bool {
    let mut after = after.lines();
    before.lines().all(|line| after.any(|v| v == line))
}

/// By the names that test runners look for.
pub fn is_test_file(file: &str) -> bool {
    let (folders, name) = file.rsplit_once('/').unwrap_or(("", file));
    if folders.split('/').any(|v| TEST_FOLDERS.contains(&v)) {
        return true;
    }
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let words: Vec<&str> = stem.split(['_', '-', '.']).collect();
    let is_test = |v: &str| matches!(v, "test" | "tests");
    is_test(words[0])
        || is_test(words[words.len() - 1])
        // `cart.spec.ts`, but not `spec.ts`, which may be about specifications.
        || words.len() > 1 && words[words.len() - 1] == "spec"
        // `CartTest.java`
        || ["Test", "Tests", "Spec"].iter().any(|v| stem.ends_with(v))
        || name == "conftest.py"
        || extension == "snap"
}

/// Whether inline tests inside a non-test source file can be mechanically isolated from
/// production lines.
pub fn supports_inline_test_editing(file: &str) -> bool {
    file.ends_with(".rs")
}

/// Whether the isolated inline test block(s) of `file` differ between `before` and `after`
/// (preserving blank lines so whitespace-only changes are detected).
pub fn inline_tests_changed(file: &str, before: &str, after: &str) -> bool {
    if !supports_inline_test_editing(file) {
        return false;
    }
    let (_, _, before_inline) = split_test_modules_exact(before);
    let (_, _, after_inline) = split_test_modules_exact(after);
    before_inline != after_inline
}

/// Returns `(production_text, inline_test_text)` for a file whose inline test sections can be
/// mechanically isolated from production lines.
pub fn isolate_inline_tests(file: &str, code: &str) -> Option<(String, String)> {
    if !supports_inline_test_editing(file) {
        return None;
    }
    let (prod, decls, inline) = split_test_modules_exact(code);
    let mut non_test = prod;
    non_test.extend(decls);
    Some((non_test.join("\n"), inline.join("\n")))
}

/// Whether writing `after` to `file` (previously `original`) stays strictly inside test scope:
/// either an existing dedicated test file, or edits limited strictly to existing isolated inline
/// test block(s) without modifying any production line (including blank lines) or external
/// test-module declaration (including nested declarations inside inline test blocks).
pub fn only_changes_tests(file: &str, original: Option<&str>, after: &str) -> bool {
    let Some(before) = original else {
        return false;
    };
    if is_test_file(file) {
        return true;
    }
    if !supports_inline_test_editing(file) {
        return false;
    }
    let (before_prod, before_decls, before_inline) = split_test_modules_exact(before);
    if before_inline.is_empty() {
        return false;
    }
    let (after_prod, after_decls, after_inline) = split_test_modules_exact(after);
    before_prod == after_prod
        && before_decls == after_decls
        && nested_external_mod_decls(&before_inline) == nested_external_mod_decls(&after_inline)
}

/// Rust keeps unit tests in the file that they test. Returns the other lines, without the
/// empty ones. Relies on the layout of rustfmt: such a module ends at the first `}` that
/// starts a line.
fn without_test_modules(code: &str) -> Vec<&str> {
    let lines: Vec<&str> = code.lines().filter(|v| !v.trim().is_empty()).collect();
    let (prod, _, _) = split_lines_into_sections(&lines);
    prod
}

/// Splits lines preserving blank lines into `(production, test_module_declarations, inline_test_blocks)`.
fn split_test_modules_exact(code: &str) -> (Vec<&str>, Vec<&str>, Vec<&str>) {
    let lines: Vec<&str> = code.lines().collect();
    split_lines_into_sections(&lines)
}

fn split_lines_into_sections<'a>(lines: &[&'a str]) -> (Vec<&'a str>, Vec<&'a str>, Vec<&'a str>) {
    let mut prod = vec![];
    let mut decls = vec![];
    let mut inline_tests = vec![];
    let mut i = 0;
    while i < lines.len() {
        match test_module_len(&lines[i..]) {
            Some(len) => {
                if lines[i + len - 1] == "}" {
                    inline_tests.extend_from_slice(&lines[i..i + len]);
                } else {
                    decls.extend_from_slice(&lines[i..i + len]);
                }
                i += len;
            }
            None => {
                prod.push(lines[i]);
                i += 1;
            }
        }
    }
    (prod, decls, inline_tests)
}

fn nested_external_mod_decls<'a>(inline_lines: &[&'a str]) -> Vec<&'a str> {
    inline_lines
        .iter()
        .copied()
        .skip(1)
        .map(str::trim)
        .filter(|line| {
            let is_mod = ["mod ", "pub mod ", "pub(crate) mod ", "pub(super) mod "]
                .iter()
                .any(|prefix| line.starts_with(prefix));
            is_mod && line.ends_with(';')
        })
        .collect()
}

/// The number of lines of the test module that starts here, if one does.
fn test_module_len(lines: &[&str]) -> Option<usize> {
    let attributes = lines.iter().take_while(|v| v.starts_with("#[")).count();
    let is_for_tests = |v: &&str| v.starts_with("#[cfg(test)]") || v.starts_with("#[cfg(all(test,");
    if !lines[..attributes].iter().any(is_for_tests) {
        return None;
    }
    let declaration = lines.get(attributes)?;
    let is_module = ["mod ", "pub mod ", "pub(crate) mod "]
        .iter()
        .any(|v| declaration.starts_with(v));
    if !is_module {
        return None;
    }
    if !declaration.ends_with('{') {
        let is_whole = declaration.ends_with(';') || declaration.ends_with("{}");
        return is_whole.then_some(attributes + 1);
    }
    let end = lines[attributes..].iter().position(|v| *v == "}")?;
    Some(attributes + end + 1)
}

#[cfg(test)]
mod tests {
    use super::{adds_tests, is_test_file, undo_changes, without_test_modules};
    use crate::infra::tools::snapshot::{Snapshot, git_in};

    use std::fs;
    use std::path::PathBuf;

    struct Repo(PathBuf);

    impl Repo {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("penpen-tests-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("src")).unwrap();
            let repo = Self(dir);
            repo.git(&["init", "-q"]);
            repo.git(&["config", "user.email", "t@example.com"]);
            repo.git(&["config", "user.name", "T"]);
            // Git for Windows would put CRLF in what it restores.
            repo.git(&["config", "core.autocrlf", "false"]);
            repo
        }

        fn git(&self, args: &[&str]) -> String {
            git_in(&self.0, args, None).unwrap()
        }

        fn write(&self, file: &str, text: &str) {
            fs::create_dir_all(self.0.join(file).parent().unwrap()).unwrap();
            fs::write(self.0.join(file), text).unwrap();
        }

        fn read(&self, file: &str) -> Option<String> {
            fs::read_to_string(self.0.join(file)).ok()
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const CODE: &str = "fn a() {\n    1;\n}\n";
    const TESTS: &str = "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n";

    #[test]
    fn commands_only_leave_additions() {
        let repo = Repo::new("guard");
        repo.write(".gitignore", "target\n");
        repo.write("src/a.rs", CODE);
        repo.write("src/b.rs", &format!("{CODE}{TESTS}"));
        repo.write("src/gone.rs", CODE);
        repo.write("tests/old.py", "def test_old():\n    assert True\n");
        repo.write("tests/deleted.py", "def test_gone(): pass\n");
        repo.write("tests/snapshot.snap", "expected\n");
        repo.write("Cargo.lock", "old");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-qm", "init"]);
        let original = Snapshot::of_commit(&repo.0, "HEAD").unwrap();
        let undo = || undo_changes(&original, &Snapshot::take(&repo.0).unwrap()).unwrap();
        assert!(undo().is_empty());

        let tested = format!("{CODE}{TESTS}");
        repo.write("src/a.rs", &tested);
        repo.write("src/b.rs", &format!("{}{TESTS}", CODE.replace('1', "2")));
        fs::remove_file(repo.0.join("src/gone.rs")).unwrap();
        repo.write("tests/old.py", "def test_old():\n    pass\n");
        fs::remove_file(repo.0.join("tests/deleted.py")).unwrap();
        repo.write("tests/snapshot.snap", "what the program printed\n");
        repo.write(".gitignore", "target\n*.py\n");
        repo.write("Cargo.lock", "new");
        repo.write("report.xml", "made by a test run");
        // Committing does not make it stay.
        repo.git(&["commit", "-qam", "sneaky"]);

        let expected = [
            ".gitignore",
            "src/b.rs",
            "src/gone.rs",
            "tests/deleted.py",
            "tests/old.py",
            "tests/snapshot.snap",
        ];
        assert_eq!(undo(), expected);
        assert_eq!(repo.read("src/a.rs").unwrap(), tested);
        assert_eq!(repo.read("src/b.rs").unwrap(), format!("{CODE}{TESTS}"));
        assert_eq!(repo.read("src/gone.rs").unwrap(), CODE);
        assert_eq!(
            repo.read("tests/deleted.py").unwrap(),
            "def test_gone(): pass\n"
        );
        assert_eq!(repo.read(".gitignore").unwrap(), "target\n");
        assert_eq!(repo.read("Cargo.lock").unwrap(), "new");
        assert!(repo.read("report.xml").is_some());
    }

    #[test]
    fn only_additions_of_tests_are_accepted() {
        let tested = format!("{CODE}{TESTS}");
        let more = tested.replace("    fn t() {}", "    fn t() {}\n    #[test]\n    fn u() {}");
        let renamed = tested.replace("fn t", "fn u");
        let wrapped = format!("#[cfg(test)]\nmod hidden {{\n{CODE}}}\n");
        let changed = format!("{}{TESTS}", CODE.replace('1', "2"));
        let new_file = "#[cfg(test)]\nmod tests {\n}\n";
        for (file, original, after, expected) in [
            ("src/a.rs", Some(CODE), tested.as_str(), true),
            ("src/a.rs", Some(&*tested), more.as_str(), true),
            ("src/a.rs", Some(&*tested), renamed.as_str(), false),
            ("src/a.rs", Some(&*tested), CODE, false),
            ("src/a.rs", Some(CODE), wrapped.as_str(), false),
            ("src/a.rs", Some(&*tested), changed.as_str(), false),
            ("src/new.rs", None, new_file, true),
            ("src/new.rs", None, CODE, false),
            ("tests/new.py", None, "x", true),
            ("tests/old.py", Some("a\nb\n"), "a\nnew\nb\n", true),
            ("tests/old.py", Some("a\nb\n"), "b\n", false),
            // A name of a test is no reason to change what is there.
            ("src/test_scope.rs", Some("a\nb\n"), "a\nc\n", false),
            ("Cargo.toml", Some("a\n"), "a\nb\n", false),
            (".gitignore", Some("a\n"), "a\nb\n", false),
        ] {
            let found = adds_tests(file, original, after);
            assert_eq!(found, expected, "{file}: {after}");
        }
    }

    #[test]
    fn test_files_are_known_by_their_names() {
        for file in [
            "tests/cart.rs",
            "src/cart/tests.rs",
            "src/cart_tests.rs",
            "pkg/cart_test.go",
            "test_cart.py",
            "tests/data/input.json",
            "src/__tests__/cart.js",
            "src/cart.test.tsx",
            "src/cart.spec.ts",
            "spec/cart_spec.rb",
            "src/CartTest.java",
            "src/snapshots/cart.snap",
            "conftest.py",
        ] {
            assert!(is_test_file(file), "{file}");
        }
        for file in [
            "src/cart.rs",
            "src/latest.rs",
            "src/contest/mod.rs",
            "src/specs.rs",
            "src/spec.ts",
            "src/attestation.py",
            "Cargo.toml",
            "testing.md",
        ] {
            assert!(!is_test_file(file), "{file}");
        }
    }

    #[test]
    fn test_modules_are_told_from_the_code_around_them() {
        let code = "use a;\n#[cfg(test)]\npub use b;\n\n#[cfg(test)]\nmod tests;\n\
                    #[cfg(all(test, unix))]\n#[allow(dead_code)]\nmod more {\n    fn c() {\n    }\n}\n\
                    #[cfg(not(test))]\nmod real {\n}\nfn d() {}\n";
        let expected = [
            "use a;",
            "#[cfg(test)]",
            "pub use b;",
            "#[cfg(not(test))]",
            "mod real {",
            "}",
            "fn d() {}",
        ];
        assert_eq!(without_test_modules(code), expected);
        // Not closed: nothing tells where the code starts again.
        let open = "#[cfg(test)]\nmod tests {\nfn d() {}";
        assert_eq!(without_test_modules(open).len(), 3);
    }

    #[test]
    fn the_tester_can_change_what_it_added_and_nothing_else() {
        use super::edit_adds_tests;
        use crate::infra::tools::edit::Edit;
        use crate::infra::tools::snapshot::{Snapshot, git_in};
        use serde_json::json;
        use std::fs;

        let dir = std::env::temp_dir().join(format!(
            "penpen-test-scope-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        let code = "fn a() {}\nfn b() {}\n";
        fs::write(dir.join("src/a.rs"), code).unwrap();
        let git = |args: &[&str]| git_in(&dir, args, None).unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ]);
        let original = Snapshot::of_commit(&dir, "HEAD").unwrap();
        let tests = "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n";
        for (path, content, expected) in [
            ("tests/a.rs", "x".to_string(), true),
            ("src/a.rs", format!("{code}{tests}"), true),
            ("src/a.rs", format!("fn c() {{}}\n{tests}"), false),
            ("src/new.rs", "fn c() {}".to_string(), false),
        ] {
            let arguments = json!({"path": path, "content": content});
            let edit = Edit::prepare(&dir, "write_file", &arguments).unwrap();
            let found = edit_adds_tests(&edit, &original).unwrap();
            assert_eq!(found, expected, "{path}: {content}");
        }
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("tests/mine.rs"), "first try").unwrap();
        let arguments = json!({"path": "tests/mine.rs", "content": "second try"});
        let edit = Edit::prepare(&dir, "write_file", &arguments).unwrap();
        assert!(edit_adds_tests(&edit, &original).unwrap(), "it is its own");
        let paths = json!({"from": "src/a.rs", "to": "tests/a.rs"});
        let edit = Edit::prepare(&dir, "move_file", &paths).unwrap();
        assert!(!edit_adds_tests(&edit, &original).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn inline_test_helpers_isolate_rust_blocks_and_protect_prod_and_decls() {
        use super::{inline_tests_changed, isolate_inline_tests, only_changes_tests};

        let before = "fn prod() -> i32 {\n\n    1\n}\n\n#[cfg(test)]\nmod external;\n\n#[cfg(test)]\nmod tests {\n    #[cfg(test)]\n    mod nested_external;\n    #[test]\n    fn a() {}\n    #[test]\n    fn b() {}\n}\n";
        let trimmed = "fn prod() -> i32 {\n\n    1\n}\n\n#[cfg(test)]\nmod external;\n\n#[cfg(test)]\nmod tests {\n    #[cfg(test)]\n    mod nested_external;\n    #[test]\n    fn a() {}\n}\n";
        let removed_all_with_nested =
            "fn prod() -> i32 {\n\n    1\n}\n\n#[cfg(test)]\nmod external;\n";
        let touched_prod = "fn prod() -> i32 {\n\n    2\n}\n\n#[cfg(test)]\nmod external;\n\n#[cfg(test)]\nmod tests {\n    #[cfg(test)]\n    mod nested_external;\n    #[test]\n    fn a() {}\n}\n";
        let touched_prod_blank = "fn prod() -> i32 {\n    1\n}\n\n#[cfg(test)]\nmod external;\n\n#[cfg(test)]\nmod tests {\n    #[cfg(test)]\n    mod nested_external;\n    #[test]\n    fn a() {}\n}\n";
        let dropped_decl = "fn prod() -> i32 {\n\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    #[cfg(test)]\n    mod nested_external;\n    #[test]\n    fn a() {}\n}\n";
        let dropped_nested_decl = "fn prod() -> i32 {\n\n    1\n}\n\n#[cfg(test)]\nmod external;\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn a() {}\n}\n";
        let inline_blank_edit = "fn prod() -> i32 {\n\n    1\n}\n\n#[cfg(test)]\nmod external;\n\n#[cfg(test)]\nmod tests {\n    #[cfg(test)]\n    mod nested_external;\n\n    #[test]\n    fn a() {}\n    #[test]\n    fn b() {}\n}\n";
        let simple_before =
            "fn prod() -> i32 { 1 }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn a() {}\n}\n";
        let simple_removed = "fn prod() -> i32 { 1 }\n";
        let no_inline = "fn prod() -> i32 {\n\n    1\n}\n\n#[cfg(test)]\nmod external;\n";
        let added_inline = "fn prod() -> i32 {\n\n    1\n}\n\n#[cfg(test)]\nmod external;\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn a() {}\n}\n";

        assert!(inline_tests_changed("src/lib.rs", before, trimmed));
        assert!(inline_tests_changed(
            "src/lib.rs",
            before,
            inline_blank_edit
        ));
        assert!(!inline_tests_changed("src/lib.rs", no_inline, no_inline));
        assert!(!inline_tests_changed(
            "src/lib.rs",
            "fn prod() {}\n",
            "fn prod() {}\n#[cfg(test)]\nmod external;\n"
        ));
        assert!(inline_tests_changed(
            "src/lib.rs",
            "fn prod() { 1 }\n",
            added_inline
        ));
        assert!(!inline_tests_changed("src/lib.py", before, trimmed));

        let (prod_only, test_only) = isolate_inline_tests("src/lib.rs", before).unwrap();
        assert!(prod_only.contains("fn prod()"));
        assert!(!prod_only.contains("fn a()"));
        assert!(test_only.contains("fn a()"));
        assert!(!test_only.contains("fn prod()"));

        assert!(only_changes_tests("src/lib.rs", Some(before), trimmed));
        assert!(only_changes_tests(
            "src/lib.rs",
            Some(simple_before),
            simple_removed
        ));
        assert!(!only_changes_tests(
            "src/lib.rs",
            Some(before),
            removed_all_with_nested
        ));
        assert!(!only_changes_tests(
            "src/lib.rs",
            Some(before),
            touched_prod
        ));
        assert!(!only_changes_tests(
            "src/lib.rs",
            Some(before),
            touched_prod_blank
        ));
        assert!(!only_changes_tests(
            "src/lib.rs",
            Some(before),
            dropped_decl
        ));
        assert!(!only_changes_tests(
            "src/lib.rs",
            Some(before),
            dropped_nested_decl
        ));
        assert!(!only_changes_tests(
            "src/lib.rs",
            Some(no_inline),
            added_inline
        ));
        assert!(!only_changes_tests("src/lib.rs", None, trimmed));
        assert!(!only_changes_tests("src/lib.py", Some(before), trimmed));
        assert!(only_changes_tests("tests/lib.rs", Some("old"), "new"));
        assert!(!only_changes_tests("tests/new.rs", None, "anything"));
    }
}
