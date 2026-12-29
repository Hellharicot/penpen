//! A part of a page, by characters or by lines.
use super::request::PageRequest;

use serde_json::{Value, json};

pub(super) fn read_part(url: &str, text: &str, asked: &PageRequest, limit: usize) -> Value {
    let total = text.chars().count();
    let total_lines = text.lines().count();
    if let Some(line) = asked.line.filter(|v| *v > total_lines) {
        let note = format!("The page only has {total_lines} lines, and `line` is {line}");
        return json!({"url": url, "content": "", "note": note});
    }
    if asked.line.is_none() && asked.offset >= total {
        let note = format!("The page only has {total} characters");
        return json!({"url": url, "content": "", "note": note});
    }
    let start = match asked.line {
        Some(line) => line_start(text, line),
        None => byte_at(text, asked.offset),
    };
    let wanted = match asked.lines {
        Some(count) => first_lines(&text[start..], count),
        None => &text[start..],
    };
    let mut part = &wanted[..byte_at(wanted, limit)];
    let is_cut = part.len() < wanted.len();
    // At the end of a line, unless that leaves out most of what was asked.
    if is_cut
        && let Some(end) = part.rfind('\n')
        && end * 2 > part.len()
    {
        part = &part[..=end];
    }
    let end = start + part.len();
    let first = text[..start].matches('\n').count() + 1;
    let last = first
        + part
            .strip_suffix('\n')
            .unwrap_or(part)
            .matches('\n')
            .count();
    let mut output = json!({
        "url": url,
        "content": part,
        "lines": format!("{first}-{last} of {total_lines}"),
    });
    if end < text.len() && !is_cut && asked.lines.is_some() {
        // All that was asked.
        output["note"] = format!("To go on: `line` {}", last + 1).into();
    } else if end < text.len() {
        let at = text[..end].chars().count();
        output["note"] = format!(
            "Cut at {at} of {total} characters. To go on: `offset` {at}. To go straight to what \
             you need: `find`"
        )
        .into();
    }
    output
}

fn line_start(text: &str, line: usize) -> usize {
    text.split_inclusive('\n')
        .take(line - 1)
        .map(str::len)
        .sum()
}

fn first_lines(text: &str, count: usize) -> &str {
    let end: usize = text.split_inclusive('\n').take(count).map(str::len).sum();
    &text[..end]
}

fn byte_at(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(at, _)| at)
}

#[cfg(test)]
mod tests {
    use super::super::request::PageRequest;
    use super::super::show::show_page;

    use serde_json::{Value, json};

    fn read(text: &str, arguments: Value) -> Value {
        let asked = PageRequest::read(&arguments).unwrap();
        show_page("u", text, &asked, 12_000).unwrap()
    }

    #[test]
    fn a_long_page_is_read_in_parts() {
        let first = read("ééééé", json!({"limit": 3}));
        assert_eq!(first["content"], "ééé");
        assert!(first["note"].as_str().unwrap().contains("`offset` 3"));
        assert_eq!(
            read("ééééé", json!({"offset": 3, "limit": 3})),
            json!({"url": "u", "content": "éé", "lines": "1-1 of 1"})
        );
        let past = read("ab", json!({"offset": 5}));
        assert!(past["note"].as_str().unwrap().contains("only has 2"));
        let empty = read("", json!({}));
        assert!(empty["note"].as_str().unwrap().contains("JavaScript"));
    }

    #[test]
    fn a_range_of_lines_is_read_like_sed() {
        let text = "one\ntwo\nthree\nfour\nfive";
        let middle = read(text, json!({"line": 2, "lines": 2}));
        assert_eq!(middle["content"], "two\nthree\n");
        assert_eq!(middle["lines"], "2-3 of 5");
        assert_eq!(middle["note"], "To go on: `line` 4");
        let last = read(text, json!({"line": 5, "lines": 9}));
        assert_eq!(last["content"], "five");
        assert!(last["note"].is_null());
        let past = read(text, json!({"line": 6}));
        assert!(past["note"].as_str().unwrap().contains("only has 5 lines"));
    }

    #[test]
    fn parts_end_with_their_lines_and_join_back() {
        let text: String = (0..400).map(|n| format!("line {n} é 😀\n")).collect();
        let text = text.trim_end();
        let (mut offset, mut joined) = (0, String::new());
        loop {
            let part = read(text, json!({"offset": offset, "limit": 333}));
            let content = part["content"].as_str().unwrap();
            assert!(content.chars().count() <= 333);
            joined += content;
            if part["note"].is_null() {
                break;
            }
            assert!(content.ends_with('\n'), "{content}");
            offset += content.chars().count();
        }
        assert_eq!(joined, text);
    }
}
