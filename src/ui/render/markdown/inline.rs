use crate::base::style::{Line, Role, Span, Style};

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthStr;

pub(super) fn dim(text: &str) -> Line {
    Line::new(vec![Span::new(text, Style::role(Role::Dim))])
}

pub(super) fn is_rule(line: &str) -> bool {
    let line: String = line.chars().filter(|v| !v.is_whitespace()).collect();
    line.len() >= 3
        && ["-", "*", "_"]
            .iter()
            .any(|v| line.chars().all(|c| c.to_string() == *v))
}

/// The spans of one line of Markdown, with its marker: a heading, an item, a quote.
pub(super) fn inline(text: &str) -> Vec<Span> {
    let mut spans = vec![];
    let (mut bold, mut italic, mut strike, mut heading, mut quote) = (0, 0, 0, None, false);
    let mut links: Vec<String> = vec![];
    let mut ordered: Option<u64> = None;
    let options = Options::ENABLE_STRIKETHROUGH;
    let style =
        |bold: i32, italic: i32, strike: i32, heading: Option<u8>, quote: bool, link: bool| {
            let role = match (heading, link, quote) {
                (Some(_), _, _) => Some(Role::Heading),
                (_, true, _) => Some(Role::Link),
                (_, _, true) => Some(Role::Quote),
                _ => None,
            };
            Style {
                role,
                bold: bold > 0 || heading.is_some(),
                italic: italic > 0 || quote,
                underline: link || heading == Some(1),
                strike: strike > 0,
                ..Style::default()
            }
        };
    let mut link_text = String::new();
    for event in Parser::new_ext(text, options) {
        let current = style(bold, italic, strike, heading, quote, !links.is_empty());
        match event {
            Event::Start(Tag::Heading { level, .. }) => heading = Some(level as u8),
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic -= 1,
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold -= 1,
            Event::Start(Tag::Strikethrough) => strike += 1,
            Event::End(TagEnd::Strikethrough) => strike -= 1,
            Event::Start(Tag::BlockQuote(_)) => {
                spans.push(Span::new("│ ", Style::role(Role::Dim)));
                quote = true;
            }
            Event::Start(Tag::List(start)) => ordered = start,
            Event::Start(Tag::Item) => {
                let marker = match ordered.as_mut() {
                    Some(n) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    None => "• ".to_string(),
                };
                spans.push(Span::new(marker, Style::role(Role::ListMarker)));
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                links.push(dest_url.to_string());
                link_text.clear();
            }
            Event::End(TagEnd::Link) => {
                let url = links.pop().unwrap_or_default();
                if !url.is_empty() && url != link_text && !url.starts_with('#') {
                    spans.push(Span::new(format!(" <{url}>"), Style::role(Role::Dim)));
                }
            }
            Event::Text(text) => {
                link_text.push_str(&text);
                spans.push(Span::new(text.to_string(), current));
            }
            Event::Code(code) => {
                spans.push(Span::new(code.to_string(), Style::role(Role::InlineCode)))
            }
            Event::SoftBreak | Event::HardBreak => spans.push(Span::plain(" ")),
            Event::Html(text) | Event::InlineHtml(text) => {
                spans.push(Span::new(text.to_string(), current))
            }
            Event::Rule => spans.push(Span::new("─".repeat(40), Style::role(Role::Dim))),
            _ => {}
        }
    }
    if spans.is_empty() && !text.trim().is_empty() {
        spans.push(Span::plain(text));
    }
    spans
}

/// Display width of any leading blockquote prefix(es) (`"│ "`, plus leading indent) on `line`.
pub(super) fn blockquote_prefix_width(line: &Line) -> usize {
    let mut width = 0usize;
    let mut found = false;
    for span in line.spans.iter().filter(|v| !v.text.is_empty()) {
        if span.text.trim().is_empty() {
            width += span.text.width();
            continue;
        }
        if span.text == "│ " && span.style == Style::role(Role::Dim) {
            width += span.text.width();
            found = true;
            continue;
        }
        break;
    }
    if found { width } else { 0 }
}

pub(super) fn is_decorative_rule(line: &Line) -> bool {
    line.spans.len() == 1
        && line.spans[0].style == Style::role(Role::Dim)
        && !line.spans[0].text.is_empty()
        && line.spans[0].text.chars().all(|c| c == '─')
}
