use super::args::{
    ensure_lead_deliverable_scope, opt_str_arg, opt_strict_str_vec_arg, opt_vec_arg,
    parse_update_task_args, req_str_arg, task_to_json,
};
use crate::infra::harness::board::state::write_body;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::fs::read_to_string;

struct ParsedSpec {
    title: String,
    given: String,
    when: String,
    then: String,
    examples: Vec<String>,
    covers: Vec<String>,
}

impl ParsedSpec {
    fn as_new_spec(&self) -> crate::infra::harness::board::specs::NewSpec<'_> {
        crate::infra::harness::board::specs::NewSpec {
            title: &self.title,
            given: &self.given,
            when: &self.when,
            then: &self.then,
            examples: &self.examples,
            covers: &self.covers,
        }
    }
}

fn parse_spec_batch_item(tool: &str, idx: usize, item: &Value) -> Result<ParsedSpec> {
    let obj = item
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("Parameter `specs[{idx}]` for {tool} must be an object"))?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "title" | "given" | "when" | "then" | "examples" | "covers"
        ) {
            bail!("Unknown field `specs[{idx}].{key}` for {tool}");
        }
    }
    let ctx = format!("{tool} specs[{idx}]");
    Ok(ParsedSpec {
        title: req_spec_str(obj, tool, idx, "title")?,
        given: req_spec_str(obj, tool, idx, "given")?,
        when: req_spec_str(obj, tool, idx, "when")?,
        then: req_spec_str(obj, tool, idx, "then")?,
        examples: opt_strict_str_vec_arg(item, &ctx, "examples")?.unwrap_or_default(),
        covers: opt_strict_str_vec_arg(item, &ctx, "covers")?.unwrap_or_default(),
    })
}

fn req_spec_str(
    obj: &serde_json::Map<String, Value>,
    tool: &str,
    idx: usize,
    name: &str,
) -> Result<String> {
    obj.get(name)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            anyhow::anyhow!("Missing required parameter `specs[{idx}].{name}` for {tool}")
        })
}

fn eval_add_specs(dir: &std::path::Path, tool: &str, arguments: &Value) -> Result<Value> {
    let raw_items = arguments
        .get("specs")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `specs` for {tool}"))?;
    if raw_items.is_empty() {
        bail!("Parameter `specs` for {tool} must contain at least one objective");
    }
    let parsed = raw_items
        .iter()
        .enumerate()
        .map(|(idx, item)| parse_spec_batch_item(tool, idx, item))
        .collect::<Result<Vec<_>>>()?;
    let refs: Vec<crate::infra::harness::board::specs::NewSpec<'_>> =
        parsed.iter().map(ParsedSpec::as_new_spec).collect();
    let ids = crate::infra::harness::board::specs::add_specs(dir, &refs)?;
    Ok(json!({
        "tool": tool,
        "file": crate::infra::harness::board::specs::SPECS_FILE,
        "ids": ids,
        "status": "added"
    }))
}

pub(super) fn eval_specs_tool_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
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
        "add_specs" => eval_add_specs(dir, tool, arguments),
        "update_spec" => {
            let id = str_arg("id")?;
            let opt_list_arg = |name: &str| arguments.get(name)?.as_array().map(|_| list_arg(name));
            let title = opt_str_arg("title");
            let given = opt_str_arg("given");
            let when = opt_str_arg("when");
            let then = opt_str_arg("then");
            let examples = opt_list_arg("examples");
            let covers = opt_list_arg("covers");
            hs::update_spec(
                dir,
                &id,
                hs::SpecPatch {
                    title: title.as_deref(),
                    given: given.as_deref(),
                    when: when.as_deref(),
                    then: then.as_deref(),
                    examples: examples.as_deref(),
                    covers: covers.as_deref(),
                },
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

pub(super) fn eval_stories_tool_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
    use crate::infra::harness::board::stories as hs;
    let str_arg = |k: &str| -> Result<String> {
        arguments
            .get(k)
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
            .map(ToOwned::to_owned)
            .ok_or_else(|| anyhow::anyhow!("`{tool}` requires non-empty string `{k}`"))
    };
    let story_json = |s: &hs::UserStory| {
        json!({
            "id": s.id,
            "title": s.title,
            "summary": s.summary,
            "objectives": s.objectives,
        })
    };
    let with_limit_info = |mut payload: Value, dir: &std::path::Path| -> Result<Value> {
        let max_stories = crate::infra::harness::board::attempts::limits().max_stories;
        let count = hs::read_stories(dir)?.len();
        payload["story_count"] = json!(count);
        payload["max_stories"] = json!(max_stories);
        if max_stories > 0 && count > max_stories {
            payload["story_limit_warning"] = json!(format!(
                "{count} user stories exceed `code.limits.max_stories` ({max_stories}); 1 user story = 1 deliverable in Plan. Propose merging stories or confirm the override with the user before calling `finish_specs`."
            ));
        }
        Ok(payload)
    };
    match tool {
        "add_story" => {
            let title = str_arg("title")?;
            let summary = opt_str_arg(arguments, "summary").unwrap_or_default();
            let objectives = opt_strict_str_vec_arg(arguments, tool, "objectives")?
                .ok_or_else(|| anyhow::anyhow!("`{tool}` requires string array `objectives`"))?;
            let id = hs::add_story(dir, &title, &summary, &objectives)?;
            let story = hs::read_story(dir, &id)?;
            with_limit_info(
                json!({"tool": tool, "file": hs::STORIES_FILE, "id": id, "story": story_json(&story)}),
                dir,
            )
        }
        "update_story" => {
            let id = str_arg("id")?;
            let title = opt_str_arg(arguments, "title");
            if let Some(ref t) = title
                && t.trim().is_empty()
            {
                bail!("`{tool}` requires non-empty string `title`");
            }
            let summary = opt_str_arg(arguments, "summary");
            let objectives = opt_strict_str_vec_arg(arguments, tool, "objectives")?;
            hs::update_story(
                dir,
                &id,
                title.as_deref(),
                summary.as_deref(),
                objectives.as_deref(),
            )?;
            let story = hs::read_story(dir, &id)?;
            with_limit_info(
                json!({"tool": tool, "file": hs::STORIES_FILE, "id": id, "story": story_json(&story)}),
                dir,
            )
        }
        "remove_story" => {
            let id = str_arg("id")?;
            hs::remove_story(dir, &id)?;
            with_limit_info(
                json!({"tool": tool, "file": hs::STORIES_FILE, "id": id, "status": "removed"}),
                dir,
            )
        }
        "read_story" => {
            let id = str_arg("id")?;
            let story = hs::read_story(dir, &id)?;
            Ok(json!({"tool": tool, "file": hs::STORIES_FILE, "story": story_json(&story)}))
        }
        "read_stories" => {
            let stories = hs::read_stories(dir)?;
            with_limit_info(
                json!({
                    "tool": tool,
                    "file": hs::STORIES_FILE,
                    "stories": stories.iter().map(story_json).collect::<Vec<_>>(),
                }),
                dir,
            )
        }
        other => bail!("Not a stories tool: {other}"),
    }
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
                "`{tool}` locked: requires `architecture: APPROVED` in `state.json` (call `finish_architecture` after `write_architecture`)"
            );
        }
        let deliverable = hb::Deliverable {
            title: opt_str_arg(arguments, "title").unwrap_or_default(),
            description: opt_str_arg(arguments, "description").unwrap_or_default(),
            story: opt_str_arg(arguments, "story").unwrap_or_default(),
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
            "`{tool}` locked: requires `architecture: APPROVED` in `state.json` (call `finish_architecture` after `write_architecture`)"
        );
    }
    if tool == "remove_deliverable" {
        hb::remove_deliverable(&crate::infra::harness::runtime::actor::capture(), dir, &id)?;
        return Ok(json!({"tool": tool, "file": file, "deliverable": id, "status": "removed"}));
    }
    let change = hb::DeliverableChange {
        title: opt_str_arg(arguments, "title"),
        description: opt_str_arg(arguments, "description"),
        story: opt_str_arg(arguments, "story"),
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

pub(super) fn eval_tasks_tool_in(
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
                    "`update_task` locked: requires `architecture: APPROVED` in `state.json` (call `finish_architecture` after `write_architecture`)"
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
                    "`remove_task` locked: requires `architecture: APPROVED` in `state.json` (call `finish_architecture` after `write_architecture`)"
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
pub(super) fn eval_fix_tool_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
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
pub(super) fn eval_deliverable_review_in(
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
pub(super) fn eval_inbox_tool_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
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
pub(super) fn eval_read_execution_in(dir: &std::path::Path, arguments: &Value) -> Result<Value> {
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
