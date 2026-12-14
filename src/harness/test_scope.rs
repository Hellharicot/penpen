//! Keeps `%tester%` to the tests. What it finds wrong goes to the reviewer: fixed on the
//! spot, it would skip the outline, the developer and the review.
use crate::harness::outline::is_always_in_scope;
use crate::harness::snapshot::Snapshot;

use anyhow::Result;

use std::path::PathBuf;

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

/// The files of the project before a command, to undo what it must not change.
pub struct TestsGuard {
    repo: PathBuf,
    before: Snapshot,
}

impl TestsGuard {
    pub fn new(repo: PathBuf) -> Result<Self> {
        let before = Snapshot::take(&repo)?;
        Ok(Self { repo, before })
    }

    /// Puts back all but the tests. Returns the files it put back.
    pub fn restore(&self) -> Result<Vec<String>> {
        let after = Snapshot::take(&self.repo)?;
        let mut undone = vec![];
        for file in self.before.changed(&after)? {
            if !self.only_changes_tests(&file, &after)? {
                undone.push(file);
            }
        }
        self.before.restore(&after, &undone)?;
        Ok(undone)
    }

    fn only_changes_tests(&self, file: &str, after: &Snapshot) -> Result<bool> {
        if is_test_file(file) || is_always_in_scope(file) || !file.ends_with(".rs") {
            return Ok(is_test_change(file, "", ""));
        }
        Ok(is_test_change(
            file,
            &self.before.read(file)?,
            &after.read(file)?,
        ))
    }
}

pub fn is_test_change(file: &str, before: &str, after: &str) -> bool {
    is_test_file(file)
        || is_always_in_scope(file)
        || file.ends_with(".rs") && without_test_modules(before) == without_test_modules(after)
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

/// Rust keeps unit tests in the file that they test. Returns the other lines, without the
/// empty ones. Relies on the layout of rustfmt: such a module ends at the first `}` that
/// starts a line.
fn without_test_modules(code: &str) -> Vec<&str> {
    let lines: Vec<&str> = code.lines().filter(|v| !v.trim().is_empty()).collect();
    let mut kept = vec![];
    let mut i = 0;
    while i < lines.len() {
        match test_module_len(&lines[i..]) {
            Some(len) => i += len,
            None => {
                kept.push(lines[i]);
                i += 1;
            }
        }
    }
    kept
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
    use super::{TestsGuard, is_test_file, without_test_modules};
    use crate::harness::snapshot::git_in;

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
    fn only_the_changes_to_tests_stay() {
        let repo = Repo::new("guard");
        repo.write(".gitignore", "target\n");
        repo.write("src/a.rs", CODE);
        repo.write("src/b.rs", &format!("{CODE}{TESTS}"));
        repo.write("src/gone.rs", CODE);
        repo.write("src/edited.rs", CODE);
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-qm", "init"]);
        // What was there before the command is not its own, even if it is not committed.
        repo.write("src/edited.rs", "edited by the user");
        repo.write("notes [1].md", "mine");
        let status = repo.git(&["status", "--porcelain"]);

        let guard = TestsGuard::new(repo.0.clone()).unwrap();
        assert_eq!(repo.git(&["status", "--porcelain"]), status);
        assert!(guard.restore().unwrap().is_empty());

        let tested = format!("{CODE}{}", TESTS.replace("fn t", "fn more"));
        repo.write("src/a.rs", &tested);
        repo.write("src/b.rs", &format!("{}{TESTS}", CODE.replace('1', "2")));
        fs::remove_file(repo.0.join("src/gone.rs")).unwrap();
        repo.write("src/edited.rs", "edited by the agent");
        repo.write("notes [1].md", "its own");
        repo.write("src/new.rs", CODE);
        repo.write("tests/é.py", "new");
        repo.write("Cargo.lock", "new");
        repo.write("target/out", "new");
        // Committing does not make it stay.
        repo.git(&["commit", "-qam", "sneaky"]);

        let undone = guard.restore().unwrap();
        let expected = [
            "notes [1].md",
            "src/b.rs",
            "src/edited.rs",
            "src/gone.rs",
            "src/new.rs",
        ];
        assert_eq!(undone, expected);
        assert_eq!(repo.read("src/a.rs").unwrap(), tested);
        assert_eq!(repo.read("src/b.rs").unwrap(), format!("{CODE}{TESTS}"));
        assert_eq!(repo.read("src/gone.rs").unwrap(), CODE);
        assert_eq!(repo.read("src/edited.rs").unwrap(), "edited by the user");
        assert_eq!(repo.read("notes [1].md").unwrap(), "mine");
        assert_eq!(repo.read("src/new.rs"), None);
        for file in ["tests/é.py", "Cargo.lock", "target/out"] {
            assert_eq!(repo.read(file).unwrap(), "new", "{file}");
        }
    }

    #[test]
    fn a_repository_without_a_commit_is_fine() {
        let repo = Repo::new("empty");
        let guard = TestsGuard::new(repo.0.clone()).unwrap();
        repo.write("a.py", "new");
        repo.write("test_a.py", "new");
        assert_eq!(guard.restore().unwrap(), ["a.py"]);
        assert_eq!(repo.read("test_a.py").unwrap(), "new");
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
}
