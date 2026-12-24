use super::helpers::{log_auto_approved, print_intervention_banner, str_argument};
use crate::base::IS_STDIN_TERMINAL;
use crate::domain::client::ToolCall;
use crate::domain::ui_port::{confirm, say};
use crate::infra::chat::AppContext;
use crate::infra::harness::board::backlog::read_task;
use crate::infra::harness::board::state::{Status, simple_state};
use crate::infra::harness::runtime::approval::{printable, tell_refused};
use crate::infra::harness::workspace::project::project_harness_dir;
use std::path::Path;
use tokio::task::spawn_blocking;

/// What an agent wants to change in an approved backlog, when it could make a task easier
/// to finish than what the user accepted. Once the build took a plan, the backlog is a draft
/// again for the next increment, but what the build started stays approved.
pub(super) fn backlog_change(call: &ToolCall) -> Option<String> {
    let dir = project_harness_dir().ok()?;
    let backlog = simple_state(&dir, "backlog.yaml").ok()?;
    let approved = backlog.status == Some(Status::Approved) || touches_started(&dir, call);
    approved
        .then(|| describe_backlog_change(&dir, call))
        .flatten()
}

/// Whether `call` changes a deliverable that the build started, or one of its tasks.
fn touches_started(dir: &Path, call: &ToolCall) -> bool {
    use crate::infra::harness::board::run::DeliverableStatus;
    let deliverable = match call.name.as_str() {
        "add_task" | "update_deliverable" | "remove_deliverable" => {
            str_argument(call, "deliverable").to_string()
        }
        "update_task" | "remove_task" => match read_task(dir, str_argument(call, "task_id")) {
            Ok(task) => task.deliverable.clone(),
            Err(_) => return false,
        },
        _ => return false,
    };
    let runs = crate::infra::harness::board::run::load_deliverable_runs(dir).unwrap_or_default();
    runs.get(&deliverable).is_some_and(|v| {
        !matches!(
            v.status,
            DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
        )
    })
}

pub(super) fn describe_backlog_change(dir: &Path, call: &ToolCall) -> Option<String> {
    let id = str_argument(call, "task_id");
    let oracle = str_argument(call, "oracle").trim();
    match call.name.as_str() {
        "add_task" => {
            let title = str_argument(call, "title");
            let deliverable = str_argument(call, "deliverable");
            Some(format!(
                "add a task to {deliverable}: {title}\n  success command: {oracle}"
            ))
        }
        "remove_task" => Some(format!("remove {id}")),
        "update_task" => describe_task_change(dir, call),
        "add_deliverable" => {
            let title = str_argument(call, "title");
            let acceptance = str_argument(call, "acceptance").trim();
            Some(format!(
                "add a deliverable: {title}\n  acceptance command: {acceptance}"
            ))
        }
        "remove_deliverable" => {
            let id = str_argument(call, "deliverable");
            Some(format!("remove {id} and its tasks"))
        }
        "update_deliverable" => describe_deliverable_change(dir, call),
        _ => None,
    }
}

fn describe_task_change(dir: &Path, call: &ToolCall) -> Option<String> {
    let (id, change) =
        crate::infra::harness::agents::blackboard_tools::parse_update_task_args(&call.arguments)
            .ok()?;
    let task = read_task(dir, &id).ok()?;
    let live = crate::infra::harness::board::run::task_run(dir, &id).ok()?;
    if live.status != crate::infra::harness::board::run::TaskStatus::Pending
        || live.outline.is_some()
    {
        return None;
    }
    if let Some(title) = change.title.as_deref()
        && title.trim().is_empty()
    {
        return None;
    }
    let mut changes = vec![];
    if let Some(oracle) = change
        .oracle
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != task.oracle)
    {
        changes.push(format!(
            "change the success command of {id}\n  from: {}\n  to:   {oracle}",
            task.oracle
        ));
    }
    if let Some(title) = change
        .title
        .as_deref()
        .map(str::trim)
        .filter(|v| *v != task.title)
    {
        changes.push(format!(
            "change the title of {id}\n  from: {}\n  to:   {title}",
            task.title
        ));
    }
    if let Some(description) = change
        .description
        .as_deref()
        .filter(|v| *v != task.description)
    {
        changes.push(format!(
            "change the description of {id} ({} chars)",
            description.chars().count()
        ));
    }
    if let Some(depends_on) = change
        .depends_on
        .as_deref()
        .filter(|v| *v != task.depends_on.as_slice())
    {
        changes.push(format!(
            "change dependencies of {id} to [{}]",
            depends_on.join(", ")
        ));
    }
    if let Some(covers) = change
        .covers
        .as_deref()
        .filter(|v| *v != task.covers.as_slice())
    {
        let dropped: Vec<&str> = task
            .covers
            .iter()
            .filter(|v| !covers.contains(v))
            .map(String::as_str)
            .collect();
        if !dropped.is_empty() {
            changes.push(format!("stop covering {} in {id}", dropped.join(", ")));
        } else {
            changes.push(format!(
                "change covered objectives of {id} to [{}]",
                covers.join(", ")
            ));
        }
    }
    if let Some(validation_only) = change
        .validation_only
        .filter(|v| *v != task.validation_only)
    {
        let label = if validation_only { "mark" } else { "unmark" };
        changes.push(format!("{label} {id} as validation_only"));
    }
    (!changes.is_empty()).then(|| changes.join("\n"))
}

/// A new acceptance command, or fewer objectives, could make it easier to accept.
fn describe_deliverable_change(dir: &Path, call: &ToolCall) -> Option<String> {
    let id = str_argument(call, "deliverable");
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir).ok()?;
    let deliverable = deliverables.iter().find(|d| d.id == id)?;
    let mut changes = vec![];
    let acceptance = str_argument(call, "acceptance").trim();
    if !acceptance.is_empty() && acceptance != deliverable.acceptance {
        changes.push(format!(
            "change the acceptance command of {id}\n  from: {}\n  to:   {acceptance}",
            deliverable.acceptance
        ));
    }
    let covers = call.arguments["covers"].as_array().map(|v| {
        let ids = v.iter().filter_map(|v| v.as_str());
        ids.map(String::from).collect::<Vec<_>>()
    });
    if let Some(covers) = covers {
        let dropped: Vec<&str> = deliverable
            .covers
            .iter()
            .filter(|v| !covers.contains(v))
            .map(String::as_str)
            .collect();
        if !dropped.is_empty() {
            changes.push(format!("stop covering {} in {id}", dropped.join(", ")));
        }
    }
    (!changes.is_empty()).then(|| changes.join("\n"))
}

pub(super) async fn ask_backlog_change(context: &AppContext, change: &str) -> bool {
    let mode = context.settings.auto_mode();
    if mode.auto_approves_backlog() {
        let detail = printable(change);
        say!(
            Dim,
            "Auto-approved ({}): backlog change — {detail}",
            mode.badge()
        );
        log_auto_approved(context, "backlog", &detail, mode);
        return true;
    }
    if !*IS_STDIN_TERMINAL {
        tell_refused(&format!("not done: {}", printable(change)));
        return false;
    }
    let Some(_turn) = crate::infra::harness::runtime::turns::turn_async(&format!(
        "A change to the backlog: {change}"
    ))
    .await
    else {
        return false;
    };
    print_intervention_banner(context, &format!("wants to {}", printable(change)));
    let answer = spawn_blocking(|| confirm("Accept this change to the backlog?", false)).await;
    matches!(answer, Ok(Some(true)))
}
