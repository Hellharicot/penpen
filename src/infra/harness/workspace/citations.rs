//! The code that a text cites, as `path:start-end`: to find it again once the code changed.
//! Lines are known by what they held, so that moved ones are found without Git, in a dirty
//! tree as after a squash. Only hashes are kept.
use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Component, Path};
use std::sync::LazyLock;

/// Larger files are not sources.
const MAX_FILE_BYTES: u64 = 2_000_000;
const CHANGED: &str = " (changed since)";

/// A path, and the line numbers right after it.
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?<![\w./+@-])((?:\./)?[\w@+][\w.+@/-]*)(?::(\d+(?:[-–]\d+)?(?:, ?\d+[-–]\d+|,\d+)*))?",
    )
    .unwrap()
});
/// `lines 3-9 and 12`, which follows a path.
static LINES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^([ `()\[\]:,*—]*(?:at |on )?lines? )(\d+(?:[-–]\d+)?(?:(?:, ?| and )\d+[-–]\d+)*)",
    )
    .unwrap()
});
/// A symbol between backticks, by its last part.
static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`(?:\w+(?:::|\.))*([^\W\d]\w{2,})(?:\([^`]*\))?`").unwrap());
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());
static SPAN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)(?:[-–](\d+))?").unwrap());

/// What the cited code held when the text was written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Anchors {
    files: BTreeMap<String, FileAnchor>,
}

impl Anchors {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Nobody knows what the lines of `file` held: they are then never found again.
    pub fn distrust(&mut self, file: &str) {
        let Some(anchor) = self.files.get_mut(file) else {
            return;
        };
        // As good as the hash of no text.
        anchor.hash = 0;
        for span in &mut anchor.spans {
            (span.first, span.hash) = (0, 0);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct FileAnchor {
    hash: u64,
    spans: Vec<SpanAnchor>,
}

/// Lines, by what they held.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpanAnchor {
    start: usize,
    end: usize,
    /// Of its first line, to find the candidates quickly.
    first: u64,
    hash: u64,
}

impl FileAnchor {
    fn span(&self, span: &Span) -> Option<&SpanAnchor> {
        let is_cited = |v: &&SpanAnchor| v.start == span.start && v.end == span.end;
        self.spans.iter().find(is_cited)
    }

    fn keep(&mut self, span: &Span, lines: &[u64]) {
        if self.span(span).is_none() {
            self.spans.extend(anchor_span(span, lines));
        }
    }
}

fn anchor_span(span: &Span, lines: &[u64]) -> Option<SpanAnchor> {
    let Span { start, end, .. } = *span;
    if start == 0 || start > end || end > lines.len() {
        return None;
    }
    Some(SpanAnchor {
        start,
        end,
        first: lines[start - 1],
        hash: hash_all(&lines[start - 1..end]),
    })
}

struct Span {
    start: usize,
    end: usize,
    /// Of its numbers, in the line that cites it.
    at: Range<usize>,
}

struct Cite {
    file: String,
    spans: Vec<Span>,
}

/// Code that a line cites.
pub struct CitedCode {
    pub file: String,
    pub span: SpanAnchor,
    /// Those of the line that this code does hold.
    pub names: Vec<String>,
}

struct Source {
    text: Vec<String>,
    hashes: Vec<u64>,
}

/// The files of a project as they are now, each read once.
pub struct Code<'a> {
    project: &'a Path,
    files: BTreeMap<String, Option<Source>>,
}

impl<'a> Code<'a> {
    pub fn new(project: &'a Path) -> Self {
        Self {
            project,
            files: BTreeMap::new(),
        }
    }

    pub fn exists(&mut self, file: &str) -> bool {
        self.source(file).is_some()
    }

    pub fn file_hash(&mut self, file: &str) -> Option<u64> {
        self.lines(file).map(hash_all)
    }

    /// Only what the code itself confirms, whatever the line says of it.
    pub fn cited_code(&mut self, line: &str) -> Vec<CitedCode> {
        let named: Vec<&str> = NAME
            .captures_iter(line)
            .flatten()
            .filter_map(|found| Some(found.get(1)?.as_str()))
            .collect();
        let mut found = vec![];
        for cite in cites(line) {
            let Some(source) = self.source(&cite.file) else {
                continue;
            };
            for span in &cite.spans {
                found.extend(source.cited(&cite.file, span, &named));
            }
        }
        found
    }

    /// Its lines now, if they are as they were.
    pub fn locate(&mut self, file: &str, was: &SpanAnchor) -> Option<(usize, usize)> {
        let start = find_again(was, self.lines(file)?)?;
        Some((start, start + was.end - was.start))
    }

    pub fn anchor(&mut self, file: &str, start: usize, end: usize) -> Option<SpanAnchor> {
        let span = Span {
            start,
            end,
            at: 0..0,
        };
        anchor_span(&span, self.lines(file)?)
    }

    /// Whether all that was cited in `file` is still in it. `None` when no lines were.
    pub fn still_holds(&mut self, anchors: &Anchors, file: &str) -> Option<bool> {
        let spans = &anchors
            .files
            .get(file)
            .filter(|v| !v.spans.is_empty())?
            .spans;
        Some(spans.iter().all(|v| self.locate(file, v).is_some()))
    }

    /// What the code between these lines starts with.
    pub fn first_text(&mut self, file: &str, start: usize, end: usize) -> &str {
        let lines = self.source(file).and_then(|v| v.text.get(start - 1..end));
        let mut lines = lines.into_iter().flatten().map(|line| line.trim());
        lines.find(|line| !line.is_empty()).unwrap_or_default()
    }

    pub fn anchors(&mut self, text: &str) -> Anchors {
        let mut anchors = Anchors::default();
        for cite in text.lines().flat_map(cites) {
            let Some(lines) = self.lines(&cite.file) else {
                continue;
            };
            let anchor = anchors.files.entry(cite.file).or_default();
            anchor.hash = hash_all(lines);
            for span in &cite.spans {
                anchor.keep(span, lines);
            }
        }
        anchors
    }

    /// Whether all the files that were cited are as they were.
    pub fn is_unchanged(&mut self, anchors: &Anchors) -> bool {
        let mut files = anchors.files.iter();
        files.all(|(file, anchor)| self.file_hash(file) == Some(anchor.hash))
    }

    /// `line` with the numbers of the code that moved, and a mark on what changed.
    pub fn refresh(&mut self, anchors: &Anchors, line: &str) -> String {
        let mut text = line.to_string();
        let mut edits = vec![];
        for cite in cites(line) {
            let Some(anchor) = anchors.files.get(&cite.file) else {
                continue;
            };
            let lines = self.lines(&cite.file).unwrap_or_default();
            if !lines.is_empty() && anchor.hash == hash_all(lines) {
                continue;
            }
            let cited = cite.spans.into_iter();
            let cited = cited.filter_map(|span| anchor.span(&span).map(|was| (was, span.at)));
            edits.extend(cited.filter_map(|(was, at)| update_span(was, at, lines)));
        }
        edits.sort_by_key(|(at, _)| std::cmp::Reverse(at.start));
        for (at, new) in edits {
            text.replace_range(at, &new);
        }
        text
    }

    fn lines(&mut self, file: &str) -> Option<&[u64]> {
        self.source(file).map(|source| source.hashes.as_slice())
    }

    fn source(&mut self, file: &str) -> Option<&Source> {
        if !self.files.contains_key(file) {
            let source = read_source(self.project, file);
            self.files.insert(file.to_string(), source);
        }
        self.files.get(file)?.as_ref()
    }
}

impl Source {
    fn cited(&self, file: &str, span: &Span, named: &[&str]) -> Option<CitedCode> {
        let anchor = anchor_span(span, &self.hashes)?;
        let lines = &self.text[span.start - 1..span.end];
        let words = lines.iter().flat_map(|line| WORD.find_iter(line).flatten());
        let words: BTreeSet<&str> = words.map(|word| word.as_str()).collect();
        let mut names: Vec<String> = vec![];
        for name in named.iter().filter(|name| words.contains(**name)) {
            if !names.iter().any(|v| v == name) {
                names.push((*name).to_string());
            }
        }
        Some(CitedCode {
            file: file.to_string(),
            span: anchor,
            names,
        })
    }
}

/// What to write in place of the numbers, when they are no longer right.
fn update_span(
    was: &SpanAnchor,
    at: Range<usize>,
    lines: &[u64],
) -> Option<(Range<usize>, String)> {
    let Some(start) = find_again(was, lines) else {
        return Some((at.end..at.end, CHANGED.to_string()));
    };
    let now = match was.end - was.start {
        _ if start == was.start => return None,
        0 => start.to_string(),
        more => format!("{start}-{}", start + more),
    };
    Some((at, now))
}

/// `None` when the lines changed, or could be in several places.
fn find_again(was: &SpanAnchor, lines: &[u64]) -> Option<usize> {
    let size = was.end - was.start + 1;
    let mut found = lines
        .windows(size)
        .enumerate()
        .filter(|(_, window)| window[0] == was.first && hash_all(window) == was.hash);
    let (at, _) = found.next()?;
    found.next().is_none().then_some(at + 1)
}

/// Every file path cited on `line`, even when the file is missing or its span is incomplete.
pub fn cited_files(line: &str) -> Vec<String> {
    cites(line).into_iter().map(|c| c.file).collect()
}

fn cites(line: &str) -> Vec<Cite> {
    let mut cites = vec![];
    for found in PATH.captures_iter(line).flatten() {
        let Some(path) = found.get(1) else {
            continue;
        };
        let file = path.as_str().trim_start_matches("./").trim_end_matches('.');
        // Words are no files, unless numbers follow them.
        if found.get(2).is_none() && !file.contains(['.', '/']) {
            continue;
        }
        let numbers = found.get(2).map(|v| v.range()).or_else(|| {
            let after = &line[path.end()..];
            let numbers = LINES.captures(after).ok()??.get(2)?.range();
            Some(path.end() + numbers.start..path.end() + numbers.end)
        });
        cites.push(Cite {
            file: file.to_string(),
            spans: numbers.map_or_else(Vec::new, |at| spans(line, at)),
        });
    }
    cites
}

fn spans(line: &str, numbers: Range<usize>) -> Vec<Span> {
    let offset = numbers.start;
    let found = SPAN.captures_iter(&line[numbers]).flatten();
    found
        .filter_map(|span| {
            let all = span.get(0)?;
            let start: usize = span.get(1)?.as_str().parse().ok()?;
            let end = span.get(2).and_then(|v| v.as_str().parse().ok());
            Some(Span {
                start,
                end: end.unwrap_or(start),
                at: offset + all.start()..offset + all.end(),
            })
        })
        .collect()
}

/// Texts of agents name them: nothing outside of the project or in a dotfolder is read.
fn read_source(project: &Path, file: &str) -> Option<Source> {
    let is_inside = Path::new(file).components().all(|part| match part {
        Component::Normal(name) => !name.to_string_lossy().starts_with('.'),
        _ => false,
    });
    if !is_inside {
        return None;
    }
    let path = project.join(file);
    let about = std::fs::metadata(&path).ok()?;
    if !about.is_file() || about.len() > MAX_FILE_BYTES {
        return None;
    }
    // A link can lead out.
    let path = path.canonicalize().ok()?;
    let hidden_or_outside = match path.strip_prefix(project.canonicalize().ok()?) {
        Ok(inside) => inside
            .components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with('.')),
        Err(_) => true,
    };
    if hidden_or_outside {
        return None;
    }
    let all = String::from_utf8_lossy(&std::fs::read(path).ok()?).into_owned();
    let text: Vec<String> = all
        .lines()
        .map(|line| line.trim_end().to_string())
        .collect();
    let hashes = text.iter().map(|line| fnv(line.bytes())).collect();
    Some(Source { text, hashes })
}

fn hash_all(lines: &[u64]) -> u64 {
    fnv(lines.iter().flat_map(|line| line.to_le_bytes()))
}

/// FNV-1a: it is saved, so it must stay the same from one release to the next.
fn fnv(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::Code;
    use std::fs;

    #[test]
    fn cited_code_is_found_where_it_moved_and_marked_where_it_changed() {
        let dir = std::env::temp_dir().join(format!("penpen-cites-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/a.rs"), "one\ntwo\nthree\n}\nfive\n}\n").unwrap();
        let cases = [
            ("`src/a.rs:2-3` does it", "`src/a.rs:3-4` does it"),
            ("./src/a.rs:1, then more", "./src/a.rs:2, then more"),
            ("`src/a.rs` (lines 2–3).", "`src/a.rs` (lines 3-4)."),
            ("src/a.rs:1,2-3", "src/a.rs:2,3-4"),
            (
                "`src/a.rs:5` is last",
                "`src/a.rs:5 (changed since)` is last",
            ),
            // In several places: not guessed.
            ("src/a.rs:4", "src/a.rs:4 (changed since)"),
            ("src/a.rs:90 is no line", "src/a.rs:90 is no line"),
            ("3 tests, e.g. lines 2-3", "3 tests, e.g. lines 2-3"),
        ];
        let text: Vec<&str> = cases.iter().map(|(line, _)| *line).collect();
        let anchors = Code::new(&dir).anchors(&text.join("\n"));
        let mut unchanged = Code::new(&dir);
        assert!(unchanged.is_unchanged(&anchors));
        for (line, _) in cases {
            assert_eq!(unchanged.refresh(&anchors, line), line);
        }
        fs::write(dir.join("src/a.rs"), "zero\none\ntwo\nthree\n}\nFIVE\n}\n").unwrap();
        let mut code = Code::new(&dir);
        assert!(!code.is_unchanged(&anchors));
        for (line, expected) in cases {
            assert_eq!(code.refresh(&anchors, line), expected, "{line}");
        }
        fs::create_dir_all(dir.join(".hidden")).unwrap();
        fs::write(dir.join(".hidden/key"), "secret\n").unwrap();
        let outside = "../secret.rs:1 /etc/passwd:1 .hidden/key:1 https://x.org/a.rs:1";
        assert!(Code::new(&dir).cited_code(outside).is_empty());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join(".hidden/key"), dir.join("link.txt")).unwrap();
            assert!(Code::new(&dir).cited_code("link.txt:1").is_empty());
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
