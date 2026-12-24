use super::renderer::{MarkdownRender, RenderOptions};
use super::wrap::WrapJoin;
use crate::base::style::{Palette, Role};
use unicode_width::UnicodeWidthStr;

fn render(text: &str, color: bool) -> String {
    let options = RenderOptions::new(Palette::default(), None, false, color);
    MarkdownRender::init(options).unwrap().render(text)
}

#[test]
fn markdown_is_rendered_not_shown() {
    let plain = render(
        "# Title\nSome *italic*, **bold**, ~~gone~~ and `code`.\n- one\n- two\n1. first\n> quoted\n[PenPen](https://example.com)\n---",
        false,
    );
    let lines: Vec<&str> = plain.lines().collect();
    assert_eq!(lines[0], "Title");
    assert_eq!(lines[1], "Some italic, bold, gone and code.");
    assert_eq!(lines[2], "• one");
    assert_eq!(lines[4], "1. first");
    assert_eq!(lines[5], "│ quoted");
    assert_eq!(lines[6], "PenPen <https://example.com>");
    assert!(lines[7].starts_with("───"));
    let colored = render("Some *italic* and **bold**", true);
    assert!(colored.contains("\x1b[3mitalic\x1b[0m"), "{colored:?}");
    assert!(colored.contains("\x1b[1mbold\x1b[0m"), "{colored:?}");
}

#[test]
fn code_is_highlighted_with_the_palette_and_kept_as_is() {
    let text = "```rust\nfn main() { let x = \"s\"; } // done\n```";
    let plain = render(text, false);
    assert_eq!(
        plain.lines().nth(1),
        Some("fn main() { let x = \"s\"; } // done")
    );
    let colored = render(text, true);
    // Keyword, string and comment take the colors of the terminal.
    assert!(colored.contains("\x1b[35mfn"), "{colored:?}");
    assert!(colored.contains("\x1b[32m"), "{colored:?}");
    assert!(colored.contains("\x1b[3;90m"), "{colored:?}");
    // Inside a block, Markdown is not rendered.
    assert!(render("```\n**not bold**\n```", false).contains("**not bold**"));
}

#[test]
fn tables_are_aligned_once_complete() {
    let plain = render(
        "| Name | Role |\n|---|---|\n| coder | changes *code* |\n| researcher | web |\nAfter",
        false,
    );
    let lines: Vec<&str> = plain.lines().collect();
    assert_eq!(lines[0], "Name       │ Role        ");
    assert!(lines[1].starts_with("───────────┼─"));
    assert_eq!(lines[2], "coder      │ changes code");
    assert_eq!(lines[4], "After");
}

#[test]
fn nested_items_keep_their_indent_and_thinking_is_dim() {
    let plain = render("- top\n    - nested", false);
    assert_eq!(plain, "• top\n    • nested");
    let colored = render("<think>\nhmm\n</think>\nDone", true);
    assert!(colored.contains("\x1b[3;90mhmm"), "{colored:?}");
}

fn render_wrapped(text: &str, width: &str, wrap_code: bool) -> String {
    let options = RenderOptions::new(Palette::default(), Some(width.into()), wrap_code, false);
    MarkdownRender::init(options).unwrap().render(text)
}

#[test]
fn long_lines_wrap_under_their_text() {
    let text = "- an item with quite a few words that cannot fit on one line\n> a quote with quite a few words in it too";
    let lines: Vec<String> = render_wrapped(text, "24", false)
        .lines()
        .map(String::from)
        .collect();
    assert!(lines.iter().all(|v| v.width() <= 24), "{lines:#?}");
    assert!(lines[0].starts_with("• an item"), "{lines:#?}");
    assert!(
        lines[1].starts_with("  ") && !lines[1].starts_with("   "),
        "{lines:#?}"
    );
    let quote = lines
        .iter()
        .position(|v| v.starts_with("│ a quote"))
        .unwrap();
    assert!(lines[quote + 1].starts_with("│ "), "{lines:#?}");
    // A word longer than the line is cut, rather than overflowing.
    let long = render_wrapped(&"x".repeat(50), "20", false);
    assert!(long.lines().all(|v| v.width() <= 20), "{long}");
}

#[test]
fn code_keeps_its_lines_unless_asked() {
    let text = format!("```\n{}\n```", "let value = 1; ".repeat(5));
    assert!(
        render_wrapped(&text, "20", false)
            .lines()
            .any(|v| v.width() > 20)
    );
    assert!(
        render_wrapped(&text, "20", true)
            .lines()
            .all(|v| v.width() <= 20)
    );
}

#[test]
fn a_wide_table_narrows_and_wraps_its_cells() {
    let text = "| Agent | What it does |\n|---|---|\n| coder | Changes the code of the current project, and checks the change |\n| researcher | Searches the web |";
    let out = render_wrapped(text, "40", false);
    assert!(out.lines().all(|v| v.width() <= 40), "{out}");
    assert!(out.lines().count() > 4, "the long cell wraps: {out}");
    assert!(out.contains("researcher"), "{out}");
}

#[test]
fn styled_rendering_exposes_structured_lines_with_roles() {
    let options = RenderOptions::new(Palette::default(), None, false, true);
    let mut renderer = MarkdownRender::init(options).unwrap();
    let lines = renderer.render_styled("# Title\n\nSome `code` and **bold**");
    assert_eq!(lines.len(), 3);
    assert!(
        lines[0]
            .spans
            .iter()
            .any(|s| s.style.role == Some(Role::Heading))
    );
    assert!(
        lines[2]
            .spans
            .iter()
            .any(|s| s.style.role == Some(Role::InlineCode))
    );
    assert!(lines[2].spans.iter().any(|s| s.style.bold));
}

#[test]
fn styled_wrapped_tracks_joins_blockquote_gutters_and_rules() {
    let options = RenderOptions::new(Palette::default(), Some("18".into()), false, true);
    let mut renderer = MarkdownRender::init(options).unwrap();
    let text = "> quoted sentence that wraps\n---\n- bullet item that wraps\nhttps://example.com/verylongpath";
    let lines = renderer.render_styled_wrapped(text);

    // Blockquote lines skip `"│ "` and join with Space.
    let quote_lines: Vec<_> = lines
        .iter()
        .filter(|l| l.line.plain_text().starts_with("│ "))
        .collect();
    assert!(quote_lines.len() >= 2, "{quote_lines:?}");
    assert_eq!(quote_lines[0].content_start, 2);
    assert_eq!(quote_lines[0].wrap_join, WrapJoin::Newline);
    assert_eq!(quote_lines[1].content_start, 2);
    assert_eq!(quote_lines[1].wrap_join, WrapJoin::Space);

    // Horizontal rule is marked chrome_only.
    assert!(
        lines
            .iter()
            .any(|l| l.chrome_only && l.line.plain_text().contains('─'))
    );

    // Bullet continuation skips hanging indent (`2`) and joins with Space.
    let bullet_idx = lines
        .iter()
        .position(|l| l.line.plain_text().starts_with("• "))
        .unwrap();
    assert_eq!(lines[bullet_idx].content_start, 0);
    assert_eq!(lines[bullet_idx + 1].content_start, 2);
    assert_eq!(lines[bullet_idx + 1].wrap_join, WrapJoin::Space);

    // Hard-wrapped URL continuation joins directly with no space.
    let url_idx = lines
        .iter()
        .position(|l| l.line.plain_text().starts_with("https://"))
        .unwrap();
    assert_eq!(lines[url_idx + 1].wrap_join, WrapJoin::Direct);
}
