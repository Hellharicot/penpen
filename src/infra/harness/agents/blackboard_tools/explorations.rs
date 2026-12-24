use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs::read_to_string;

pub(super) const MAX_REFERENCED_EXPLORATIONS_BYTES: usize = 16 * 1024;

/// Without `name`, a write creates the next `explorations-N.md` and a read returns all `.md`
/// files (or only a lightweight index when `list_only` is true). With `name`, both target
/// that single file. When `durable` is true on write, the file goes into `explorations/pinned/`
/// and survives phase and task transitions.
fn read_single_exploration(
    explorations: &std::path::Path,
    pinned: &std::path::Path,
    name: &str,
    requested_durable: Option<bool>,
) -> Result<Value> {
    let ephemeral_path = explorations.join(format!("{name}.md"));
    let pinned_path = pinned.join(format!("{name}.md"));
    let (path, label, durable) = match requested_durable {
        Some(true) if pinned_path.exists() => {
            (pinned_path, format!("explorations/pinned/{name}.md"), true)
        }
        Some(true) => bail!("`explorations/pinned/{name}.md` does not exist yet."),
        Some(false) | None if ephemeral_path.exists() => {
            (ephemeral_path, format!("explorations/{name}.md"), false)
        }
        None if pinned_path.exists() => {
            (pinned_path, format!("explorations/pinned/{name}.md"), true)
        }
        Some(false) | None => bail!("`explorations/{name}.md` does not exist yet."),
    };
    let content =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    Ok(json!({"file": label, "name": name, "durable": durable, "content": content}))
}

fn collect_exploration_entries(
    explorations: &std::path::Path,
    pinned: &std::path::Path,
    include_durable: bool,
) -> Result<Vec<(std::path::PathBuf, String, bool)>> {
    let mut entries: Vec<(std::path::PathBuf, String, bool)> = list_md_files(explorations)?
        .into_iter()
        .map(|p| {
            let label = p.file_name().unwrap().to_string_lossy().to_string();
            (p, label, false)
        })
        .collect();
    if include_durable && pinned != explorations && pinned.is_dir() {
        entries.extend(list_md_files(pinned)?.into_iter().map(|p| {
            let label = format!("pinned/{}", p.file_name().unwrap().to_string_lossy());
            (p, label, true)
        }));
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

fn next_exploration_filename(explorations: &std::path::Path, pinned: &std::path::Path) -> String {
    let mut max_n = 0usize;
    for dir_to_scan in [explorations, pinned] {
        for entry in std::fs::read_dir(dir_to_scan)
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Some(fname) = entry.file_name().to_str()
                && let Some(rest) = fname
                    .strip_prefix("explorations-")
                    .and_then(|r| r.strip_suffix(".md"))
                && let Ok(n) = rest.parse::<usize>()
            {
                max_n = max_n.max(n);
            }
        }
    }
    format!("explorations-{}.md", max_n + 1)
}

fn read_exploration_in(
    explorations: &std::path::Path,
    pinned: &std::path::Path,
    name: Option<&str>,
    arguments: &Value,
) -> Result<Value> {
    std::fs::create_dir_all(explorations)
        .with_context(|| format!("Unable to create `{}`", explorations.display()))?;
    if let Some(n) = name {
        let requested_durable = arguments.get("durable").and_then(|v| v.as_bool());
        return read_single_exploration(explorations, pinned, n, requested_durable);
    }
    let include_durable = arguments
        .get("include_durable")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let entries = collect_exploration_entries(explorations, pinned, include_durable)?;
    let file_names: Vec<String> = entries.iter().map(|(_, label, _)| label.clone()).collect();
    if arguments
        .get("list_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        let index = build_exploration_index(&entries)?;
        return Ok(json!({"file": "explorations/", "files": file_names, "index": index}));
    }
    let mut content = String::new();
    for (p, label, _) in &entries {
        let body =
            read_to_string(p).with_context(|| format!("Unable to read `{}`", p.display()))?;
        content.push_str(&format!("## {label}\n\n{body}"));
        if !body.ends_with('\n') {
            content.push('\n');
        }
        content.push('\n');
    }
    Ok(json!({"file": "explorations/", "files": file_names, "content": content}))
}

fn write_exploration_in(
    explorations: &std::path::Path,
    pinned: &std::path::Path,
    name: Option<&str>,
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
    let target_dir = if durable { pinned } else { explorations };
    std::fs::create_dir_all(target_dir)
        .with_context(|| format!("Unable to create `{}`", target_dir.display()))?;
    let file_name = match name {
        Some(n) => format!("{n}.md"),
        None => next_exploration_filename(explorations, pinned),
    };
    let path = target_dir.join(&file_name);
    std::fs::write(&path, body.trim_start_matches('\n'))
        .with_context(|| format!("Unable to write `{}`", path.display()))?;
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
    let explorations = crate::infra::harness::board::folders::explorations_dir(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
    );
    let pinned = crate::infra::harness::board::folders::pinned_explorations_dir(dir);
    let name = arguments.get("name").and_then(|v| v.as_str());
    if let Some(n) = name
        && (n.contains('/') || n.contains("..") || n.is_empty())
    {
        bail!("Invalid `name` for {tool}: must be a plain file name without `/` or `..`");
    }
    if tool == "read_exploration" {
        read_exploration_in(&explorations, &pinned, name, arguments)
    } else {
        write_exploration_in(&explorations, &pinned, name, tool, arguments)
    }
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

/// Snapshot of durable exploration contents (`explorations/pinned/*.md`), used to detect
/// durable notes written or updated during a single `ask_explorer` turn.
pub fn snapshot_pinned_explorations(
    dir: &std::path::Path,
) -> std::collections::BTreeMap<String, String> {
    let pinned = crate::infra::harness::board::folders::pinned_explorations_dir(dir);
    let Ok(files) = list_md_files(&pinned) else {
        return std::collections::BTreeMap::new();
    };
    files
        .into_iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().to_string();
            let body = read_to_string(&p).ok()?;
            Some((name, body))
        })
        .collect()
}

/// Returns ephemeral explorations plus any durable exploration added or changed since `before`.
pub fn read_explorations_for_reply(
    dir: &std::path::Path,
    before: &std::collections::BTreeMap<String, String>,
) -> Result<Option<Value>> {
    let mut out =
        eval_exploration_tool_in(dir, "read_exploration", &json!({"include_durable": false}))?;
    let after = snapshot_pinned_explorations(dir);
    let mut files = out["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect::<Vec<_>>();
    let mut content = out["content"].as_str().unwrap_or_default().to_string();
    for (name, body) in after {
        if before.get(&name).map(String::as_str) == Some(body.as_str()) {
            continue;
        }
        files.push(format!("pinned/{name}"));
        content.push_str(&format!("## pinned/{name}\n\n{body}"));
        if !body.ends_with('\n') {
            content.push('\n');
        }
        content.push('\n');
    }
    out["files"] = json!(files);
    out["content"] = json!(content);
    Ok(Some(out))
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
        let Ok(body) = read_to_string(&path) else {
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
