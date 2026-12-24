//! Markdown rendered into styled lines: headings, emphasis, strong, strikethrough, inline
//! code, links, lists, quotes, rules, tables, and code blocks highlighted in their language.
//!
//! It goes line by line, so that a reply can be shown as it arrives: each complete line is
//! rendered once. Only a table waits for its last row, as its columns depend on all of them.

mod highlight;
mod inline;
mod renderer;
mod table;
#[cfg(test)]
mod tests;
mod wrap;

pub use highlight::highlight_code_lines;
pub use renderer::{MarkdownRender, RenderOptions};
pub use wrap::WrapJoin;
