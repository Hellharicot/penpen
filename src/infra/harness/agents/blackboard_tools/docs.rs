use crate::infra::harness::board::state::write_body;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs::read_to_string;

fn is_document_still_draft(dir: &std::path::Path, file: &str) -> bool {
    use crate::infra::harness::board::state::{
        Gate, Status, Verdict, audit_state, simple_state, state_path,
    };
    if !state_path(dir).is_file() {
        return false;
    }
    match file {
        "audit.md" => audit_state(dir)
            .is_ok_and(|s| s.verdict == Some(Verdict::Pending) && s.gate == Some(Gate::Pending)),
        "review.md" => simple_state(dir, file).is_ok_and(|s| s.verdict == Some(Verdict::Pending)),
        "architecture.md" => simple_state(dir, file).is_ok_and(|s| s.status == Some(Status::Draft)),
        _ => false,
    }
}

fn is_template_content(file: &str, content: &str) -> bool {
    let Some(stem) = file.strip_suffix(".md") else {
        return false;
    };
    let Ok(template) = crate::infra::harness::board::setup::blackboard_file_content(stem, "")
    else {
        return false;
    };
    content.trim() == template.trim()
}

fn is_template_document(dir: &std::path::Path, file: &str, content: &str) -> bool {
    is_document_still_draft(dir, file) && is_template_content(file, content)
}

fn is_increment_architecture_draft(root_dir: &std::path::Path, increment: &str) -> bool {
    if crate::infra::harness::board::increments::get(root_dir, increment)
        .is_ok_and(|inc| inc.planned)
    {
        return false;
    }
    if crate::infra::harness::board::increments::planning_id(
        &crate::infra::harness::runtime::actor::capture(),
        root_dir,
    )
    .ok()
    .flatten()
    .as_deref()
        != Some(increment)
    {
        return false;
    }
    is_document_still_draft(root_dir, "architecture.md")
}

fn template_document_response(file: &str) -> Value {
    json!({
        "file": file,
        "status": "template",
        "note": format!("`{file}` still contains only its initial template and has not been written yet. Continue with the available documents."),
    })
}

pub(super) fn maybe_increment_template_response(
    dir: &std::path::Path,
    folder: &std::path::Path,
    increment: &str,
    tool: &str,
    file: &str,
) -> Result<Option<Value>> {
    if tool != "read_architecture" || !is_increment_architecture_draft(dir, increment) {
        return Ok(None);
    }
    let path = folder.join(file);
    let content =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    if !is_template_content(file, &content) {
        return Ok(None);
    }
    let mut output = template_document_response(file);
    output["increment"] = increment.into();
    Ok(Some(output))
}

pub(super) fn eval_read_deliverable_in(dir: &std::path::Path) -> Result<Value> {
    let id = match crate::infra::harness::agents::control::summarized_deliverable() {
        Some(id) => id,
        None => crate::infra::harness::board::run::building_deliverable(dir)?
            .ok_or_else(|| anyhow::anyhow!("No deliverable is currently building"))?,
    };
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let deliverable = deliverables
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.toml`"))?;
    let tasks = crate::infra::harness::board::backlog::load_backlog(dir)?;
    let status: serde_json::Map<String, Value> = tasks
        .iter()
        .filter(|t| t.deliverable == id)
        .map(|t| (t.id.clone(), t.status().as_str().into()))
        .collect();
    let content = crate::infra::harness::board::backlog::deliverables_text(&[deliverable])?;
    Ok(json!({
        "file": crate::infra::harness::board::backlog::BACKLOG_FILE,
        "deliverable": id,
        "content": content,
        "status": status,
    }))
}

pub(super) fn eval_read_increment_in(dir: &std::path::Path) -> Result<Value> {
    let Some(id) = crate::infra::harness::board::increments::planning_id(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
    )?
    else {
        return Ok(json!({"missing": "No increment yet: the specs were never locked."}));
    };
    let increment = crate::infra::harness::board::increments::get(dir, &id)?;
    Ok(json!({
        "increment": increment.id,
        "previous": increment.previous,
        "added": increment.added,
        "changed": increment.changed,
        "removed": increment.removed,
        "summary": increment.describe(),
    }))
}

pub(super) fn eval_read_document_in(
    dir: &std::path::Path,
    path: &std::path::Path,
    file: &str,
    tool: &str,
) -> Result<Value> {
    if !path.exists() {
        let phase =
            crate::infra::harness::board::state::blackboard_file_phase(file).unwrap_or("unknown");
        return Ok(json!({
            "file": file,
            "status": "not_created_yet",
            "phase": phase,
            "note": format!(
                "`{file}` has not been created yet — it will be created automatically on entering {phase}. Do not block on it: continue with the available documents."
            ),
        }));
    }
    let content =
        read_to_string(path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    if is_template_document(dir, file, &content) {
        return Ok(template_document_response(file));
    }
    if tool != "read_tasks" {
        return Ok(json!({"file": file, "content": content}));
    }
    // The plan does not say what happened to its tasks or deliverables.
    let tasks = crate::infra::harness::board::backlog::load_backlog(dir)?;
    let status: serde_json::Map<String, Value> = tasks
        .iter()
        .map(|t| (t.id.clone(), t.status().as_str().into()))
        .collect();
    let all_deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let runs = crate::infra::harness::board::run::load_deliverable_runs(dir)?;
    let deliverables: serde_json::Map<String, Value> = all_deliverables
        .iter()
        .map(|d| {
            let st = runs.get(&d.id).map(|r| r.status).unwrap_or_default();
            (d.id.clone(), st.as_str().into())
        })
        .collect();
    Ok(json!({
        "file": file,
        "content": content,
        "status": status,
        "deliverables": deliverables,
    }))
}

pub(super) fn eval_write_document_in(
    dir: &std::path::Path,
    path: &std::path::Path,
    file: &str,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
    if !path.exists() {
        let phase =
            crate::infra::harness::board::state::blackboard_file_phase(file).unwrap_or("unknown");
        bail!(
            "`{file}` has not been created yet — it is initialized automatically on entering {phase} (`:plan` command). Do not try to create it yourself."
        );
    }
    let body = arguments
        .get("body")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `body` for {tool}"))?;
    let parent = path.parent().unwrap_or(dir);
    let file_name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    write_body(parent, &file_name, body)
        .with_context(|| format!("Unable to write body of `{}`", path.display()))?;
    Ok(json!({"file": file, "status": "written", "state": "preserved"}))
}
