//! The tools that read and write the blackboard. They only write Markdown bodies:
//! the locks live in `state.yaml`, which belongs to the harness.
use crate::infra::harness::board::state::write_body;
use crate::infra::harness::workspace::project::project_harness_dir;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use std::fs::read_to_string;

pub const BLACKBOARD_TOOLS: [&str; 29] = [
    "read_spec",
    "read_specs",
    "add_spec",
    "update_spec",
    "remove_spec",
    "read_audit",
    "read_review",
    "read_exploration",
    "read_fix",
    "read_architecture",
    "read_tasks",
    "read_deliverable",
    "read_task",
    "update_task",
    "remove_task",
    "note_task",
    "add_deliverable",
    "update_deliverable",
    "remove_deliverable",
    "write_audit",
    "write_review",
    "write_exploration",
    "write_fix",
    "write_architecture",
    "write_outline",
    "read_execution",
    "read_inbox",
    "resolve_gap",
    "read_increment",
];

pub fn is_blackboard_tool(name: &str) -> bool {
    BLACKBOARD_TOOLS.contains(&name)
}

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

fn blackboard_file(tool: &str) -> Result<&'static str> {
    match tool {
        "read_audit" | "write_audit" => Ok("audit.md"),
        "read_review" | "write_review" => Ok("review.md"),
        "read_exploration" | "write_exploration" => bail!("exploration tools handled separately"),
        "read_fix" | "write_fix" => bail!("fix tools handled separately"),
        "read_execution" => bail!("read_execution handled separately"),
        "read_inbox" | "resolve_gap" => bail!("inbox tools handled separately"),
        "read_increment" => bail!("read_increment handled separately"),
        "read_architecture" | "write_architecture" => Ok("architecture.md"),
        "read_tasks" => Ok(crate::infra::harness::board::backlog::BACKLOG_FILE),
        "read_deliverable" => bail!("read_deliverable handled separately"),
        "read_task" | "update_task" | "remove_task" | "note_task" | "add_deliverable"
        | "update_deliverable" | "remove_deliverable" => {
            bail!("task tool handled separately")
        }
        "read_spec" | "read_specs" | "add_spec" | "update_spec" | "remove_spec" => {
            bail!("specs tool handled separately")
        }
        "write_outline" => bail!("write_outline handled separately"),
        other => bail!("Not a blackboard tool: {other}"),
    }
}

fn eval_blackboard_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    eval_blackboard_tool_in_with_role(dir, tool, arguments, None)
}

fn eval_read_deliverable_in(dir: &std::path::Path) -> Result<Value> {
    let id = crate::infra::harness::board::run::building_deliverable(dir)?
        .ok_or_else(|| anyhow::anyhow!("No deliverable is currently building"))?;
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let deliverable = deliverables
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(|| anyhow::anyhow!("Deliverable `{id}` not found in `backlog.yaml`"))?;
    let tasks = crate::infra::harness::board::backlog::load_backlog(dir)?;
    let status: serde_json::Map<String, Value> = tasks
        .iter()
        .filter(|t| t.deliverable == id)
        .map(|t| (t.id.clone(), t.status().as_str().into()))
        .collect();
    let content =
        serde_yaml_ng::to_string(&deliverable).context("Unable to format current deliverable")?;
    Ok(json!({
        "file": crate::infra::harness::board::backlog::BACKLOG_FILE,
        "deliverable": id,
        "content": content,
        "status": status,
    }))
}

fn eval_read_increment_in(dir: &std::path::Path) -> Result<Value> {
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

fn eval_read_document_in(
    dir: &std::path::Path,
    path: &std::path::Path,
    file: &str,
    tool: &str,
) -> Result<Value> {
    if !path.exists() {
        let phase =
            crate::infra::harness::board::state::blackboard_file_phase(file).unwrap_or("unknown");
        bail!(
            "`{file}` has not been created yet — it will be created automatically on entering {phase}. Do not block on it: continue with the available documents."
        );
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

fn eval_write_document_in(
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

fn eval_blackboard_tool_in_with_role(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
    role: Option<&str>,
) -> Result<Value> {
    if tool == "read_deliverable" {
        return eval_read_deliverable_in(dir);
    }
    if matches!(
        tool,
        "read_spec" | "read_specs" | "add_spec" | "update_spec" | "remove_spec"
    ) {
        return eval_specs_tool_in(dir, tool, arguments);
    }
    if matches!(
        tool,
        "read_task"
            | "update_task"
            | "remove_task"
            | "note_task"
            | "add_deliverable"
            | "update_deliverable"
            | "remove_deliverable"
    ) {
        return eval_tasks_tool_in(dir, tool, arguments, role);
    }
    if matches!(tool, "read_exploration" | "write_exploration") {
        return eval_exploration_tool_in(dir, tool, arguments);
    }
    if matches!(tool, "read_fix" | "write_fix") {
        return eval_fix_tool_in(dir, tool, arguments);
    }
    if tool == "read_execution" {
        return eval_read_execution_in(dir, arguments);
    }
    if tool == "read_increment" {
        return eval_read_increment_in(dir);
    }
    if matches!(tool, "read_inbox" | "resolve_gap") {
        return eval_inbox_tool_in(dir, tool, arguments);
    }
    if matches!(tool, "read_review" | "write_review")
        && let Some(id) = crate::infra::harness::board::run::reviewing_deliverable(dir)?
    {
        return eval_deliverable_review_in(dir, &id, tool, arguments);
    }
    if tool == "write_outline" {
        let project = std::env::current_dir().context("Unable to read current directory")?;
        return crate::infra::harness::agents::outline::eval_write_outline(
            dir, &project, arguments,
        );
    }
    let file = blackboard_file(tool)?;
    let path = crate::infra::harness::board::increments::document_path(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        file,
    );

    if tool == "read_audit"
        && crate::infra::harness::board::state::audit_state(dir)?.gate
            == Some(crate::infra::harness::board::state::Gate::Skipped)
    {
        // The file, if any, is of earlier specs.
        return Ok(json!({
            "file": file,
            "skipped": "The user skipped the audit: these specs have none. Go on with the other documents.",
        }));
    }
    if tool.starts_with("read_") {
        eval_read_document_in(dir, &path, file, tool)
    } else {
        eval_write_document_in(dir, &path, file, tool, arguments)
    }
}

fn eval_specs_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    use crate::infra::harness::board::specs as hs;
    let str_arg = |name: &str| -> Result<String> {
        arguments
            .get(name)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| anyhow::anyhow!("Missing required parameter `{name}` for {tool}"))
    };
    let opt_str_arg = |name: &str| -> Option<String> {
        arguments
            .get(name)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    let list_arg = |name: &str| -> Vec<String> {
        arguments
            .get(name)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let obj_json = |o: &hs::SpecObjective| {
        json!({
            "id": o.id,
            "title": o.title,
            "given": o.given,
            "when": o.when,
            "then": o.then,
            "examples": o.examples,
            "covers": o.covers,
        })
    };
    match tool {
        "add_spec" => {
            let id = hs::add_spec(
                dir,
                &str_arg("title")?,
                &str_arg("given")?,
                &str_arg("when")?,
                &str_arg("then")?,
                &list_arg("examples"),
                &list_arg("covers"),
            )?;
            Ok(json!({"tool": tool, "file": hs::SPECS_FILE, "id": id, "status": "added"}))
        }
        "update_spec" => {
            let id = str_arg("id")?;
            let opt_list_arg = |name: &str| arguments.get(name)?.as_array().map(|_| list_arg(name));
            hs::update_spec(
                dir,
                &id,
                opt_str_arg("title").as_deref(),
                opt_str_arg("given").as_deref(),
                opt_str_arg("when").as_deref(),
                opt_str_arg("then").as_deref(),
                opt_list_arg("examples").as_deref(),
                opt_list_arg("covers").as_deref(),
            )?;
            Ok(json!({"tool": tool, "file": hs::SPECS_FILE, "id": id, "status": "updated"}))
        }
        "remove_spec" => {
            let id = str_arg("id")?;
            hs::remove_spec(dir, &id)?;
            Ok(json!({"tool": tool, "file": hs::SPECS_FILE, "id": id, "status": "removed"}))
        }
        "read_spec" => {
            let id = str_arg("id")?;
            let obj = hs::read_spec(dir, &id)?;
            Ok(json!({"tool": tool, "file": hs::SPECS_FILE, "objective": obj_json(&obj)}))
        }
        "read_specs" => {
            let objectives = hs::read_specs(dir)?;
            Ok(json!({
                "tool": tool,
                "file": hs::SPECS_FILE,
                "objectives": objectives.iter().map(obj_json).collect::<Vec<_>>(),
            }))
        }
        other => bail!("Not a specs tool: {other}"),
    }
}

pub(crate) fn ensure_lead_deliverable_scope(
    dir: &std::path::Path,
    role: Option<&str>,
    deliverable_id: &str,
) -> Result<()> {
    if role.map(|r| r.strip_prefix('_').unwrap_or(r)) == Some("lead")
        && let Some(active) = crate::infra::harness::board::run::building_deliverable(dir)?
        && deliverable_id != active
    {
        bail!("Deliverable `{deliverable_id}` is outside the current deliverable `{active}`");
    }
    Ok(())
}

/// Strictly validates and parses JSON arguments for `update_task`.
pub(crate) fn parse_update_task_args(
    arguments: &Value,
) -> Result<(String, crate::infra::harness::board::backlog::TaskChange)> {
    const ALLOWED: [&str; 8] = [
        "task_id",
        "title",
        "description",
        "depends_on",
        "covers",
        "oracle",
        "notes",
        "validation_only",
    ];
    let obj = arguments
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("`update_task` arguments must be a JSON object"))?;
    let unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !ALLOWED.contains(k))
        .collect();
    if !unknown.is_empty() {
        bail!(
            "Unknown parameter(s) for `update_task`: {} (allowed: {})",
            unknown.join(", "),
            ALLOWED.join(", ")
        );
    }
    let id = obj
        .get("task_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `task_id` for update_task"))?;
    let opt_str = |name: &str| -> Result<Option<String>> {
        match obj.get(name) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => bail!("Parameter `{name}` for `update_task` must be a string"),
        }
    };
    let opt_vec = |name: &str| -> Result<Option<Vec<String>>> { parse_opt_string_vec(obj, name) };
    let opt_bool = |name: &str| -> Result<Option<bool>> {
        match obj.get(name) {
            None => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => bail!("Parameter `{name}` for `update_task` must be a boolean"),
        }
    };
    let change = crate::infra::harness::board::backlog::TaskChange {
        title: opt_str("title")?,
        description: opt_str("description")?,
        depends_on: opt_vec("depends_on")?,
        covers: opt_vec("covers")?,
        notes: opt_str("notes")?,
        oracle: opt_str("oracle")?,
        validation_only: opt_bool("validation_only")?,
    };
    Ok((id, change))
}

/// Every write requires `architecture: APPROVED`, set by `finish_architecture`.
fn req_str_arg(arguments: &Value, tool: &str, name: &str) -> Result<String> {
    arguments
        .get(name)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `{name}` for {tool}"))
}

fn opt_str_arg(arguments: &Value, name: &str) -> Option<String> {
    arguments
        .get(name)
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn opt_vec_arg(arguments: &Value, name: &str) -> Option<Vec<String>> {
    arguments.get(name).and_then(|v| v.as_array()).map(|a| {
        a.iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect::<Vec<_>>()
    })
}

fn opt_strict_str_vec_arg(
    arguments: &Value,
    tool: &str,
    name: &str,
) -> Result<Option<Vec<String>>> {
    let Some(val) = arguments.get(name) else {
        return Ok(None);
    };
    let Some(arr) = val.as_array() else {
        bail!("Parameter `{name}` for {tool} must be an array of strings");
    };
    let mut out = Vec::with_capacity(arr.len());
    for elem in arr {
        let Some(s) = elem.as_str() else {
            bail!("Parameter `{name}` for {tool} must contain only strings");
        };
        out.push(s.to_string());
    }
    Ok(Some(out))
}

fn task_to_json(t: &crate::infra::harness::board::backlog::BacklogTask) -> Value {
    json!({
        "id": t.id,
        "title": t.title,
        "description": t.description,
        "oracle": t.oracle,
        "deliverable": t.deliverable,
        "status": t.status().as_str(),
        "depends_on": t.depends_on,
        "covers": t.covers,
        "notes": t.notes,
        "validation_only": t.validation_only,
        "lead_notes": t.run.lead_notes,
        "history": t.run.history,
        "outline": t.run.outline,
    })
}

fn eval_deliverable_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    use crate::infra::harness::agents::control::{
        architecture_approved, architecture_approved_for_deliverable,
    };
    use crate::infra::harness::board::backlog as hb;
    let file = hb::BACKLOG_FILE;
    if tool == "add_deliverable" {
        if !architecture_approved(dir)? {
            bail!(
                "`{tool}` locked: requires `architecture: APPROVED` in `state.yaml` (call `finish_architecture` after `write_architecture`)"
            );
        }
        let deliverable = hb::Deliverable {
            title: opt_str_arg(arguments, "title").unwrap_or_default(),
            description: opt_str_arg(arguments, "description").unwrap_or_default(),
            covers: opt_vec_arg(arguments, "covers").unwrap_or_default(),
            depends_on: opt_vec_arg(arguments, "depends_on").unwrap_or_default(),
            explorations: opt_strict_str_vec_arg(arguments, tool, "explorations")?
                .unwrap_or_default(),
            acceptance: opt_str_arg(arguments, "acceptance").unwrap_or_default(),
            commit_type: opt_str_arg(arguments, "type").unwrap_or_default(),
            scope: opt_str_arg(arguments, "scope").unwrap_or_default(),
            removes: opt_vec_arg(arguments, "removes").unwrap_or_default(),
            ..Default::default()
        };
        let id = hb::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            deliverable,
        )?;
        return Ok(json!({"tool": tool, "file": file, "deliverable": id, "status": "added"}));
    }
    let id = req_str_arg(arguments, tool, "deliverable")?;
    if !architecture_approved_for_deliverable(dir, &id)? {
        bail!(
            "`{tool}` locked: requires `architecture: APPROVED` in `state.yaml` (call `finish_architecture` after `write_architecture`)"
        );
    }
    if tool == "remove_deliverable" {
        hb::remove_deliverable(&crate::infra::harness::runtime::actor::capture(), dir, &id)?;
        return Ok(json!({"tool": tool, "file": file, "deliverable": id, "status": "removed"}));
    }
    let change = hb::DeliverableChange {
        title: opt_str_arg(arguments, "title"),
        description: opt_str_arg(arguments, "description"),
        covers: opt_vec_arg(arguments, "covers"),
        depends_on: opt_vec_arg(arguments, "depends_on"),
        explorations: opt_strict_str_vec_arg(arguments, tool, "explorations")?,
        acceptance: opt_str_arg(arguments, "acceptance"),
        commit_type: opt_str_arg(arguments, "type"),
        scope: opt_str_arg(arguments, "scope"),
        removes: opt_vec_arg(arguments, "removes"),
    };
    hb::update_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        &id,
        change,
    )?;
    Ok(json!({"tool": tool, "file": file, "deliverable": id, "status": "updated"}))
}

fn eval_tasks_tool_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
    role: Option<&str>,
) -> Result<Value> {
    use crate::infra::harness::agents::control::architecture_approved_for_task;
    use crate::infra::harness::board::backlog as hb;
    match tool {
        "read_task" => {
            let id = req_str_arg(arguments, tool, "task_id")?;
            let task = hb::read_task(dir, &id)?;
            ensure_lead_deliverable_scope(dir, role, &task.deliverable)?;
            Ok(json!({"tool": tool, "file": hb::BACKLOG_FILE, "task": task_to_json(&task)}))
        }
        "update_task" => {
            let (id, change) = parse_update_task_args(arguments)?;
            if !architecture_approved_for_task(dir, &id)? {
                bail!(
                    "`update_task` locked: requires `architecture: APPROVED` in `state.yaml` (call `finish_architecture` after `write_architecture`)"
                );
            }
            let changed = hb::update_task(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                &id,
                change,
            )?;
            let status = if changed.is_empty() {
                "unchanged"
            } else {
                "updated"
            };
            Ok(json!({
                "tool": tool,
                "file": hb::BACKLOG_FILE,
                "task_id": id,
                "status": status,
                "changed": changed,
            }))
        }
        "remove_task" => {
            let id = req_str_arg(arguments, tool, "task_id")?;
            if !architecture_approved_for_task(dir, &id)? {
                bail!(
                    "`remove_task` locked: requires `architecture: APPROVED` in `state.yaml` (call `finish_architecture` after `write_architecture`)"
                );
            }
            hb::remove_task(&crate::infra::harness::runtime::actor::capture(), dir, &id)?;
            Ok(json!({"tool": tool, "file": hb::BACKLOG_FILE, "task_id": id, "status": "removed"}))
        }
        "add_deliverable" | "update_deliverable" | "remove_deliverable" => {
            eval_deliverable_tool_in(dir, tool, arguments)
        }
        "note_task" => {
            let id = req_str_arg(arguments, tool, "task_id")?;
            let notes = opt_str_arg(arguments, "notes").unwrap_or_default();
            let task = hb::read_task(dir, &id)?;
            ensure_lead_deliverable_scope(dir, role, &task.deliverable)?;
            crate::infra::harness::board::run::set_lead_notes(dir, &id, &notes)?;
            Ok(
                json!({"tool": tool, "file": crate::infra::harness::board::run::RUN_FILE, "task_id": id, "status": "noted"}),
            )
        }
        other => bail!("Not a task tool: {other}"),
    }
}

/// `fix.md` of the deliverable that is building.
fn eval_fix_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    let file = crate::infra::harness::board::folders::fix_file(dir);
    let path = dir.join(&file);
    if tool == "read_fix" {
        if !path.exists() {
            return Ok(json!({"file": file, "missing": "No fix has been written yet."}));
        }
        let content = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        return Ok(json!({"file": file, "content": content}));
    }
    let body = arguments["body"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `body` for {tool}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Unable to create `{}`", parent.display()))?;
    }
    write_body(dir, &file, body).with_context(|| format!("Unable to write `{file}`"))?;
    Ok(json!({"file": file, "status": "written"}))
}

/// The review of the deliverable under review, in its folder.
fn eval_deliverable_review_in(
    dir: &std::path::Path,
    id: &str,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
    let file = crate::infra::harness::board::folders::review_file(id);
    let path = dir.join(&file);
    if tool == "read_review" {
        if !path.exists() {
            return Ok(
                json!({"file": file, "missing": format!("{id} has no review yet: this is its first.")}),
            );
        }
        let content = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        return Ok(json!({"file": file, "content": content}));
    }
    let body = arguments["body"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `body` for {tool}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Unable to create `{}`", parent.display()))?;
    }
    write_body(dir, &file, body).with_context(|| format!("Unable to write `{file}`"))?;
    Ok(json!({"file": file, "status": "written"}))
}

/// The spec gaps that the reviews found, for the specifier.
fn eval_inbox_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    use crate::infra::harness::board::inbox::{INBOX_FILE, load_gaps, resolve_gap};
    if tool == "read_inbox" {
        let gaps = load_gaps(dir)?;
        let gaps: Vec<Value> = gaps
            .iter()
            .map(|v| json!({"id": v.id, "from": v.from, "gap": v.gap}))
            .collect();
        return Ok(json!({"file": INBOX_FILE, "gaps": gaps}));
    }
    let id = arguments["id"].as_str().unwrap_or_default().trim();
    let gap = resolve_gap(dir, id)?;
    Ok(json!({"file": INBOX_FILE, "resolved": gap.id}))
}

/// The summary of one deliverable, or which ones have one.
fn eval_read_execution_in(dir: &std::path::Path, arguments: &Value) -> Result<Value> {
    use crate::infra::harness::board::folders::execution_file;
    let id = arguments["deliverable"].as_str().unwrap_or_default().trim();
    if !id.is_empty() {
        let file = execution_file(id);
        let path = dir.join(&file);
        if !path.exists() {
            return Ok(json!({
                "file": file,
                "missing": format!("The lead writes it once {id} is built: there is none yet. Go on with the other documents."),
            }));
        }
        let content = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        return Ok(json!({"file": file, "content": content}));
    }
    let runs = crate::infra::harness::board::run::load_deliverable_runs(dir)?;
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let listed: Vec<Value> = deliverables
        .iter()
        .map(|d| {
            let status = runs.get(&d.id).map(|v| v.status).unwrap_or_default();
            let written = dir.join(execution_file(&d.id)).exists();
            json!({"deliverable": d.id, "title": d.title, "status": status.as_str(), "summary": written})
        })
        .collect();
    Ok(json!({
        "deliverables": listed,
        "next": "Each deliverable has its own summary: call `read_execution` with its `deliverable`.",
    }))
}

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

fn eval_exploration_tool_in(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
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

const MAX_REFERENCED_EXPLORATIONS_BYTES: usize = 16 * 1024;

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

/// `None` if `tool` is not a blackboard tool. `role` is the agent that calls it, such as
/// `dev`: the specs and the architecture it reads are those of the version it works on.
pub fn eval_blackboard_tool(
    tool: &str,
    arguments: &Value,
    role: Option<&str>,
) -> Result<Option<Value>> {
    if !is_blackboard_tool(tool) {
        return Ok(None);
    }
    let dir = project_harness_dir()?;
    Ok(Some(eval_versioned_in(&dir, tool, arguments, role)?))
}

fn eval_versioned_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
    role: Option<&str>,
) -> Result<Value> {
    if let Some(increment) = version_read_by(dir, tool, role)? {
        if tool.starts_with("write_")
            && crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Build
        {
            bail!("Approved increment `{increment}` is frozen; create follow-up work instead");
        }
        let folder = crate::infra::harness::board::increments::increment_folder(dir, &increment);
        let file = match tool {
            "read_architecture" | "write_architecture" => "architecture.md",
            _ => crate::infra::harness::board::specs::SPECS_FILE,
        };
        if folder.join(file).is_file() {
            if let Some(output) =
                maybe_increment_template_response(dir, &folder, &increment, tool, file)?
            {
                return Ok(output);
            }
            let mut output = eval_blackboard_tool_in(&folder, tool, arguments)?;
            output["increment"] = increment.into();
            return Ok(output);
        }
        if tool == "write_architecture"
            && crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Plan
        {
            crate::infra::harness::board::increments::ensure_increment_architecture(
                dir, &increment,
            )?;
            let mut output = eval_blackboard_tool_in(&folder, tool, arguments)?;
            output["increment"] = increment.into();
            return Ok(output);
        }
        if crate::infra::harness::board::increments::is_active_increment(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            &increment,
        )? {
            bail!(
                "Approved snapshot `{file}` is missing for `{increment}` at `{}`",
                folder.join(file).display()
            );
        }
    }
    eval_blackboard_tool_in_with_role(dir, tool, arguments, role)
}

fn parse_opt_string_vec(
    obj: &serde_json::Map<String, Value>,
    name: &str,
) -> Result<Option<Vec<String>>> {
    match obj.get(name) {
        None => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    bail!("Parameter `{name}` for `update_task` must be an array of strings");
                };
                out.push(s.to_string());
            }
            Ok(Some(out))
        }
        Some(_) => bail!("Parameter `{name}` for `update_task` must be an array of strings"),
    }
}

fn maybe_increment_template_response(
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

/// One version per read: the increment whose specs or architecture `role` reads, or
/// `None` for the live documents.
///
/// - The specifier drafts the live specs, and the planner writes the live architecture.
/// - The auditor, the planner and the backlogger design the current increment.
/// - Those who build or review a deliverable read the increment it was planned from. The
///   final review reads the last one planned.
pub fn version_read_by(
    dir: &std::path::Path,
    tool: &str,
    role: Option<&str>,
) -> Result<Option<String>> {
    use crate::infra::harness::board::increments::current;
    let role = role.unwrap_or_default();
    let is_specs = matches!(tool, "read_spec" | "read_specs");
    let is_architecture = matches!(tool, "read_architecture" | "write_architecture");
    if !is_specs && !is_architecture {
        return Ok(None);
    }
    // The explorer answers its caller:
    // - in Design, the live specs being drafted by `_specifier`;
    // - in Plan, the snapshotted increment specs for `_auditor`/`_planner`, and live `architecture.md`;
    // - in Build, the deliverable's increment.
    let lane = crate::infra::harness::lane::current();
    // Extraire le rôle après le préfixe `_` si présent
    let role = role.strip_prefix('_').unwrap_or(role);
    match role {
        // `_specifier` reads live specs directly (covered by `_ => Ok(None)`).
        "explorer" if lane == crate::infra::harness::lane::Lane::Design => Ok(None),
        "explorer" if lane == crate::infra::harness::lane::Lane::Plan => {
            Ok(crate::infra::harness::runtime::plan::active_increment()
                .or(current(dir)?.map(|v| v.id)))
        }
        "auditor" | "planner" => crate::infra::harness::board::increments::planning_id(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
        ),
        "backlogger" if lane == crate::infra::harness::lane::Lane::Plan => {
            crate::infra::harness::board::increments::planning_id(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
            )
        }
        "backlogger" | "outliner" | "dev" | "lead" | "explorer" | "fixer" | "reviewer"
        | "tester" => {
            let active = crate::infra::harness::board::run::building_deliverable(dir)?;
            let active = active.or(crate::infra::harness::board::run::reviewing_deliverable(
                dir,
            )?);
            if let Some(id) = active {
                let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
                let found = deliverables.into_iter().find(|d| d.id == id);
                let increment = found.map(|d| d.increment).filter(|v| !v.is_empty());
                if increment.is_some() {
                    return Ok(increment);
                }
            }
            if let Some(increment) = crate::infra::harness::runtime::build::final_review_increment()
            {
                return Ok(Some(increment));
            }
            Ok(crate::infra::harness::board::increments::last_planned(dir)?.map(|v| v.id))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::{eval_blackboard_tool_in, json, read_to_string};
    use crate::infra::harness::board::state::read_state_file;
    use crate::infra::harness::board::transitions::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn temp_harness_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-bb-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_on_missing_file_is_explicit_phase_error() {
        let dir = temp_harness_dir("read-missing");
        let err = eval_blackboard_tool_in(&dir, "read_audit", &json!({})).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("has not been created yet"), "err: {msg}");
        assert!(msg.contains("Phase 2"), "err: {msg}");
        assert!(msg.contains("Do not block on it"), "err: {msg}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_exploration_with_name_and_rejects_bad_names() {
        let dir = temp_harness_dir("write-exploration-name");
        let out = eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "x\n", "name": "my-research"}),
        )
        .unwrap();
        assert_eq!(out["file"], "explorations/my-research.md");
        assert!(dir.join("explorations/my-research.md").exists());
        let err = eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "x\n", "name": "../evil"}),
        )
        .unwrap_err();
        assert!(err.to_string().contains("Invalid `name`"), "err: {err}");
        let err =
            eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "a/b"})).unwrap_err();
        assert!(err.to_string().contains("Invalid `name`"), "err: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_exploration_includes_named_files_and_supports_list_only() {
        let dir = temp_harness_dir("read-exploration-named-index");
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "# Auto fact\n\ndetails auto\n"}),
        )
        .unwrap();
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "\n# Named fact\n\ndetails named\n", "name": "project-purpose"}),
        )
        .unwrap();

        let full = eval_blackboard_tool_in(&dir, "read_exploration", &json!({})).unwrap();
        assert_eq!(
            full["files"],
            json!(["explorations-1.md", "project-purpose.md"])
        );
        let content = full["content"].as_str().unwrap();
        assert!(content.contains("details auto"), "content: {content}");
        assert!(content.contains("details named"), "content: {content}");

        let index =
            eval_blackboard_tool_in(&dir, "read_exploration", &json!({"list_only": true})).unwrap();
        assert_eq!(
            index["files"],
            json!(["explorations-1.md", "project-purpose.md"])
        );
        assert!(index.get("content").is_none());
        assert_eq!(
            index["index"],
            json!([
                {"name": "explorations-1", "file": "explorations-1.md", "heading": "# Auto fact", "durable": false},
                {"name": "project-purpose", "file": "project-purpose.md", "heading": "# Named fact", "durable": false},
            ])
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn durable_explorations_survive_clear_and_respect_include_durable() {
        let dir = temp_harness_dir("durable-explorations");
        let w_eph = eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "# Temp\n\nephemeral detail\n", "name": "temp-note"}),
        )
        .unwrap();
        assert_eq!(w_eph["durable"], false);
        let w_dur = eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "# Repo rule\n\ndurable detail\n", "name": "repo-rule", "durable": true}),
        )
        .unwrap();
        assert_eq!(w_dur["file"], "explorations/pinned/repo-rule.md");
        assert_eq!(w_dur["durable"], true);

        // `include_durable: false` omits pinned files.
        let only_eph =
            eval_blackboard_tool_in(&dir, "read_exploration", &json!({"include_durable": false}))
                .unwrap();
        assert_eq!(only_eph["files"], json!(["temp-note.md"]));

        // Clearing removes ephemeral files and preserves pinned/ (and plan/).
        let plan_dir = crate::infra::harness::board::folders::plan_explorations_dir(&dir);
        fs::create_dir_all(&plan_dir).unwrap();
        fs::write(plan_dir.join("p.md"), "plan note").unwrap();
        crate::infra::harness::board::folders::clear_explorations(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
        );
        assert!(!dir.join("explorations/temp-note.md").exists());
        assert!(dir.join("explorations/pinned/repo-rule.md").exists());
        assert!(plan_dir.join("p.md").exists());

        // Reading by plain name falls back to pinned/, and listing shows it as durable.
        let by_name =
            eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "repo-rule"}))
                .unwrap();
        assert_eq!(by_name["file"], "explorations/pinned/repo-rule.md");
        assert_eq!(by_name["durable"], true);
        assert!(
            by_name["content"]
                .as_str()
                .unwrap()
                .contains("durable detail")
        );

        let index =
            eval_blackboard_tool_in(&dir, "read_exploration", &json!({"list_only": true})).unwrap();
        assert_eq!(index["files"], json!(["pinned/repo-rule.md"]));
        assert_eq!(
            index["index"],
            json!([{"name": "repo-rule", "file": "pinned/repo-rule.md", "heading": "# Repo rule", "durable": true}])
        );

        // Auto-named writes share a single counter across ephemeral and pinned folders.
        let auto_dur = eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "auto durable", "durable": true}),
        )
        .unwrap();
        assert_eq!(auto_dur["file"], "explorations/pinned/explorations-1.md");
        let auto_eph = eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"body": "auto ephemeral"}),
        )
        .unwrap();
        assert_eq!(auto_eph["file"], "explorations/explorations-2.md");

        // Explicit `durable` disambiguates custom-name collisions.
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"name": "shared", "body": "eph body", "durable": false}),
        )
        .unwrap();
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"name": "shared", "body": "dur body", "durable": true}),
        )
        .unwrap();
        let read_dur = eval_blackboard_tool_in(
            &dir,
            "read_exploration",
            &json!({"name": "shared", "durable": true}),
        )
        .unwrap();
        assert_eq!(read_dur["content"], "dur body");
        let read_eph = eval_blackboard_tool_in(
            &dir,
            "read_exploration",
            &json!({"name": "shared", "durable": false}),
        )
        .unwrap();
        assert_eq!(read_eph["content"], "eph body");

        // `read_explorations_for_reply` excludes pre-existing durable notes but includes newly written ones.
        let before = super::snapshot_pinned_explorations(&dir);
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"name": "new-durable", "body": "fresh durable fact", "durable": true}),
        )
        .unwrap();
        let reply_docs = super::read_explorations_for_reply(&dir, &before)
            .unwrap()
            .unwrap();
        let reply_content = reply_docs["content"].as_str().unwrap();
        assert!(reply_content.contains("fresh durable fact"));
        assert!(!reply_content.contains("durable detail"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn deliverable_explorations_inject_pinned_notes() {
        let dir = temp_harness_dir("deliv-explorations");
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"name": "crossterm-api", "body": "SetCursorStyle emits DECSCUSR", "durable": true}),
        )
        .unwrap();
        let d_id = crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            crate::infra::harness::board::backlog::Deliverable {
                title: "Cursor sync".into(),
                covers: vec!["OBJ-1".into()],
                explorations: vec![
                    "pinned/crossterm-api.md".into(),
                    "crossterm-api".into(),
                    "missing".into(),
                ],
                acceptance: "cargo test cursor".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let section = super::describe_deliverable_explorations(&dir, &d_id);
        assert!(section.contains("### explorations/pinned/crossterm-api.md"));
        assert!(section.contains("SetCursorStyle emits DECSCUSR"));
        assert_eq!(section.matches("crossterm-api.md").count(), 1);
        assert!(!section.contains("missing"));
        let err = crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            crate::infra::harness::board::backlog::Deliverable {
                title: "Bad ref".into(),
                explorations: vec!["../secret".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("Invalid exploration name"));
        let win_err = crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            crate::infra::harness::board::backlog::Deliverable {
                title: "Win prefix".into(),
                explorations: vec!["C:outside".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(win_err.to_string().contains("Invalid exploration name"));

        // Strict argument parsing rejects malformed `explorations` without clearing existing values.
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            &[("status", "APPROVED")],
        )
        .unwrap();
        let bad_type = eval_blackboard_tool_in(
            &dir,
            "update_deliverable",
            &json!({"deliverable": d_id, "explorations": "crossterm-api"}),
        );
        assert!(bad_type.is_err());
        let bad_elem = eval_blackboard_tool_in(
            &dir,
            "update_deliverable",
            &json!({"deliverable": d_id, "explorations": [42]}),
        );
        assert!(bad_elem.is_err());
        assert_eq!(
            crate::infra::harness::board::backlog::load_deliverables(&dir).unwrap()[0].explorations,
            vec!["crossterm-api".to_string(), "missing".to_string()]
        );

        // Single-suffix normalization preserves `foo.md` when given `foo.md.md`.
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"name": "double.md", "body": "exact suffix", "durable": true}),
        )
        .unwrap();
        eval_blackboard_tool_in(
            &dir,
            "update_deliverable",
            &json!({"deliverable": d_id, "explorations": ["double.md.md"]}),
        )
        .unwrap();
        let double_section = super::describe_deliverable_explorations(&dir, &d_id);
        assert!(double_section.contains("### explorations/pinned/double.md.md"));
        assert!(double_section.contains("exact suffix"));

        // Large exploration content is truncated to fit the context budget.
        let big_body = "x".repeat(super::MAX_REFERENCED_EXPLORATIONS_BYTES + 2048);
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"name": "huge", "body": big_body, "durable": true}),
        )
        .unwrap();
        eval_blackboard_tool_in(
            &dir,
            "update_deliverable",
            &json!({"deliverable": d_id, "explorations": ["huge"]}),
        )
        .unwrap();
        let truncated = super::describe_deliverable_explorations(&dir, &d_id);
        assert!(truncated.contains("[truncated]"));
        assert!(truncated.len() <= super::MAX_REFERENCED_EXPLORATIONS_BYTES + 64);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_lead_notes_a_task_and_agents_read_its_status() {
        use crate::infra::harness::board::backlog::{planned, seed_backlog};
        use crate::infra::harness::board::run::TaskStatus;
        let dir = temp_harness_dir("note-task");
        let tasks = [
            (planned("T-1", "a", &[]), TaskStatus::Accepted),
            (planned("T-2", "b", &["T-1"]), TaskStatus::Pending),
        ];
        seed_backlog(&dir, &tasks).unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_tasks", &json!({})).unwrap();
        assert_eq!(out["status"], json!({"T-1": "accepted", "T-2": "pending"}));
        let d_id = crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            crate::infra::harness::board::backlog::Deliverable {
                title: "d".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        crate::infra::harness::board::run::mark_stale(&dir, &d_id).unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_tasks", &json!({})).unwrap();
        assert_eq!(out["deliverables"][&d_id], json!("stale"));
        let note = json!({"task_id": "T-2", "notes": "use `a::b`"});
        eval_blackboard_tool_in(&dir, "note_task", &note).unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_task", &json!({"task_id": "T-2"})).unwrap();
        assert_eq!(out["task"]["lead_notes"], "use `a::b`");
        let plan = read_to_string(dir.join("backlog.yaml")).unwrap();
        assert!(!plan.contains("a::b"), "{plan}");
        let missing = json!({"task_id": "T-9", "notes": "x"});
        assert!(eval_blackboard_tool_in(&dir, "note_task", &missing).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plan_that_says_a_status_is_refused() {
        let dir = temp_harness_dir("plan-status");
        let plan = "tasks:\n- id: T-1\n  title: a\n  status: done\n";
        fs::write(dir.join("backlog.yaml"), plan).unwrap();
        let err = crate::infra::harness::board::backlog::load_backlog(&dir).unwrap_err();
        assert!(format!("{err:#}").contains("status"), "{err:#}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_agent_reads_the_version_it_works_on() {
        use super::eval_versioned_in;
        use crate::infra::harness::board::specs::add_spec;
        let dir = temp_harness_dir("versions");
        add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
        fs::write(dir.join("architecture.md"), "first design").unwrap();
        crate::infra::harness::board::transitions::on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            "status",
            "LOCKED",
        )
        .unwrap();
        crate::infra::harness::board::transitions::on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            "status",
            "APPROVED",
        )
        .unwrap();
        let deliverable = crate::infra::harness::board::backlog::Deliverable {
            title: "d".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        };
        crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable,
        )
        .unwrap();
        crate::infra::harness::board::transitions::on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "backlog.yaml",
            "status",
            "APPROVED",
        )
        .unwrap();
        crate::infra::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
        // The design goes on while D-1 is built.
        add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
        fs::write(dir.join("architecture.md"), "second design").unwrap();
        crate::infra::harness::board::transitions::on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            "status",
            "LOCKED",
        )
        .unwrap();

        let count = |role: &str| {
            let out = eval_versioned_in(&dir, "read_specs", &json!({}), Some(role)).unwrap();
            (
                out["objectives"].as_array().map_or(0, Vec::len),
                out["increment"].clone(),
            )
        };
        assert_eq!(count("_specifier"), (2, serde_json::Value::Null));
        assert_eq!(count("_planner"), (2, json!("I-2")));
        assert_eq!(count("_dev"), (1, json!("I-1")));
        let design = |role: &str| {
            let out = eval_versioned_in(&dir, "read_architecture", &json!({}), Some(role)).unwrap();
            out["content"].as_str().unwrap_or_default().to_string()
        };
        assert_eq!(design("_planner"), "second design");
        assert_eq!(design("_lead"), "first design");
        // The explorer answers its caller: the design here, the build on its thread.
        assert_eq!(design("_explorer"), "second design");
        let (sender, receiver) = std::sync::mpsc::channel();
        let build_dir = dir.clone();
        let config = crate::infra::chat::AppContext::default();
        crate::infra::harness::runtime::lanes::spawn_build(&config, move |_| async move {
            let out = eval_versioned_in(
                &build_dir,
                "read_architecture",
                &json!({}),
                Some("_explorer"),
            );
            let out = out.unwrap()["content"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            sender.send(out).unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
        assert_eq!(receiver.recv().unwrap(), "first design");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_architecture_preserves_state() {
        let dir = temp_harness_dir("write-architecture");
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            "status: DRAFT",
            "old body\n",
        )
        .unwrap();
        let out = eval_blackboard_tool_in(
            &dir,
            "write_architecture",
            &json!({"body": "# New\n\nbody\n"}),
        )
        .unwrap();
        assert_eq!(out["status"], "written");
        let text = read_to_string(dir.join("architecture.md")).unwrap();
        assert!(!text.contains("---"), "Markdown pur: {text}");
        assert!(
            read_state_file(&dir, "architecture.md")
                .unwrap()
                .contains(&("status".to_string(), "DRAFT".to_string()))
        );
        assert!(text.contains("# New"));
        assert!(!text.contains("old body"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_backlogger_reads_the_active_deliverable_not_the_newest_lock() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
            }
        }
        let dir = temp_harness_dir("build-backlogger-version");
        crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[])
            .unwrap();
        crate::infra::harness::board::increments::lock(&dir).unwrap();
        crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            crate::infra::harness::board::backlog::Deliverable {
                title: "first".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        crate::infra::harness::board::increments::mark_planned(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
        )
        .unwrap();
        crate::infra::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
        crate::infra::harness::board::specs::add_spec(&dir, "two", "g", "w", "t", &[], &[])
            .unwrap();
        crate::infra::harness::board::increments::lock(&dir).unwrap();
        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Build);
        let _reset = Reset;

        assert_eq!(
            super::version_read_by(&dir, "read_specs", Some("_backlogger")).unwrap(),
            Some("I-1".to_string())
        );
        assert_eq!(
            super::version_read_by(&dir, "read_architecture", Some("_backlogger")).unwrap(),
            Some("I-1".to_string())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn explorer_in_plan_lane_reads_locked_increment_specs_and_draft_architecture() {
        let dir = temp_harness_dir("plan-explorer-version");
        crate::infra::harness::board::specs::add_spec(&dir, "first", "g", "w", "t", &[], &[])
            .unwrap();
        assert_eq!(
            crate::infra::harness::board::increments::lock(&dir)
                .unwrap()
                .as_deref(),
            Some("I-1")
        );

        // In Design, explorer reads live specs (`None`).
        assert_eq!(
            super::version_read_by(&dir, "read_specs", Some("_explorer")).unwrap(),
            None
        );

        // In Plan, explorer reads locked increment `I-1` for specs and its draft architecture.
        let dir_plan = dir.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = crate::infra::harness::runtime::lanes::spawn_plan(
            &crate::infra::chat::AppContext::default(),
            move |_| async move {
                let specs_ver =
                    super::version_read_by(&dir_plan, "read_specs", Some("_explorer")).unwrap();
                let arch_ver =
                    super::version_read_by(&dir_plan, "read_architecture", Some("_explorer"))
                        .unwrap();
                tx.send((specs_ver, arch_ver)).unwrap();
            },
        )
        .unwrap();
        handle.join().unwrap();
        assert_eq!(
            rx.recv().unwrap(),
            (Some("I-1".to_string()), Some("I-1".to_string()))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn lead_reads_only_current_deliverable_not_full_backlog() {
        use crate::infra::harness::board::backlog::{
            Deliverable, PlannedTask, add_deliverable, add_task,
        };
        use crate::infra::harness::board::run;

        let dir = temp_harness_dir("lead-read-deliverable");
        crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[])
            .unwrap();
        let d1 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "First deliverable".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "cargo test first".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let d2 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "Second deliverable".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "cargo test second".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let t1 = add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            &d1,
            PlannedTask {
                title: "task in d1".into(),
                oracle: "true".into(),
                covers: vec!["OBJ-1".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let t2 = add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            &d2,
            PlannedTask {
                title: "task in d2".into(),
                oracle: "true".into(),
                covers: vec!["OBJ-1".into()],
                ..Default::default()
            },
        )
        .unwrap();

        run::start_deliverable(&dir, &d1, "base").unwrap();

        let out = super::eval_blackboard_tool_in_with_role(
            &dir,
            "read_deliverable",
            &json!({}),
            Some("_lead"),
        )
        .unwrap();
        assert_eq!(out["deliverable"], d1);
        let content = out["content"].as_str().unwrap();
        assert!(content.contains("First deliverable"), "{content}");
        assert!(content.contains(&t1), "{content}");
        assert!(!content.contains("Second deliverable"), "{content}");
        assert!(!content.contains(&t2), "{content}");
        assert_eq!(out["status"][&t1], "pending");
        assert!(out["status"].get(&t2).is_none());

        // `read_task` is also scoped to the current deliverable for `_lead`.
        assert!(
            super::eval_blackboard_tool_in_with_role(
                &dir,
                "read_task",
                &json!({"task_id": t1}),
                Some("_lead")
            )
            .is_ok()
        );
        let err = super::eval_blackboard_tool_in_with_role(
            &dir,
            "read_task",
            &json!({"task_id": t2}),
            Some("_lead"),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains(&d1) && err.contains(&d2), "{err}");

        // `note_task` is also scoped to the current deliverable for `_lead`.
        assert!(
            super::eval_blackboard_tool_in_with_role(
                &dir,
                "note_task",
                &json!({"task_id": t1, "notes": "ok"}),
                Some("_lead")
            )
            .is_ok()
        );
        let err = super::eval_blackboard_tool_in_with_role(
            &dir,
            "note_task",
            &json!({"task_id": t2, "notes": "nope"}),
            Some("_lead"),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains(&d1) && err.contains(&d2), "{err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_task_rejects_unknown_keys_and_reports_changed_fields() {
        use crate::infra::harness::board::backlog::{
            Deliverable, PlannedTask, add_deliverable, add_task,
        };
        let dir = temp_harness_dir("update-task-tool");
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Arch\n",
        )
        .unwrap();
        let d1 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "D".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let t1 = add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            &d1,
            PlannedTask {
                title: "old title".into(),
                description: "old desc".into(),
                oracle: "true".into(),
                covers: vec!["OBJ-1".into()],
                ..Default::default()
            },
        )
        .unwrap();

        let err =
            eval_blackboard_tool_in(&dir, "update_task", &json!({"task_id": t1, "bogus": "x"}))
                .unwrap_err()
                .to_string();
        assert!(
            err.contains("Unknown parameter") && err.contains("bogus"),
            "{err}"
        );

        let err = eval_blackboard_tool_in(&dir, "update_task", &json!(["not-an-object"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("JSON object"), "{err}");

        let err =
            eval_blackboard_tool_in(&dir, "update_task", &json!({"task_id": t1, "title": 42}))
                .unwrap_err()
                .to_string();
        assert!(err.contains("must be a string"), "{err}");

        let err =
            eval_blackboard_tool_in(&dir, "update_task", &json!({"task_id": t1, "covers": [42]}))
                .unwrap_err()
                .to_string();
        assert!(err.contains("array of strings"), "{err}");
        assert_eq!(
            crate::infra::harness::board::backlog::read_task(&dir, &t1)
                .unwrap()
                .covers,
            vec!["OBJ-1"]
        );

        let out = eval_blackboard_tool_in(
            &dir,
            "update_task",
            &json!({"task_id": t1, "title": "old title"}),
        )
        .unwrap();
        assert_eq!(out["status"], "unchanged");
        assert_eq!(out["changed"], json!([]));

        let out = eval_blackboard_tool_in(
            &dir,
            "update_task",
            &json!({"task_id": t1, "title": "new title", "description": "new desc"}),
        )
        .unwrap();
        assert_eq!(out["status"], "updated");
        assert_eq!(out["changed"], json!(["title", "description"]));

        let err = eval_blackboard_tool_in(
            &dir,
            "update_task",
            &json!({"task_id": t1, "validation_only": "yes"}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("must be a boolean"), "{err}");

        let out = eval_blackboard_tool_in(
            &dir,
            "update_task",
            &json!({"task_id": t1, "validation_only": true}),
        )
        .unwrap();
        assert_eq!(out["status"], "updated");
        assert_eq!(out["changed"], json!(["validation_only"]));
        let read = eval_blackboard_tool_in(&dir, "read_task", &json!({"task_id": t1})).unwrap();
        assert_eq!(read["task"]["validation_only"], json!(true));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reading_untouched_template_document_returns_template_status() {
        let dir = temp_harness_dir("read-template");
        crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md")
            .unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_architecture", &json!({})).unwrap();
        assert_eq!(out["status"], "template");
        assert!(out["content"].is_null(), "{out}");
        assert!(out["note"].as_str().unwrap().contains("template"));

        // Once approved/finalized, even exact template content must be returned as content.
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            &[("status", "APPROVED")],
        )
        .unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_architecture", &json!({})).unwrap();
        assert!(out["status"].is_null(), "{out}");
        assert!(out["content"].as_str().unwrap().contains("# Architecture:"));

        fs::write(dir.join("architecture.md"), "# Architecture: Real\n").unwrap();
        let out = eval_blackboard_tool_in(&dir, "read_architecture", &json!({})).unwrap();
        assert!(out["status"].is_null(), "{out}");
        assert_eq!(out["content"], "# Architecture: Real\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reading_draft_increment_template_architecture_returns_template_status_without_masking_approved()
     {
        use super::eval_versioned_in;
        let dir = temp_harness_dir("read-increment-template");
        crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[])
            .unwrap();
        crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md")
            .unwrap();
        crate::infra::harness::board::transitions::on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            "status",
            "LOCKED",
        )
        .unwrap();
        crate::infra::harness::board::increments::ensure_increment_architecture(&dir, "I-1")
            .unwrap();

        // Untouched template in the active draft increment is reported as template.
        let out =
            eval_versioned_in(&dir, "read_architecture", &json!({}), Some("_planner")).unwrap();
        assert_eq!(out["increment"], "I-1");
        assert_eq!(out["status"], "template");
        assert!(out["content"].is_null(), "{out}");

        // Once approved globally, even exact template content must be returned as content.
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            &[("status", "APPROVED")],
        )
        .unwrap();
        let out =
            eval_versioned_in(&dir, "read_architecture", &json!({}), Some("_planner")).unwrap();
        assert_eq!(out["increment"], "I-1");
        assert!(out["status"].is_null(), "{out}");
        assert!(out["content"].as_str().unwrap().contains("# Architecture:"));

        // Once I-1 is planned and I-2 resets global architecture to DRAFT,
        // I-1 must never be masked while untouched I-2 is reported as template.
        crate::infra::harness::board::transitions::on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "backlog.yaml",
            "status",
            "APPROVED",
        )
        .unwrap();
        crate::infra::harness::board::specs::add_spec(&dir, "two", "g", "w", "t", &[], &[])
            .unwrap();
        crate::infra::harness::board::transitions::on_lock(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            "status",
            "LOCKED",
        )
        .unwrap();
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            &[("status", "DRAFT")],
        )
        .unwrap();
        crate::infra::harness::board::increments::ensure_increment_architecture(&dir, "I-2")
            .unwrap();

        let i1 = eval_versioned_in(&dir, "read_architecture", &json!({}), Some("_dev")).unwrap();
        assert_eq!(i1["increment"], "I-1");
        assert!(i1["status"].is_null(), "{i1}");
        assert!(i1["content"].as_str().unwrap().contains("# Architecture:"));

        let i2 =
            eval_versioned_in(&dir, "read_architecture", &json!({}), Some("_planner")).unwrap();
        assert_eq!(i2["increment"], "I-2");
        assert_eq!(i2["status"], "template");

        // Writing real content into I-2 exposes it even while still DRAFT.
        let i2_arch = crate::infra::harness::board::increments::increment_folder(&dir, "I-2")
            .join("architecture.md");
        fs::write(&i2_arch, "# Architecture: Real\n").unwrap();
        let i2_written =
            eval_versioned_in(&dir, "read_architecture", &json!({}), Some("_planner")).unwrap();
        assert_eq!(i2_written["increment"], "I-2");
        assert!(i2_written["status"].is_null(), "{i2_written}");
        assert_eq!(i2_written["content"], "# Architecture: Real\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_activity_is_removed_from_blackboard_tools() {
        assert!(!super::is_blackboard_tool("read_activity"));
        assert!(!crate::domain::harness::assets::HARNESS_TOOLS.contains(&"read_activity"));
        for role in crate::domain::harness::assets::HARNESS_ROLES {
            assert!(
                !crate::domain::harness::assets::harness_role_tool_cap(role)
                    .contains(&"read_activity")
            );
        }
    }
}
