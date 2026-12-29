//! Whether the test runners of a command ran any test, from what they print: with a filter
//! that matches nothing, most of them succeed. What is not recognized is not judged.

/// Summaries are short.
const MAX_LINE_BYTES: usize = 500;

/// What one line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Seen {
    Ran,
    RanNone,
    /// Cargo starts a test binary, which may have a harness of its own.
    Binary,
    /// The summary of such a binary with the harness of Rust.
    BinaryRan,
    BinaryRanNone,
    /// Cargo is done building, and runs what follows.
    Built,
}

/// The summaries of one step.
#[derive(Debug, Default)]
pub(super) struct TestCount {
    /// Whether the step is a shell line with several `cargo test`: each must run a test.
    is_chain: bool,
    ran: usize,
    ran_none: usize,
    binaries: usize,
    summaries: usize,
    link_without_tests: bool,
}

impl TestCount {
    pub(super) fn new(is_chain: bool) -> Self {
        Self {
            is_chain,
            ..Self::default()
        }
    }

    pub(super) fn add(&mut self, seen: Seen) {
        match seen {
            Seen::Ran => self.ran += 1,
            Seen::RanNone => self.ran_none += 1,
            Seen::Binary => self.binaries += 1,
            Seen::BinaryRan => {
                self.ran += 1;
                self.summaries += 1;
            }
            Seen::BinaryRanNone => {
                self.ran_none += 1;
                self.summaries += 1;
            }
            Seen::Built if self.is_chain => {
                *self = Self {
                    is_chain: true,
                    link_without_tests: self.has_no_test(),
                    ..Self::default()
                };
            }
            Seen::Built => {}
        }
    }

    pub(super) fn has_no_test(&self) -> bool {
        let all_are_known = self.binaries <= self.summaries;
        self.link_without_tests || (self.ran_none > 0 && self.ran == 0 && all_are_known)
    }
}

/// Cuts a stream into lines.
#[derive(Debug, Default)]
pub(super) struct Lines {
    line: Vec<u8>,
}

impl Lines {
    pub(super) fn push(&mut self, bytes: &[u8], mut found: impl FnMut(Seen)) {
        for &byte in bytes {
            if byte == b'\n' {
                self.end(&mut found);
            } else if self.line.len() < MAX_LINE_BYTES {
                self.line.push(byte);
            }
        }
    }

    /// The last line may have no line break.
    pub(super) fn end(&mut self, mut found: impl FnMut(Seen)) {
        if let Some(seen) = read_line(&without_colors(&String::from_utf8_lossy(&self.line))) {
            found(seen);
        }
        self.line.clear();
    }
}

fn without_colors(line: &str) -> String {
    let mut text = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.find(|v| v.is_ascii_alphabetic());
        } else {
            text.push(c);
        }
    }
    text
}

fn read_line(line: &str) -> Option<Seen> {
    let line = line.trim_end();
    cargo(line)
        .or_else(|| go(line))
        .or_else(|| javascript(line.trim_start()))
        .or_else(|| python(line.trim_matches(['=', ' '])))
}

fn ran_if(has_run: bool) -> Seen {
    match has_run {
        true => Seen::Ran,
        false => Seen::RanNone,
    }
}

fn cargo(line: &str) -> Option<Seen> {
    if let Some(summary) = line.strip_prefix("test result: ") {
        let (_, counts) = summary.split_once(". ")?;
        let has_run = counts.split("; ").any(|part| {
            let (count, what) = part.split_once(' ').unwrap_or_default();
            matches!(what, "passed" | "failed" | "measured") && count != "0"
        });
        return Some(match has_run {
            true => Seen::BinaryRan,
            false => Seen::BinaryRanNone,
        });
    }
    let text = line.trim_start();
    if text.starts_with("Finished `") {
        return Some(Seen::Built);
    }
    // `cargo run` has a backtick there.
    let is_binary = text.starts_with("Doc-tests ")
        || (text.starts_with("Running ")
            && !text.starts_with("Running `")
            && text.ends_with(')')
            && text.contains(" ("));
    is_binary.then_some(Seen::Binary)
}

fn go(line: &str) -> Option<Seen> {
    let is_package = line.starts_with("ok  \t") || line.starts_with("?   \t");
    is_package
        .then(|| ran_if(!line.contains("[no tests to run]") && !line.contains("[no test files]")))
}

/// Jest, Vitest and Mocha.
fn javascript(line: &str) -> Option<Seen> {
    if line == "No tests found, exiting with code 0"
        || line == "No test files found, exiting with code 0"
    {
        return Some(Seen::RanNone);
    }
    if let Some((count, rest)) = line.split_once(" passing (")
        && rest.ends_with(')')
        && let Ok(count) = count.parse::<usize>()
    {
        return Some(ran_if(count > 0));
    }
    let counts = line
        .strip_prefix("Tests:")
        .or_else(|| line.strip_prefix("Tests  "))?
        .trim_start();
    counts
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| ran_if(counts.contains(" passed") || counts.contains(" failed")))
}

/// Pytest, and unittest before Python 3.12, which made it fail.
fn python(line: &str) -> Option<Seen> {
    if line.starts_with("Ran 0 tests in ") {
        return Some(Seen::RanNone);
    }
    let (counts, time) = line.rsplit_once(" in ")?;
    let seconds = time.split(' ').next()?.strip_suffix('s')?;
    seconds.parse::<f64>().ok()?;
    let mut has_run = false;
    for part in counts.split(", ") {
        let (count, what) = part.split_once(' ')?;
        count.parse::<usize>().ok()?;
        match what {
            "passed" | "failed" | "xfailed" | "xpassed" => has_run = true,
            "skipped" | "deselected" | "warning" | "warnings" => {}
            _ => return None,
        }
    }
    Some(ran_if(has_run))
}

#[cfg(test)]
mod tests {
    use super::{Lines, TestCount};

    const EMPTY: &str =
        "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 830 filtered out";
    const ONE: &str =
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 829 filtered out";

    fn has_no_test(is_chain: bool, output: &str) -> bool {
        let mut count = TestCount::new(is_chain);
        let mut lines = Lines::default();
        // As pipes give it: cut anywhere.
        for chunk in output.as_bytes().chunks(7) {
            lines.push(chunk, |seen| count.add(seen));
        }
        lines.end(|seen| count.add(seen));
        count.has_no_test()
    }

    #[test]
    fn runs_without_a_test_are_recognized() {
        let ignored = "test result: ok. 0 passed; 0 failed; 7 ignored; 0 measured";
        for output in [
            EMPTY,
            ignored,
            "\u{1b}[32mtest result: ok\u{1b}[0m. 0 passed; 0 failed; 0 ignored",
            "ok  \texample.com/x\t0.002s [no tests to run]",
            "ok  \texample.com/x\t(cached) [no tests to run]\n?   \texample.com/x/sub\t[no test files]",
            "======================= 1 skipped, 2 deselected in 0.01s =======================",
            "1 skipped, 2 deselected in 0.01s",
            "Ran 0 tests in 0.000s\n\nOK",
            "  0 passing (1ms)",
            "Tests:       1 skipped, 1 total",
            "      Tests  1 skipped (1)",
            "No tests found, exiting with code 0",
            "No test files found, exiting with code 0",
        ] {
            assert!(has_no_test(false, output), "{output}");
        }
    }

    #[test]
    fn a_test_that_ran_is_enough() {
        let several = format!("{EMPTY}\n{ONE}\n{EMPTY}");
        for output in [
            ONE,
            several.as_str(),
            "test result: ok. 0 passed; 0 failed; 0 ignored; 3 measured; 0 filtered out",
            "ok  \texample.com/x\t0.003s\n?   \texample.com/x/sub\t[no test files]",
            "ok  \texample.com/x\t(cached)",
            "1 passed, 2 deselected in 0.00s",
            "=== 1 passed, 2 warnings in 75.20s (0:01:15) ===",
            "  1 passing (2ms)",
            "Tests:       1 passed, 1 total",
            "      Tests  1 passed (1)",
        ] {
            assert!(!has_no_test(false, output), "{output}");
        }
    }

    #[test]
    fn what_is_not_a_summary_is_not_judged() {
        for output in [
            "",
            "Finished `dev` profile in 2.1s",
            "ok 1 - a TAP line",
            "3 files changed in 2s",
            "the log said test result: ok. 0 passed",
        ] {
            assert!(!has_no_test(false, output), "{output}");
        }
        // A binary with a harness of its own prints something else.
        let own = format!(
            "     Running unittests src/main.rs (target/debug/deps/a-1)\n{EMPTY}\n     \
             Running tests/own.rs (target/debug/deps/own-2)\nall 12 scenarios hold"
        );
        assert!(!has_no_test(false, &own));
    }

    #[test]
    fn each_cargo_test_of_a_chain_must_run_a_test() {
        let built = "    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.20s";
        let first_is_empty = format!("{built}\n{EMPTY}\n{built}\n{ONE}");
        assert!(has_no_test(true, &first_is_empty));
        assert!(!has_no_test(false, &first_is_empty));
        let last_is_empty = format!("{built}\n{ONE}\n{built}\n{EMPTY}");
        assert!(has_no_test(true, &last_is_empty));
        assert!(!has_no_test(true, &format!("{built}\n{built}\n{ONE}")));
    }
}
