use anyhow::{Result, bail};
use serde_json::{Value, json};

pub(super) const BLACKBOARD_TOOLS: [&str; 36] = [
    "read_spec",
    "read_specs",
    "add_spec",
    "add_specs",
    "update_spec",
    "remove_spec",
    "read_story",
    "read_stories",
    "add_story",
    "update_story",
    "remove_story",
    "read_audit",
    "read_review",
    "read_exploration",
    "read_trace",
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

pub(super) fn blackboard_file(tool: &str) -> Result<&'static str> {
    match tool {
        "read_audit" | "write_audit" => Ok("audit.md"),
        "read_review" | "write_review" => Ok("review.md"),
        "read_exploration" | "write_exploration" => bail!("exploration tools handled separately"),
        "read_trace" => bail!("read_trace handled separately"),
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
        "read_spec" | "read_specs" | "add_spec" | "add_specs" | "update_spec" | "remove_spec" => {
            bail!("specs tool handled separately")
        }
        "read_story" | "read_stories" | "add_story" | "update_story" | "remove_story" => {
            bail!("stories tool handled separately")
        }
        "write_outline" => bail!("write_outline handled separately"),
        other => bail!("Not a blackboard tool: {other}"),
    }
}

pub(crate) fn ensure_lead_deliverable_scope(
    dir: &std::path::Path,
    role: Option<&str>,
    deliverable_id: &str,
) -> Result<()> {
    if role == Some("PenBuild")
        && let Some(active) = crate::infra::harness::agents::control::summarized_deliverable().or(
            crate::infra::harness::board::run::building_deliverable(dir)?,
        )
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

/// Every write requires `architecture: APPROVED`, set by `finish_architecture`.
pub(super) fn req_str_arg(arguments: &Value, tool: &str, name: &str) -> Result<String> {
    arguments
        .get(name)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `{name}` for {tool}"))
}

pub(super) fn opt_str_arg(arguments: &Value, name: &str) -> Option<String> {
    arguments
        .get(name)
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

pub(super) fn opt_vec_arg(arguments: &Value, name: &str) -> Option<Vec<String>> {
    arguments.get(name).and_then(|v| v.as_array()).map(|a| {
        a.iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect::<Vec<_>>()
    })
}

pub(super) fn opt_strict_str_vec_arg(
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

pub(super) fn task_to_json(t: &crate::infra::harness::board::backlog::BacklogTask) -> Value {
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
