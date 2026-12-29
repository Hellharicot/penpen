use super::shelves::{Shelf, next_file_name, read_note, shelves, split_prefix, write_note};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs::read_to_string;

pub(super) const MAX_REFERENCED_EXPLORATIONS_BYTES: usize = 16 * 1024;

/// Beyond, a read of all gives the index: what is kept adds up.
const MAX_READ_ALL_BYTES: usize = MAX_REFERENCED_EXPLORATIONS_BYTES;

fn is_plain_component(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && matches!(
            std::path::Path::new(name)
                .components()
                .collect::<Vec<_>>()
                .as_slice(),
            [std::path::Component::Normal(_)]
        )
}

fn read_single_exploration(
    project: &std::path::Path,
    shelves: &[Shelf],
    name: &str,
    requested_durable: Option<bool>,
) -> Result<Value> {
    let file_name = format!("{name}.md");
    let found = shelves
        .iter()
        .filter(|shelf| requested_durable.is_none_or(|v| v == shelf.durable))
        .find(|shelf| shelf.path.join(&file_name).is_file());
    let Some(shelf) = found else {
        let label = match (requested_durable, shelves) {
            (Some(true), _) => format!("pinned/{file_name}"),
            (_, [only]) => only.label(&file_name),
            _ => file_name,
        };
        bail!("`explorations/{label}` does not exist yet.");
    };
    let content = read_note(&shelf.path.join(&file_name), project)?;
    Ok(json!({
        "file": format!("explorations/{}", shelf.label(&file_name)),
        "name": name,
        "durable": shelf.durable,
        "content": content,
    }))
}

fn collect_exploration_entries(
    shelves: &[Shelf],
    include_durable: bool,
) -> Result<Vec<(std::path::PathBuf, String, bool)>> {
    let mut entries = vec![];
    for shelf in shelves {
        if !shelf.path.is_dir() || (shelf.durable && !include_durable) {
            continue;
        }
        for path in list_md_files(&shelf.path)? {
            let label = shelf.label(&path.file_name().unwrap_or_default().to_string_lossy());
            entries.push((path, label, shelf.durable));
        }
    }
    Ok(entries)
}

fn build_exploration_index(entries: &[(std::path::PathBuf, String, bool)]) -> Result<Vec<Value>> {
    let mut index = Vec::with_capacity(entries.len());
    for (p, label, durable) in entries {
        let body =
            read_to_string(p).with_context(|| format!("Unable to read `{}`", p.display()))?;
        let heading = body
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .chars()
            .take(120)
            .collect::<String>();
        let stem = p
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        index.push(json!({
            "name": stem,
            "file": label,
            "heading": heading,
            "durable": durable,
        }));
    }
    Ok(index)
}

fn read_exploration_in(
    project: &std::path::Path,
    shelves: &[Shelf],
    arguments: &Value,
) -> Result<Value> {
    let include_durable = arguments
        .get("include_durable")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let entries = collect_exploration_entries(shelves, include_durable)?;
    let file_names: Vec<String> = entries.iter().map(|(_, label, _)| label.clone()).collect();
    let list_only = arguments
        .get("list_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let size: u64 = entries
        .iter()
        .filter_map(|(path, ..)| path.metadata().ok())
        .map(|about| about.len())
        .sum();
    let is_too_much = entries.len() > 1 && size > MAX_READ_ALL_BYTES as u64;
    if list_only || is_too_much {
        let index = build_exploration_index(&entries)?;
        let mut out = json!({"file": "explorations/", "files": file_names, "index": index});
        if !list_only {
            out["note"] = "Too much to give all at once: read those you need with `name`".into();
        }
        return Ok(out);
    }
    let content = join_notes(project, &entries)?;
    Ok(json!({"file": "explorations/", "files": file_names, "content": content}))
}

fn join_notes(
    project: &std::path::Path,
    entries: &[(std::path::PathBuf, String, bool)],
) -> Result<String> {
    let mut content = String::new();
    for (path, label, _) in entries {
        let body = read_note(path, project)?;
        content.push_str(&format!("## {label}\n\n{body}"));
        if !body.ends_with('\n') {
            content.push('\n');
        }
        content.push('\n');
    }
    Ok(content)
}

fn write_exploration_in(
    actor: &crate::infra::harness::lane::Actor,
    dir: &std::path::Path,
    project: &std::path::Path,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
    let body = arguments
        .get("body")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `body` for {tool}"))?;
    let durable = arguments
        .get("durable")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let name = arguments.get("name").and_then(|v| v.as_str());
    if name.is_some_and(|v| !is_plain_component(v)) {
        bail!(
            "Invalid `name` for {tool}: must be a plain file name without path separators or `..`"
        );
    }
    let target_dir = match durable {
        true => crate::infra::harness::board::folders::pinned_explorations_dir(dir),
        false => crate::infra::harness::board::folders::explorations_dir(actor, dir),
    };
    // From the choice of the number to the file that takes it.
    let _guard =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::EXPLORATIONS);
    std::fs::create_dir_all(&target_dir)
        .with_context(|| format!("Unable to create `{}`", target_dir.display()))?;
    let file_name = match name {
        Some(n) => format!("{n}.md"),
        None => next_file_name(dir),
    };
    write_note(
        &target_dir.join(&file_name),
        project,
        body.trim_start_matches('\n'),
    )?;
    let file_label = if durable {
        format!("explorations/pinned/{file_name}")
    } else {
        format!("explorations/{file_name}")
    };
    Ok(json!({"file": file_label, "durable": durable, "status": "written"}))
}

pub(super) fn eval_exploration_tool_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
    let actor = crate::infra::harness::runtime::actor::capture();
    let project = std::env::current_dir().context("Unable to read current directory")?;
    if tool != "read_exploration" {
        return write_exploration_in(&actor, dir, &project, tool, arguments);
    }
    let Some(name) = arguments.get("name").and_then(|v| v.as_str()) else {
        return read_exploration_in(&project, &shelves(&actor, dir), arguments);
    };
    let durable = arguments.get("durable").and_then(|v| v.as_bool());
    let (searched, name, durable) = match split_prefix(dir, name) {
        Some((shelf, _)) if shelf.durable && durable == Some(false) => {
            bail!("`pinned/` explorations are durable; omit `durable` or set it to true.")
        }
        Some((shelf, rest)) => (vec![shelf], rest, None),
        None => (shelves(&actor, dir), name.to_string(), durable),
    };
    let name = name.strip_suffix(".md").unwrap_or(&name);
    if name.ends_with(".md") || !is_plain_component(name) {
        bail!(
            "Invalid `name` for {tool}: must be a plain file name without path separators, `..`, or repeated `.md` suffixes"
        );
    }
    read_single_exploration(&project, &searched, name, durable)
}

fn list_md_files(dir: &std::path::Path) -> Result<Vec<std::path::PathBuf>> {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("Unable to read `{}`", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".md"))
        })
        .collect();
    files.sort();
    Ok(files)
}

/// What each exploration that the caller can read holds, before `PenSearch` works.
pub fn snapshot_explorations(
    dir: &std::path::Path,
) -> std::collections::BTreeMap<std::path::PathBuf, String> {
    let actor = crate::infra::harness::runtime::actor::capture();
    let entries = collect_exploration_entries(&shelves(&actor, dir), true).unwrap_or_default();
    entries
        .into_iter()
        .filter_map(|(path, ..)| {
            let body = read_to_string(&path).ok()?;
            Some((path, body))
        })
        .collect()
}

/// Only what was written since `before`: what is kept would grow each reply.
pub fn read_explorations_for_reply(
    dir: &std::path::Path,
    before: &std::collections::BTreeMap<std::path::PathBuf, String>,
) -> Result<Option<Value>> {
    let actor = crate::infra::harness::runtime::actor::capture();
    let project = std::env::current_dir().context("Unable to read current directory")?;
    let mut entries = collect_exploration_entries(&shelves(&actor, dir), true)?;
    entries.retain(|(path, ..)| before.get(path) != read_to_string(path).ok().as_ref());
    let files: Vec<&String> = entries.iter().map(|(_, label, _)| label).collect();
    let content = join_notes(&project, &entries)?;
    Ok(Some(
        json!({"file": "explorations/", "files": files, "content": content}),
    ))
}

/// Formats durable exploration files referenced by `deliverable_id` so execution agents
/// receive the relevant API docs and repo facts without guessing or extra reads.
pub fn describe_deliverable_explorations(dir: &std::path::Path, deliverable_id: &str) -> String {
    let Ok(deliverables) = crate::infra::harness::board::backlog::load_deliverables(dir) else {
        return String::new();
    };
    let Some(deliverable) = deliverables.iter().find(|d| d.id == deliverable_id) else {
        return String::new();
    };
    if deliverable.explorations.is_empty() {
        return String::new();
    }
    let pinned = crate::infra::harness::board::folders::pinned_explorations_dir(dir);
    let project = std::env::current_dir().unwrap_or_default();
    let mut section = String::new();
    let mut seen = Vec::new();
    for raw in &deliverable.explorations {
        let name = raw.trim();
        if !crate::infra::harness::board::backlog::is_plain_exploration_name(name) {
            continue;
        }
        if seen.iter().any(|v| v == name) {
            continue;
        }
        seen.push(name.to_string());
        let path = pinned.join(format!("{name}.md"));
        if path.parent() != Some(pinned.as_path()) {
            continue;
        }
        let Ok(body) = read_note(&path, &project) else {
            continue;
        };
        if section.is_empty() {
            section.push_str("\n## Referenced explorations\n");
        }
        let header = format!("\n### explorations/pinned/{name}.md\n\n");
        let remaining = MAX_REFERENCED_EXPLORATIONS_BYTES.saturating_sub(section.len());
        if remaining <= header.len() {
            section
                .push_str("\n[remaining referenced explorations omitted to fit context budget]\n");
            break;
        }
        section.push_str(&header);
        let budget = remaining - header.len();
        if body.len() <= budget {
            section.push_str(&body);
            if !body.ends_with('\n') {
                section.push('\n');
            }
        } else {
            let mut cut = budget;
            while !body.is_char_boundary(cut) {
                cut -= 1;
            }
            section.push_str(&body[..cut]);
            section.push_str("\n[truncated]\n");
            break;
        }
    }
    section
}
