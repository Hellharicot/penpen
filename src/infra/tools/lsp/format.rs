use super::symbols::Symbol;

use anyhow::{Context, Result};

use std::fmt::Write;
use std::path::{Path, PathBuf};

/// Beyond these, only the functions and the line numbers are given.
const MAX_REFERENCES_WITH_CODE: usize = 60;
const MAX_LINE_CHARS: usize = 160;
pub(super) const MAX_LISTED: usize = 20;

pub(super) fn relative_path(root: &Path, path: &Path) -> String {
    let path = path.strip_prefix(root).unwrap_or(path);
    path.to_string_lossy().replace('\\', "/")
}

pub(super) fn describe_absence(root: &Path, symbol: &str, found: &Found) -> String {
    let mut output = format!("No definition of `{symbol}` found.");
    if found.total == 0 {
        output += " Its name is in no file of the project that a language server reads.";
    } else {
        let files: Vec<String> = found.files.iter().map(|v| relative_path(root, v)).collect();
        let shown = files.len().min(MAX_LISTED);
        let _ = write!(
            output,
            " Looked into {} of the {} files with that name: {}. It may come from a \
             dependency or a macro, or be a local variable.",
            files.len(),
            found.total,
            files[..shown].join(", ")
        );
    }
    output + &found.warning()
}

pub(super) fn describe_definition(
    root: &Path,
    definition: &Definition,
    lines: &[String],
) -> String {
    let symbol = &definition.symbol;
    format!(
        "{}:{}  {}\n  {}\n",
        relative_path(root, &definition.file),
        line_range(symbol),
        symbol.path(),
        line_of(lines, symbol.name_line)
    )
}

pub(super) fn describe_definitions(root: &Path, found: &Found, with_code: bool) -> Result<String> {
    let mut output = String::new();
    for definition in found.definitions.iter().take(MAX_LISTED) {
        let lines = read_lines(&definition.file)?;
        output += &describe_definition(root, definition, &lines);
        if with_code {
            append_symbol_code(&mut output, &lines, &definition.symbol);
        }
    }
    let count = found.definitions.len();
    if count > MAX_LISTED {
        let _ = writeln!(output, "... and {} more", count - MAX_LISTED);
    }
    Ok(output + &found.warning())
}

pub(super) fn describe_choice(root: &Path, found: &Found) -> Result<String> {
    Ok(format!(
        "Several symbols have this name. Call again with the one you mean, as \
         `Type::name`, or with its `file` and `line`:\n{}",
        describe_definitions(root, found, false)?
    ))
}

pub(super) struct Definition {
    pub(super) file: PathBuf,
    pub(super) symbol: Symbol,
}

pub(super) struct Found {
    pub(super) definitions: Vec<Definition>,
    /// Those that were looked into, out of `total`.
    pub(super) files: Vec<PathBuf>,
    pub(super) total: usize,
    pub(super) problem: Option<String>,
}

impl Found {
    /// What makes the answer incomplete, if anything.
    pub(super) fn warning(&self) -> String {
        let mut warning = String::new();
        if self.total > self.files.len() {
            let _ = write!(
                warning,
                "\nIncomplete: only {} of the {} files with this name were looked into. Give \
                 `file` to choose.",
                self.files.len(),
                self.total
            );
        }
        if let Some(problem) = &self.problem {
            let _ = write!(warning, "\nIncomplete: {problem}");
        }
        warning
    }
}

pub(super) fn append_symbol_code(output: &mut String, lines: &[String], symbol: &Symbol) {
    let code = lines.iter().enumerate().take(symbol.end + 1);
    for (i, line) in code.skip(symbol.start) {
        let _ = writeln!(output, "{:>5}  {line}", i + 1);
    }
}

pub(super) fn write_reference_group(
    output: &mut String,
    around: Option<&Symbol>,
    used: &[usize],
    lines: &[String],
    count: usize,
) {
    match around {
        Some(v) => {
            let _ = write!(output, "  in {} ({})", v.path(), line_range(v));
        }
        None => *output += "  at the top level",
    }
    if count > MAX_REFERENCES_WITH_CODE {
        let used: Vec<String> = used.iter().map(|v| (v + 1).to_string()).collect();
        let _ = writeln!(output, ": {}", used.join(", "));
        return;
    }
    *output += "\n";
    for line in used {
        let _ = writeln!(output, "    {}: {}", line + 1, line_of(lines, *line));
    }
}

pub(super) fn read_lines(path: &Path) -> Result<Vec<String>> {
    let bytes = std::fs::read(path).with_context(|| format!("Unable to read {path:?}"))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.lines().map(str::to_string).collect())
}

pub(super) fn line_range(symbol: &Symbol) -> String {
    format!("{}-{}", symbol.start + 1, symbol.end + 1)
}

pub(super) fn line_of(lines: &[String], index: usize) -> String {
    let line = lines.get(index).map_or("", |v| v.trim());
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_string(),
    }
}
