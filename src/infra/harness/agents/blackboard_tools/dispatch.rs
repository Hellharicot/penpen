use super::args::{blackboard_file, is_blackboard_tool};
use super::docs::{
    eval_read_deliverable_in, eval_read_document_in, eval_read_increment_in,
    eval_write_document_in, maybe_increment_template_response,
};
use super::explorations::eval_exploration_tool_in;
use super::mutations::{
    eval_deliverable_review_in, eval_fix_tool_in, eval_inbox_tool_in, eval_read_execution_in,
    eval_specs_tool_in, eval_stories_tool_in, eval_tasks_tool_in,
};
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

#[cfg(test)]
pub(super) fn eval_blackboard_tool_in(
    dir: &std::path::Path,
    tool: &str,
    arguments: &Value,
) -> Result<Value> {
    eval_blackboard_tool_in_with_role(dir, tool, arguments, None)
}

pub(super) fn eval_blackboard_tool_in_with_role(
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
        "read_spec" | "read_specs" | "add_spec" | "add_specs" | "update_spec" | "remove_spec"
    ) {
        return eval_specs_tool_in(dir, tool, arguments);
    }
    if matches!(
        tool,
        "read_story" | "read_stories" | "add_story" | "update_story" | "remove_story"
    ) {
        return eval_stories_tool_in(dir, tool, arguments);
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
    if tool == "read_trace" {
        let project = std::env::current_dir().context("Unable to read current directory")?;
        return crate::infra::harness::agents::trace_notes::eval_read_trace(
            dir, &project, arguments,
        );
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

pub(super) fn eval_versioned_in(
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
            "read_story" | "read_stories" => crate::infra::harness::board::stories::STORIES_FILE,
            _ => crate::infra::harness::board::specs::SPECS_FILE,
        };
        if folder.join(file).is_file() {
            if let Some(output) =
                maybe_increment_template_response(dir, &folder, &increment, tool, file)?
            {
                return Ok(output);
            }
            let mut output = eval_blackboard_tool_in_with_role(&folder, tool, arguments, None)?;
            output["increment"] = increment.into();
            return Ok(output);
        }
        // Legacy increments created before `stories.toml` existed fall back to live stories.
        if matches!(tool, "read_story" | "read_stories") {
            return eval_blackboard_tool_in_with_role(dir, tool, arguments, role);
        }
        if tool == "write_architecture"
            && crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Plan
        {
            crate::infra::harness::board::increments::ensure_increment_architecture(
                dir, &increment,
            )?;
            let mut output = eval_blackboard_tool_in_with_role(&folder, tool, arguments, None)?;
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

/// One version per read: the increment whose specs or architecture `role` reads, or
/// `None` for the live documents.
///
/// - The specifier drafts the live specs, and the planner writes the live architecture.
/// - The auditor, the planner and the backlogger design the current increment.
/// - Those who build or review a deliverable read the increment it was planned from. The
///   final review reads the last one planned.
pub(super) fn version_read_by(
    dir: &std::path::Path,
    tool: &str,
    role: Option<&str>,
) -> Result<Option<String>> {
    use crate::infra::harness::board::increments::current;
    let role = role.unwrap_or_default();
    let is_specs = matches!(
        tool,
        "read_spec" | "read_specs" | "read_story" | "read_stories"
    );
    let is_architecture = matches!(tool, "read_architecture" | "write_architecture");
    if !is_specs && !is_architecture {
        return Ok(None);
    }
    // The explorer answers its caller:
    // - in Design, the live specs being drafted by `_specifier`;
    // - in Plan, the snapshotted increment specs for `_auditor`/`_planner`, and live `architecture.md`;
    // - in Build, the deliverable's increment.
    let lane = crate::infra::harness::lane::current();
    match role {
        // `PenSpecs` reads live specs directly (covered by `_ => Ok(None)`).
        "PenSearch" if lane == crate::infra::harness::lane::Lane::Design => Ok(None),
        "PenSearch" if lane == crate::infra::harness::lane::Lane::Plan => {
            Ok(crate::infra::harness::runtime::plan::active_increment()
                .or(current(dir)?.map(|v| v.id)))
        }
        "PenCheck" | "PenPlan" => crate::infra::harness::board::increments::planning_id(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
        ),
        "PenScribe" if lane == crate::infra::harness::lane::Lane::Plan => {
            crate::infra::harness::board::increments::planning_id(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
            )
        }
        "PenScribe" | "PenTrace" | "PenDev" | "PenBuild" | "PenSearch" | "PenFix" | "PenCare"
        | "PenTag" | "PenTest" | "PenTrim" => {
            let active = crate::infra::harness::agents::control::summarized_deliverable().or(
                crate::infra::harness::board::run::building_deliverable(dir)?,
            );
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
