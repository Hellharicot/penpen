//! The code that `PenTrace` chose for `PenDev`, which then starts from it instead of looking
//! for it. `PenTrace` names symbols, or lines where no language server can help, and never
//! copies code: the harness finds the lines, and gives them as they are when the task starts.
use crate::base::AbortSignal;
use crate::domain::config::settings::Settings;
use crate::infra::harness::board::run::CodeSpan;
use crate::infra::tools::dotfiles;
use crate::infra::tools::lsp::{locate_symbols, real_path};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use std::fmt::Write;
use std::path::{Path, PathBuf};

/// About 700 lines. The rest is named, and read only if needed.
const MAX_HANDOFF_BYTES: usize = 32 * 1024;

/// `None` when `key` is missing or empty.
fn text<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    let value = item[key].as_str().map(str::trim);
    value.filter(|v| !v.is_empty())
}

/// The arguments of `write_outline`, with the `lines` of each symbol of its `handoff`.
pub async fn locate_handoff(
    settings: &Settings,
    root: &Path,
    arguments: &Value,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let mut arguments = arguments.clone();
    let Some(items) = arguments["handoff"].as_array_mut() else {
        return Ok(arguments);
    };
    let mut unknown = vec![];
    let mut wanted = vec![];
    for (index, item) in items.iter().enumerate() {
        let (file, symbol) = (text(item, "file"), text(item, "symbol"));
        if text(item, "lines").is_none()
            && let (Some(file), Some(symbol)) = (file, symbol)
        {
            unknown.push(index);
            wanted.push((file.to_string(), symbol.to_string()));
        }
    }
    if wanted.is_empty() {
        return Ok(arguments);
    }
    let mut problems = vec![];
    let located = locate_symbols(settings, root, wanted, abort_signal).await?;
    for (index, lines) in unknown.into_iter().zip(located) {
        match lines {
            Ok((start, end)) => items[index]["lines"] = json!(format!("{start}-{end}")),
            Err(err) => problems.push(format!("- {err:#}")),
        }
    }
    if !problems.is_empty() {
        bail!(
            "The outline is not recorded, as some code of its `handoff` was not found. Qualify \
             the symbol, such as `Type::name`, or give its `lines`:\n{}",
            problems.join("\n")
        );
    }
    Ok(arguments)
}

/// The `handoff` of `write_outline`, once its symbols are located.
pub fn parse_handoff(project: &Path, arguments: &Value) -> Result<Vec<CodeSpan>> {
    let mut spans: Vec<CodeSpan> = vec![];
    for item in arguments["handoff"].as_array().into_iter().flatten() {
        add_span(&mut spans, parse_span(project, item)?);
    }
    Ok(spans)
}

fn parse_span(project: &Path, item: &Value) -> Result<CodeSpan> {
    let file = text(item, "file").context("Each item of `handoff` needs a `file`")?;
    let lines = text(item, "lines")
        .with_context(|| format!("`{file}`, in `handoff`, needs a `symbol` or `lines`"))?;
    let (first, last) = lines.split_once('-').unwrap_or((lines, lines));
    let (Ok(start), Ok(end)) = (first.trim().parse::<usize>(), last.trim().parse::<usize>()) else {
        bail!("`{lines}` is not a range of lines such as `10-25`");
    };
    let (path, file) = project_file(project, file)?;
    let count = read(&path)?.lines().count();
    if start == 0 || start > end || start > count {
        bail!("`{file}` has {count} lines: `{lines}` is not in it");
    }
    Ok(CodeSpan {
        file,
        start,
        end: end.min(count),
        why: text(item, "why").unwrap_or_default().to_string(),
    })
}

/// What overlaps is given once, where it came first: the code to change comes before the rest.
fn add_span(spans: &mut Vec<CodeSpan>, mut span: CodeSpan) {
    let touches = |v: &CodeSpan, span: &CodeSpan| {
        v.file == span.file && v.start <= span.end + 1 && span.start <= v.end + 1
    };
    let mut place = spans.len();
    while let Some(index) = spans.iter().position(|v| touches(v, &span)) {
        let other = spans.remove(index);
        place = place.min(index);
        span.start = span.start.min(other.start);
        span.end = span.end.max(other.end);
        if !other.why.is_empty() && other.why != span.why {
            let separator = if span.why.is_empty() { "" } else { "; " };
            span.why = format!("{}{separator}{}", other.why, span.why);
        }
    }
    spans.insert(place, span);
}

/// Both, without giving twice what overlaps.
pub fn join_handoff(first: Vec<CodeSpan>, then: Vec<CodeSpan>) -> Vec<CodeSpan> {
    let mut spans = first;
    for span in then {
        add_span(&mut spans, span);
    }
    spans
}

/// As agents may read it: in the project, and not a dotfile. Also its name from the root.
fn project_file(project: &Path, file: &str) -> Result<(PathBuf, String)> {
    let root = real_path(project)?;
    let path = real_path(&root.join(file))
        .with_context(|| format!("`{file}`, in `handoff`, is not an existing file"))?;
    let Ok(name) = path.strip_prefix(&root) else {
        bail!("`{file}` is outside the project");
    };
    if dotfiles::is_blacklisted(&root, &path) {
        bail!("`{file}` {}", dotfiles::REFUSED);
    }
    if !path.is_file() {
        bail!("`{file}` is not a file");
    }
    let name = name.to_string_lossy().replace('\\', "/");
    Ok((path, name))
}

fn read(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("Unable to read {path:?}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The code of `spans`, for the first message of the developer. Without line numbers, as
/// `edit_file` needs the exact text.
pub fn describe_handoff(project: &Path, spans: &[CodeSpan]) -> String {
    let mut code = String::new();
    let mut left_out = vec![];
    for span in spans {
        let CodeSpan {
            file, start, end, ..
        } = span;
        let why = match span.why.is_empty() {
            true => String::new(),
            false => format!(" — {}", span.why),
        };
        let title = format!("`{file}:{start}-{end}`{why}");
        let Ok(text) = project_file(project, file).and_then(|(path, _)| read(&path)) else {
            left_out.push(title);
            continue;
        };
        let lines: Vec<&str> = text.lines().skip(start - 1).take(end + 1 - start).collect();
        let body = lines.join("\n");
        if code.len() + body.len() > MAX_HANDOFF_BYTES {
            left_out.push(title);
            continue;
        }
        let fence = fence_for(&body);
        let _ = write!(code, "\n{title}\n\n{fence}\n{body}\n{fence}\n");
    }
    if code.is_empty() && left_out.is_empty() {
        return String::new();
    }
    let mut section = format!("\n## Code to start from\n\nAs it is now in the project.\n{code}");
    if !left_out.is_empty() {
        let _ = write!(
            section,
            "\nToo long to be here, so read the part you need:\n\n- {}\n",
            left_out.join("\n- ")
        );
    }
    section
}

/// Longer than any in the code, such as in Markdown or doc comments.
pub fn fence_for(body: &str) -> String {
    let mut longest = 0;
    let mut current = 0;
    for c in body.chars() {
        current = if c == '`' { current + 1 } else { 0 };
        longest = longest.max(current);
    }
    "`".repeat((longest + 1).max(3))
}

#[cfg(test)]
mod tests {
    use super::{MAX_HANDOFF_BYTES, describe_handoff, locate_handoff, parse_handoff};
    use crate::domain::config::settings::Settings;

    use serde_json::json;

    use std::fs;
    use std::path::PathBuf;

    struct Project(PathBuf);

    impl Project {
        fn new(tag: &str) -> Self {
            let name = format!("penpen-handoff-{tag}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("src")).unwrap();
            let lines: Vec<String> = (1..=20).map(|v| format!("line {v}")).collect();
            fs::write(dir.join("src/a.py"), lines.join("\n")).unwrap();
            Self(dir)
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_developer_gets_only_the_chosen_lines_as_they_are_now() {
        let project = Project::new("chosen");
        let arguments = json!({"handoff": [
            {"file": "./src/a.py", "lines": "8-9", "why": "to change"},
            {"file": "src/a.py", "lines": "2", "why": "helper"},
        ]});
        let spans = parse_handoff(&project.0, &arguments).unwrap();
        let section = describe_handoff(&project.0, &spans);
        assert!(
            section.contains("`src/a.py:8-9` — to change\n\n```\nline 8\nline 9\n```"),
            "{section}"
        );
        assert!(section.contains("`src/a.py:2-2` — helper\n\n```\nline 2\n```"));
        assert!(!section.contains("line 3") && !section.contains("line 10"));
        assert_eq!(describe_handoff(&project.0, &[]), "");
    }

    #[test]
    fn overlapping_code_is_given_once() {
        let project = Project::new("overlap");
        let arguments = json!({"handoff": [
            {"file": "src/a.py", "lines": "10-12", "why": "edit"},
            {"file": "src/a.py", "lines": "1-2"},
            {"file": "src/a.py", "lines": "3-11", "why": "helper"},
        ]});
        let spans = parse_handoff(&project.0, &arguments).unwrap();
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert_eq!((spans[0].start, spans[0].end), (1, 12));
        assert_eq!(spans[0].why, "edit; helper");
    }

    #[test]
    fn what_cannot_be_read_is_refused() {
        let project = Project::new("refused");
        fs::write(project.0.join(".env"), "KEY=1").unwrap();
        for (item, expected) in [
            (json!({"lines": "1"}), "needs a `file`"),
            (json!({"file": "src/a.py"}), "needs a `symbol` or `lines`"),
            (json!({"file": "src/a.py", "lines": "x"}), "not a range"),
            (
                json!({"file": "src/a.py", "lines": "21-30"}),
                "has 20 lines",
            ),
            (json!({"file": "src/a.py", "lines": "5-4"}), "not in it"),
            (
                json!({"file": "src/no.py", "lines": "1"}),
                "not an existing",
            ),
            (json!({"file": ".env", "lines": "1"}), "dotfile"),
            (json!({"file": "src", "lines": "1"}), "not a file"),
        ] {
            let error = parse_handoff(&project.0, &json!({"handoff": [item]})).unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
        let outside = std::env::temp_dir();
        let item = json!({"file": outside.to_string_lossy(), "lines": "1"});
        let error = parse_handoff(&project.0, &json!({"handoff": [item]})).unwrap_err();
        assert!(format!("{error:#}").contains("outside"), "{error:#}");
    }

    #[test]
    fn code_that_is_too_long_is_named_instead() {
        let project = Project::new("long");
        fs::write(project.0.join("big.txt"), "x".repeat(MAX_HANDOFF_BYTES + 1)).unwrap();
        let arguments = json!({"handoff": [
            {"file": "big.txt", "lines": "1"},
            {"file": "src/a.py", "lines": "1"},
        ]});
        let spans = parse_handoff(&project.0, &arguments).unwrap();
        let section = describe_handoff(&project.0, &spans);
        assert!(section.contains("Too long to be here") && section.contains("- `big.txt:1-1`"));
        assert!(section.contains("```\nline 1\n```") && !section.contains("xxx"));
    }

    #[test]
    fn a_fence_in_the_code_does_not_end_it() {
        let project = Project::new("fence");
        fs::write(project.0.join("doc.md"), "```\ncode\n```").unwrap();
        let arguments = json!({"handoff": [{"file": "doc.md", "lines": "1-3"}]});
        let spans = parse_handoff(&project.0, &arguments).unwrap();
        let section = describe_handoff(&project.0, &spans);
        assert!(section.contains("````\n```\ncode\n```\n````"), "{section}");
    }

    #[tokio::test]
    async fn lines_need_no_language_server_and_symbols_do() {
        let project = Project::new("locate");
        let settings = Settings::default();
        let lines = json!({"handoff": [{"file": "src/a.py", "symbol": "f", "lines": "1-2"}]});
        let located = locate_handoff(&settings, &project.0, &lines, None).await;
        assert_eq!(located.unwrap(), lines);
        let symbol = json!({"handoff": [{"file": "src/a.py", "symbol": "f"}]});
        let error = locate_handoff(&settings, &project.0, &symbol, None).await;
        assert!(error.unwrap_err().to_string().contains("language server"));
    }
}
