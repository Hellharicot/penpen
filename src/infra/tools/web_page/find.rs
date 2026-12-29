//! `find`: the lines of a page that match, as `rg -n -S -C` shows them.
use super::request::PageRequest;

use anyhow::{Result, anyhow, bail};
use fancy_regex::{Regex, RegexBuilder};
use serde_json::{Value, json};

use std::fmt::Write;
use std::time::{Duration, Instant};

const MAX_SEARCH: Duration = Duration::from_secs(2);
/// Minified pages are one line.
const MAX_LINE_CHARS: usize = 300;
const CHARS_BEFORE_MATCH: usize = 100;
/// A pattern with lookaround can take the square of what it searches, and cannot be stopped
/// inside: longer lines are searched by windows, which overlap.
const WINDOW_BYTES: usize = 10_000;
const OVERLAP_BYTES: usize = 1000;
const MAX_BACKTRACKS: usize = 100_000;
const MAX_PATTERN_CHARS: usize = 500;

struct Match {
    /// From 0.
    line: usize,
    /// In the line, in bytes.
    at: usize,
}

pub(super) fn find_in_page(
    url: &str,
    text: &str,
    asked: &PageRequest,
    pattern: &str,
    limit: usize,
) -> Result<Value> {
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        bail!("`find` is over {MAX_PATTERN_CHARS} characters: search for a few words");
    }
    let regex = build_regex(pattern)?;
    let lines: Vec<&str> = text.lines().collect();
    let from = match asked.line {
        Some(line) => line - 1,
        None => text
            .chars()
            .take(asked.offset)
            .filter(|c| *c == '\n')
            .count(),
    }
    .min(lines.len());
    let to = asked.lines.map_or(lines.len(), |count| {
        from.saturating_add(count).min(lines.len())
    });
    let total = lines.len();
    if from == total {
        let note = format!("The page only has {total} lines: there is nothing to search after");
        return Ok(json!({"url": url, "content": "", "matches": 0, "note": note}));
    }
    let matches = search(&regex, &lines, from, to)?;
    if matches.is_empty() {
        let note = format!(
            "No line matches in lines {}-{to} of {total} ({} characters). Try fewer or other words",
            from + 1,
            text.chars().count()
        );
        return Ok(json!({"url": url, "content": "", "matches": 0, "note": note}));
    }
    let (content, shown) = show_matches(text, &lines, &matches, asked.context, limit);
    let mut output = json!({"url": url, "content": content, "matches": matches.len()});
    output["note"] = match matches.get(shown) {
        Some(next) => format!(
            "{shown} of {} matching lines shown, of {total} lines. For the others: the same \
             `find` with `line` {}, or a narrower one. To read around one: `line` and `lines`",
            matches.len(),
            next.line + 1
        ),
        None => format!("{total} lines. To read around a match: `line` and `lines`"),
    }
    .into();
    Ok(output)
}

/// Without an uppercase letter, any case matches.
fn build_regex(pattern: &str) -> Result<Regex> {
    let mut chars = pattern.chars();
    let mut has_uppercase = false;
    while let Some(c) = chars.next() {
        match c {
            // `\S` and `\B` are no uppercase letters.
            '\\' => {
                chars.next();
            }
            _ => has_uppercase |= c.is_uppercase(),
        }
    }
    RegexBuilder::new(pattern)
        .case_insensitive(!has_uppercase)
        .backtrack_limit(MAX_BACKTRACKS)
        .build()
        .map_err(|err| {
            anyhow!(
                "`find` is not a valid regular expression ({err}). To search for ( ) [ ] {{ }} . \
                 * + ? | ^ $ as they are, put \\ before each"
            )
        })
}

fn search(regex: &Regex, lines: &[&str], from: usize, to: usize) -> Result<Vec<Match>> {
    let start = Instant::now();
    let mut matches = vec![];
    for (line, text) in lines.iter().enumerate().take(to).skip(from) {
        let found = find_in_line(regex, text, start)
            .map_err(|err| anyhow!("`find` stopped at line {}: {err}", line + 1))?;
        if let Some(at) = found {
            matches.push(Match { line, at });
        }
    }
    Ok(matches)
}

fn find_in_line(regex: &Regex, line: &str, start: Instant) -> Result<Option<usize>> {
    let mut from = 0;
    loop {
        if start.elapsed() > MAX_SEARCH {
            bail!("it takes too long on this page, use a simpler pattern");
        }
        let end = line.floor_char_boundary(from + WINDOW_BYTES);
        let found = regex
            .find(&line[from..end])
            .map_err(|err| anyhow!("the pattern is too complex ({err}), use a simpler one"))?;
        if let Some(found) = found {
            return Ok(Some(from + found.start()));
        }
        if end == line.len() {
            return Ok(None);
        }
        from = line.floor_char_boundary(end - OVERLAP_BYTES);
    }
}

/// Returns how many matches fit in `limit` too. One always does.
fn show_matches(
    text: &str,
    lines: &[&str],
    matches: &[Match],
    context: usize,
    limit: usize,
) -> (String, usize) {
    let starts = line_offsets(text);
    let mut content = String::new();
    let mut used = 0;
    let mut next_line = 0;
    let mut shown = 0;
    for (index, found) in matches.iter().enumerate() {
        let first = found.line.saturating_sub(context).max(next_line);
        let last_wanted = found.line.saturating_add(context).min(lines.len() - 1);
        // What follows is left to the next match, which is shown as one.
        let last = matches
            .get(index + 1)
            .map_or(last_wanted, |next| {
                last_wanted.min(next.line.saturating_sub(1))
            })
            .max(found.line);
        let mut block = String::new();
        if !content.is_empty() && first > next_line {
            block.push_str("--\n");
        }
        for (line, text) in lines.iter().enumerate().take(last + 1).skip(first) {
            let (sign, at) = match line == found.line {
                true => (':', found.at),
                false => ('-', 0),
            };
            let _ = writeln!(block, "{}{sign}{}", line + 1, clip(text, at, starts[line]));
        }
        let size = block.chars().count();
        if used + size > limit {
            if shown == 0 {
                // Without its context, as it is what was asked.
                let alone = format!(
                    "{}:{}",
                    found.line + 1,
                    clip(lines[found.line], found.at, starts[found.line])
                );
                content = alone.chars().take(limit).collect();
                shown = 1;
            }
            break;
        }
        used += size;
        content.push_str(&block);
        next_line = last + 1;
        shown += 1;
    }
    (content, shown)
}

/// Where each line starts, in characters, as `offset` counts.
fn line_offsets(text: &str) -> Vec<usize> {
    let lines = text.split_inclusive('\n');
    let starts = lines.scan(0, |next, line| {
        let this = *next;
        *next += line.chars().count();
        Some(this)
    });
    starts.collect()
}

/// A long line around what matched in it, with the `offset` to read on from there.
fn clip(line: &str, at: usize, line_offset: usize) -> String {
    let count = line.chars().count();
    if count <= MAX_LINE_CHARS {
        return line.to_string();
    }
    let matched = line[..at].chars().count();
    let start = matched
        .saturating_sub(CHARS_BEFORE_MATCH)
        .min(count - MAX_LINE_CHARS);
    let part: String = line.chars().skip(start).take(MAX_LINE_CHARS).collect();
    format!("[long line, `offset` {}] {part}…", line_offset + start)
}

#[cfg(test)]
mod tests {
    use super::super::request::PageRequest;
    use super::super::show::show_page;

    use serde_json::{Value, json};

    fn find(text: &str, arguments: Value) -> anyhow::Result<Value> {
        let asked = PageRequest::read(&arguments)?;
        show_page("u", text, &asked, 12_000)
    }

    fn content_of(text: &str, arguments: Value) -> String {
        let read = find(text, arguments).unwrap();
        read["content"].as_str().unwrap().to_string()
    }

    #[test]
    fn matches_come_with_their_context_like_rg() {
        let text = "a\nb\nyank here\nd\ne\nf\ng\nh\nYank again\nyank last\nk";
        let found = find(text, json!({"find": "yank", "context": 1})).unwrap();
        assert_eq!(found["matches"], 3);
        assert_eq!(
            found["content"],
            "2-b\n3:yank here\n4-d\n--\n8-h\n9:Yank again\n10:yank last\n11-k\n"
        );
        let exact = find(text, json!({"find": "Yank", "context": 0})).unwrap();
        assert_eq!(exact["content"], "9:Yank again\n");
        let class = find(text, json!({"find": "\\Sank", "context": 0})).unwrap();
        assert_eq!(class["matches"], 3, "a class keeps any case");
    }

    #[test]
    fn what_does_not_fit_is_reached_from_the_next_line() {
        let text: String = (1..=200).map(|n| format!("match {n}\n")).collect();
        let mut seen = vec![];
        let mut line = 1;
        loop {
            let found = find(&text, json!({"find": "match", "limit": 500, "line": line})).unwrap();
            let content = found["content"].as_str().unwrap();
            assert!(content.chars().count() <= 500);
            let numbers = content.lines().filter_map(|v| v.split_once(':'));
            seen.extend(numbers.map(|(n, _)| n.parse::<usize>().unwrap()));
            let note = found["note"].as_str().unwrap();
            let Some((_, next)) = note.split_once("with `line` ") else {
                break;
            };
            line = next.split(',').next().unwrap().parse().unwrap();
        }
        assert_eq!(seen, (1..=200).collect::<Vec<_>>());
    }

    #[test]
    fn a_range_a_long_line_and_no_match_are_handled() {
        let text = "hit\nno\nhit\nno\nhit";
        let ranged = find(
            text,
            json!({"find": "hit", "line": 2, "lines": 2, "context": 0}),
        );
        assert_eq!(ranged.unwrap()["content"], "3:hit\n");
        let minified = format!("{}needle{}", "é".repeat(5000), "x".repeat(5000));
        let clipped = find(&minified, json!({"find": "needle"})).unwrap();
        let content = clipped["content"].as_str().unwrap();
        assert!(content.contains("needle") && content.chars().count() < 350);
        let (_, offset) = content.split_once("`offset` ").unwrap();
        let offset = offset.split(']').next().unwrap();
        let around = content_of(&minified, json!({"offset": offset, "limit": 200}));
        assert!(around.contains("needle"), "{around}");
        for at in [8990, 9995, 19_000, 50_000] {
            let long = format!("{}needle", "é".repeat(at));
            assert_eq!(
                find(&long, json!({"find": "needle"})).unwrap()["matches"],
                1,
                "{at}"
            );
        }
        let none = find(text, json!({"find": "absent"})).unwrap();
        assert_eq!(none["matches"], 0);
        assert!(find(text, json!({"find": "("})).is_err());
    }
}
