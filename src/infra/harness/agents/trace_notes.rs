//! The code that outlines cited, for the tasks that follow. Only what the code confirms is
//! given again: where it is now, how it starts, and the names in it. Their sentences are not,
//! as "no change is needed" and "nothing calls it" were true of their task only.
use crate::infra::harness::board::backlog::BacklogTask;
use crate::infra::harness::board::lock;
use crate::infra::harness::workspace::citations::{Code, SpanAnchor};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const TRACE_INDEX_FILE: &str = "traces/index.json";
const MAX_PLACES_PER_FILE: usize = 24;
const MAX_NAMES: usize = 4;
const MAX_START_CHARS: usize = 90;
const MAX_INJECTED_FILES: usize = 6;
const MAX_INJECTED_CHARS: usize = 3000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct TraceIndex {
    files: BTreeMap<String, Traced>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Traced {
    /// Of the whole file, when it was last cited.
    hash: u64,
    /// The last cited first.
    places: Vec<Place>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Place {
    span: SpanAnchor,
    names: Vec<String>,
}

/// A file, for the code as it is now.
struct Current {
    status: &'static str,
    places: Vec<String>,
}

fn load(dir: &Path) -> TraceIndex {
    let text = std::fs::read_to_string(dir.join(TRACE_INDEX_FILE)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

/// Keeps the code that `body` cites, to change or not.
pub fn remember_outline(dir: &Path, project: &Path, body: &str) {
    let mut code = Code::new(project);
    let mut by_file: BTreeMap<String, Vec<Place>> = BTreeMap::new();
    for cited in body.lines().flat_map(|line| code.cited_code(line)) {
        let place = Place {
            span: cited.span,
            names: cited.names,
        };
        by_file.entry(cited.file).or_default().push(place);
    }
    if by_file.is_empty() {
        return;
    }
    let _guard = lock::hold(&lock::RUN);
    let mut index = load(dir);
    for (file, places) in by_file {
        let traced = index.files.entry(file.clone()).or_default();
        let before = std::mem::take(&mut traced.places);
        traced.hash = code.file_hash(&file).unwrap_or_default();
        traced.places = merge(&mut code, &file, places.into_iter().chain(before));
    }
    let path = dir.join(TRACE_INDEX_FILE);
    if let Ok(text) = serde_json::to_string_pretty(&index)
        && let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        // Without it, the next outline only reads more.
        let _ = lock::write_whole(&path, &text);
    }
}

/// One place for the same lines, with the names of all. What changed is dropped.
fn merge(code: &mut Code, file: &str, places: impl Iterator<Item = Place>) -> Vec<Place> {
    let mut merged: Vec<Place> = vec![];
    let mut at: Vec<(usize, usize)> = vec![];
    for mut place in places {
        let Some(lines) = code.locate(file, &place.span) else {
            continue;
        };
        if let Some(i) = at.iter().position(|v| *v == lines) {
            merged[i].names.append(&mut place.names);
            let mut seen = BTreeSet::new();
            merged[i].names.retain(|name| seen.insert(name.clone()));
            merged[i].names.truncate(MAX_NAMES);
        } else if merged.len() < MAX_PLACES_PER_FILE {
            place.names.truncate(MAX_NAMES);
            at.push(lines);
            merged.push(place);
        }
    }
    merged
}

fn current(code: &mut Code, file: &str, traced: &Traced) -> Current {
    if !code.exists(file) {
        return Current {
            status: "deleted",
            places: vec![],
        };
    }
    let mut found = vec![];
    for place in &traced.places {
        let Some((start, end)) = code.locate(file, &place.span) else {
            continue;
        };
        found.push((start, end, &place.names));
    }
    found.sort_unstable();
    let mut places = vec![];
    for (start, end, names) in found {
        let first = code.first_text(file, start, end);
        let mut text = match end - start {
            0 => format!("{start}: "),
            _ => format!("{start}-{end}: "),
        };
        text.extend(first.chars().take(MAX_START_CHARS));
        let others: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !first.contains(name))
            .collect();
        if !others.is_empty() {
            text += &format!(" [has {}]", others.join(", "));
        }
        places.push(text);
    }
    let status = if places.is_empty() {
        "stale"
    } else if code.file_hash(file) == Some(traced.hash) {
        "fresh"
    } else {
        "partly_stale"
    };
    Current { status, places }
}

/// The traced code of the files that the task names.
pub fn describe_notes(dir: &Path, project: &Path, task: &BacklogTask) -> String {
    let index = load(dir);
    let mut code = Code::new(project);
    let named = format!(
        "{}\n{}\n{}\n{}",
        task.title, task.description, task.notes, task.oracle
    );
    let outlined = task.run.outline.iter().flat_map(|v| &v.files);
    let outlined: BTreeSet<&String> = outlined.collect();
    let mut section = String::new();
    let mut count = 0;
    for (file, traced) in &index.files {
        if count >= MAX_INJECTED_FILES {
            break;
        }
        if !outlined.contains(file) && !named.contains(file.as_str()) {
            continue;
        }
        let places = current(&mut code, file, traced).places;
        if places.is_empty() {
            continue;
        }
        let block = format!("### `{file}`\n- {}\n\n", places.join("\n- "));
        if section.len() + block.len() > MAX_INJECTED_CHARS {
            continue;
        }
        section += &block;
        count += 1;
    }
    if section.is_empty() {
        return section;
    }
    format!(
        "\n## Cached file notes\n\n\
         Code that earlier tasks traced and that is unchanged: its lines as they are now, how \
         it starts, and names it holds. Go straight to what this task needs among them.\n\n{section}"
    )
}

pub fn eval_read_trace(dir: &Path, project: &Path, arguments: &Value) -> Result<Value> {
    let index = load(dir);
    let mut code = Code::new(project);
    let file = arguments["file"].as_str().unwrap_or_default().trim();
    if file.is_empty() {
        let mut by_status: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
        for (path, traced) in &index.files {
            let status = current(&mut code, path, traced).status;
            // Those have nothing left to read here.
            if status != "stale" {
                by_status.entry(status).or_default().push(path);
            }
        }
        return Ok(json!({"count": index.files.len(), "traces": by_status}));
    }
    let file = file.replace('\\', "/");
    let file = file.trim_start_matches("./");
    let Some(traced) = index.files.get(file) else {
        return Ok(json!({"status": "not_traced_yet", "file": file}));
    };
    let now = current(&mut code, file, traced);
    Ok(json!({"file": file, "status": now.status, "places": now.places}))
}

#[cfg(test)]
mod tests {
    use super::{eval_read_trace, remember_outline};
    use serde_json::json;
    use std::fs;

    #[test]
    fn code_that_a_task_only_reads_outlives_it_without_what_was_said_of_it() {
        let dir = std::env::temp_dir().join(format!("penpen-notes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("src/edit.rs"),
            "fn old() {}\nfn keep() {\n    helper();\n}\n",
        )
        .unwrap();
        fs::write(dir.join("src/call.rs"), "fn caller() {}\n").unwrap();
        let body = "- To change: `src/edit.rs:1` gets a body\n\
                    - `src/edit.rs:2-4` has `helper()`; there is no `Register`, so no change\n\
                    - The sole caller is `caller` (`src/call.rs:1`)\n";
        remember_outline(&dir, &dir, body);
        // The task makes its change.
        let edited =
            "struct Register;\nfn old() {\n    body();\n}\nfn keep() {\n    helper();\n}\n";
        fs::write(dir.join("src/edit.rs"), edited).unwrap();

        let read = |file: &str| eval_read_trace(&dir, &dir, &json!({"file": file})).unwrap();
        assert_eq!(
            read("src/call.rs"),
            json!({"file": "src/call.rs", "status": "fresh", "places": ["1: fn caller() {}"]})
        );
        assert_eq!(
            read("src/edit.rs"),
            json!({"file": "src/edit.rs", "status": "partly_stale", "places": ["5-7: fn keep() { [has helper]"]})
        );

        fs::write(dir.join("src/edit.rs"), "rewritten\n").unwrap();
        assert_eq!(read("src/edit.rs")["status"], "stale");
        let list = eval_read_trace(&dir, &dir, &json!({})).unwrap();
        assert_eq!(list["traces"], json!({"fresh": ["src/call.rs"]}));
        let _ = fs::remove_dir_all(&dir);
    }
}
