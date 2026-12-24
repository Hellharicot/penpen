//! A rename: all its changes are computed and shown to the user before any file is written.
use anyhow::{Context, Result, bail};
use serde_json::Value;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug)]
struct FileChange {
    path: PathBuf,
    /// From the project root.
    name: String,
    before: String,
    after: String,
    edits: usize,
}

#[derive(Debug)]
pub struct Rename {
    title: String,
    changes: Vec<FileChange>,
    /// Files that also have the old name, for another symbol or because the server missed them.
    pub unchanged: Vec<String>,
}

fn collect_document_changes<'a>(
    documents: &'a [Value],
    edits: &mut BTreeMap<&'a str, Vec<&'a Value>>,
) -> Result<()> {
    for document in documents {
        let Some(uri) = document["textDocument"]["uri"].as_str() else {
            bail!("This rename also moves files, which is not supported: use `move_file`");
        };
        let new = document["edits"].as_array().into_iter().flatten();
        edits.entry(uri).or_default().extend(new);
    }
    Ok(())
}

impl Rename {
    /// Reads a `WorkspaceEdit`, without writing anything.
    pub fn new(title: String, response: &Value, root: &Path) -> Result<Self> {
        let mut edits: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        if let Some(documents) = response["documentChanges"].as_array() {
            collect_document_changes(documents, &mut edits)?;
        } else if let Some(files) = response["changes"].as_object() {
            for (uri, new) in files {
                let new = new.as_array().into_iter().flatten();
                edits.entry(uri).or_default().extend(new);
            }
        }
        let mut changes = vec![];
        for (uri, edits) in edits.into_iter().filter(|(_, v)| !v.is_empty()) {
            let path = super::server::to_path(uri).with_context(|| format!("Bad path `{uri}`"))?;
            let Ok(name) = path.strip_prefix(root) else {
                bail!("This rename would change {path:?}, outside the project");
            };
            let name = name.to_string_lossy().replace('\\', "/");
            // Not lossy, as it is written back.
            let before = fs::read_to_string(&path)
                .with_context(|| format!("`{name}` cannot be read as text"))?;
            changes.push(FileChange {
                after: apply_edits(&before, &edits).with_context(|| format!("In `{name}`"))?,
                edits: edits.len(),
                path,
                name,
                before,
            });
        }
        if changes.is_empty() {
            bail!("The language server found nothing to rename");
        }
        Ok(Self {
            title,
            changes,
            unchanged: vec![],
        })
    }

    pub fn files(&self) -> Vec<&Path> {
        self.changes.iter().map(|v| v.path.as_path()).collect()
    }

    pub fn describe(&self) -> String {
        let files: Vec<String> = self
            .changes
            .iter()
            .map(|v| format!("  {}: {}", v.name, v.edits))
            .collect();
        let mut text = format!(
            "{}\n\nChanges in each file:\n{}",
            self.title,
            files.join("\n")
        );
        if !self.unchanged.is_empty() {
            text += "\n\nNot changed, but also with the old name: ";
            text += &self.unchanged.join(", ");
        }
        text
    }

    /// Returns what was done. Writes nothing if a file changed since.
    pub fn apply(&self) -> Result<String> {
        for change in &self.changes {
            if fs::read_to_string(&change.path).ok().as_ref() != Some(&change.before) {
                bail!("`{}` changed meanwhile: nothing was renamed", change.name);
            }
        }
        for change in &self.changes {
            fs::write(&change.path, &change.after)
                .with_context(|| format!("Unable to write `{}`", change.name))?;
        }
        Ok(format!("Done: {}", self.describe()))
    }
}

fn apply_edits(text: &str, edits: &[&Value]) -> Result<String> {
    let mut ranges = vec![];
    for edit in edits {
        let range = &edit["range"];
        let start = offset(text, &range["start"]).context("Bad position")?;
        let end = offset(text, &range["end"]).context("Bad position")?;
        let new = edit["newText"].as_str().context("No new text")?;
        ranges.push((start, end, new));
    }
    ranges.sort_by_key(|(start, end, _)| (*start, *end));
    let mut output = String::new();
    let mut done = 0;
    for (start, end, new) in ranges {
        if start < done || end < start {
            bail!("The changes overlap");
        }
        output += &text[done..start];
        output += new;
        done = end;
    }
    Ok(output + &text[done..])
}

/// Positions are in UTF-16 units from the start of the line.
fn offset(text: &str, position: &Value) -> Option<usize> {
    let line = position["line"].as_u64()? as usize;
    let character = position["character"].as_u64()? as usize;
    let mut starts = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1));
    let start = starts.nth(line)?;
    let line = text[start..].split('\n').next().unwrap_or_default();
    let mut units = 0;
    for (i, c) in line.char_indices() {
        if units >= character {
            return Some(start + i);
        }
        units += c.len_utf16();
    }
    Some(start + line.len())
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::Rename;
    use super::apply_edits;

    use serde_json::{Value, json};

    #[cfg(unix)]
    use std::fs;

    fn edit(line: usize, start: usize, end: usize, new: &str) -> Value {
        json!({"newText": new, "range": {
            "start": {"line": line, "character": start},
            "end": {"line": line, "character": end},
        }})
    }

    #[test]
    fn edits_apply_at_their_positions_in_any_order() {
        let text = "/* 😀 */ old(old)\r\nold\n";
        let edits = [
            edit(1, 0, 3, "b"),
            edit(0, 13, 16, "newer"),
            edit(0, 9, 12, "newer"),
        ];
        let edits: Vec<&Value> = edits.iter().collect();
        assert_eq!(
            apply_edits(text, &edits).unwrap(),
            "/* 😀 */ newer(newer)\r\nb\n"
        );
        let overlapping = [edit(0, 9, 12, "a"), edit(0, 10, 13, "b")];
        let overlapping: Vec<&Value> = overlapping.iter().collect();
        assert!(apply_edits(text, &overlapping).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_written_outside_the_project_or_over_another_change() {
        let base = std::env::temp_dir().join(format!("penpen-rename-{}", std::process::id()));
        let root = base.join("project");
        fs::create_dir_all(&root).unwrap();
        let (inside, outside) = (root.join("a.py"), base.join("b.py"));
        fs::write(&inside, "old\n").unwrap();
        fs::write(&outside, "old\n").unwrap();
        let uri = |path: &std::path::Path| format!("file://{}", path.display());
        let title = || "old -> new".to_string();

        let response = json!({"changes": {
            uri(&inside): [edit(0, 0, 3, "new")], uri(&outside): [edit(0, 0, 3, "new")],
        }});
        let error = Rename::new(title(), &response, &root).unwrap_err();
        assert!(error.to_string().contains("outside the project"));

        let moves = json!({"documentChanges": [{"kind": "rename", "oldUri": "", "newUri": ""}]});
        assert!(Rename::new(title(), &moves, &root).is_err());
        assert!(Rename::new(title(), &Value::Null, &root).is_err());

        let response = json!({"documentChanges": [
            {"textDocument": {"uri": uri(&inside)}, "edits": [edit(0, 0, 3, "new")]},
        ]});
        let rename = Rename::new(title(), &response, &root).unwrap();
        assert!(rename.describe().contains("a.py: 1"));
        fs::write(&inside, "old, changed\n").unwrap();
        assert!(rename.apply().is_err());
        assert_eq!(fs::read_to_string(&inside).unwrap(), "old, changed\n");
        fs::write(&inside, "old\n").unwrap();
        rename.apply().unwrap();
        assert_eq!(fs::read_to_string(&inside).unwrap(), "new\n");
        fs::remove_dir_all(&base).unwrap();
    }
}
