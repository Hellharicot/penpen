use super::phases::{
    add_task, finish_architecture, finish_audit, finish_backlog, finish_execution, finish_specs,
};
use super::review::{finish_deliverable_review, finish_final_review};
use super::tasks::{escalate_user, report_task, request_info};
use super::types::{
    TaskStatus, defects_argument, is_valid_task_id, list_argument, log_phase_transition,
    req_control_str,
};
use crate::infra::harness::board::attempts::report_scope_gap;
use crate::infra::harness::runtime::approval::UserPrompter;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::Path;

fn eval_finish_review(
    dir: &Path,
    phase_before: &str,
    arguments: &serde_json::Value,
) -> Result<Value> {
    let verdict = req_control_str(arguments, "finish_review", "verdict")?;
    let defects = defects_argument(arguments)?;
    let gaps = list_argument(arguments, "spec_gaps");
    if let Some(id) = crate::infra::harness::board::run::reviewing_deliverable(dir)? {
        let outcome = finish_deliverable_review(dir, &id, verdict, &defects, &gaps)?;
        let found: Vec<String> = defects
            .iter()
            .map(|v| format!("{}: {}", v.objective, v.finding))
            .collect();
        let detail = format!(
            "{id} verdict={verdict}, defects [{}], spec gaps {}",
            found.join(" | "),
            outcome["spec_gaps"]
        );
        log_phase_transition(phase_before, "finish_review", &detail);
        return Ok(outcome);
    }
    let rounds = crate::infra::harness::board::attempts::limits().review_rounds;
    let outcome = finish_final_review(dir, verdict, &defects, &gaps, rounds)?;
    let detail = format!(
        "final verdict={verdict}, {} defect(s), spec gaps {}, corrections {}",
        defects.len(),
        outcome["spec_gaps"],
        outcome["corrections"].as_str().unwrap_or("none")
    );
    log_phase_transition(phase_before, "finish_review", &detail);
    Ok(outcome)
}

fn eval_report_task(dir: &Path, arguments: &serde_json::Value) -> Result<Value> {
    let task_id = req_control_str(arguments, "report_task", "task_id")?;
    let status = req_control_str(arguments, "report_task", "status")?;
    let summary = req_control_str(arguments, "report_task", "summary")?;
    let commit_type = arguments["type"].as_str().unwrap_or_default();
    let title = arguments["title"].as_str().unwrap_or_default();
    let missing_scope = arguments["missing_scope"].as_str().unwrap_or_default();
    let is_done_status = super::types::TaskStatus::parse(status)? == TaskStatus::Done;
    let tests = super::types::parse_reported_tests(arguments, false)?;
    let mut summary = summary.to_string();
    let misses_scope = status == "blocked" && !missing_scope.trim().is_empty();
    if misses_scope {
        summary = format!(
            "Missing in the outline: {}\n\n{summary}",
            missing_scope.trim()
        );
    }
    if misses_scope
        && is_valid_task_id(task_id)
        && report_scope_gap(task_id, &format!("The developer stopped. {summary}"))
    {
        let event = format!("PenDev stopped, and PenTrace completes the outline. {summary}");
        crate::infra::harness::agents::lead::tell(dir, task_id, &event);
        return Ok(json!({
            "tool": "report_task",
            "task_id": task_id,
            "status": "blocked",
            "next": "End your turn: the outline is completed, then you go on with it.",
        }));
    }
    let is_done = is_done_status
        && super::types::is_valid_task_id(task_id)
        && crate::infra::harness::workspace::git::CommitType::parse(commit_type).is_ok();
    let previous_tests = if is_done {
        let prev = crate::infra::harness::board::run::task_run(dir, task_id)?.tests;
        crate::infra::harness::board::run::set_task_tests(dir, task_id, tests)?;
        Some(prev)
    } else {
        None
    };
    let report = match report_task(dir, task_id, status, commit_type, title, &summary) {
        Ok(report) => report,
        Err(err) => {
            if let Some(prev) = previous_tests {
                let _ = crate::infra::harness::board::run::set_task_tests(dir, task_id, prev);
            }
            return Err(err);
        }
    };
    Ok(json!({
        "tool": "report_task",
        "task_id": report.task_id,
        "status": match report.status { TaskStatus::Done => "done", TaskStatus::Blocked => "blocked" },
        "committed": report.committed,
        "commit_message": report.commit_message,
        "failures": report.failures,
    }))
}

/// Non-blocking signal for tasks that look like standalone test/regression sweeps.
pub(super) fn task_test_warning(
    title: &str,
    oracle: &str,
    validation_only: bool,
) -> Option<String> {
    if validation_only {
        return None;
    }
    let title_lc = title.trim().to_ascii_lowercase();
    let oracle_lc = oracle.trim().to_ascii_lowercase();
    let test_only_title = title_lc.starts_with("test:")
        || title_lc.starts_with("test ")
        || title_lc.starts_with("add test")
        || title_lc.starts_with("add regression")
        || title_lc.contains("regression coverage")
        || title_lc.contains("regression test")
        || (title_lc.contains("consolidate") && title_lc.contains("regression"));
    let regression_oracle = oracle_lc.contains("_regression");
    if test_only_title || regression_oracle {
        return Some(
            "Task looks like a standalone test or regression sweep; tests should accompany the \
             behavior task they verify, and oracles should prefer existing runnable commands or \
             module test filters."
                .to_string(),
        );
    }
    None
}

fn eval_add_task(dir: &Path, arguments: &serde_json::Value) -> Result<Value> {
    let text = |key: &str| arguments[key].as_str().unwrap_or_default().to_string();
    let list = |key: &str| -> Result<Vec<String>> {
        match arguments.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_str().map(String::from).ok_or_else(|| {
                        anyhow::anyhow!(
                            "Parameter `{key}` for `add_task` must be an array of strings"
                        )
                    })
                })
                .collect(),
            Some(_) => bail!("Parameter `{key}` for `add_task` must be an array of strings"),
        }
    };
    let deliverable = text("deliverable");
    if deliverable.trim().is_empty() {
        bail!("Missing required parameter `deliverable` for add_task");
    }
    let validation_only = match arguments.get("validation_only") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => bail!("Parameter `validation_only` for `add_task` must be a boolean"),
    };
    let task = crate::infra::harness::board::backlog::PlannedTask {
        title: text("title"),
        description: text("description"),
        oracle: text("oracle"),
        depends_on: list("depends_on")?,
        covers: list("covers")?,
        notes: text("notes"),
        validation_only,
        ..Default::default()
    };
    let warning = task_test_warning(&task.title, &task.oracle, validation_only);
    let covers = task.covers.clone();
    let id = add_task(dir, &deliverable, task)?;
    let mut output =
        json!({"tool": "add_task", "task_id": id, "deliverable": deliverable, "covers": covers});
    if let Some(warning) = warning {
        output["warnings"] = json!([warning]);
    }
    Ok(output)
}

/// `escalate_user` and `request_info` block until `prompter` returns the user's answer.
pub fn eval_control_tool_in(
    dir: &Path,
    prompter: &mut dyn UserPrompter,
    tool: &str,
    arguments: &serde_json::Value,
) -> Result<Value> {
    // Read before the tool runs: `finish_backlog` would already make it Phase 4.
    let phase_before = crate::infra::harness::workspace::project::project_harness_dir()
        .map(|dir_h| crate::infra::harness::logs::activity::current_phase_str(&dir_h))
        .unwrap_or_default();
    match tool {
        "finish_audit" => {
            let verdict = req_control_str(arguments, tool, "verdict")?;
            let transitions = finish_audit(dir, verdict)?;
            log_phase_transition(&phase_before, tool, &format!("verdict={verdict}"));
            Ok(
                json!({"tool": tool, "verdict": verdict, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "finish_review" => eval_finish_review(dir, &phase_before, arguments),
        "finish_specs" => {
            finish_specs(dir)?;
            log_phase_transition(&phase_before, tool, "specs finished");
            Ok(json!({
                "tool": tool,
                "next": "End your turn with a short summary: the user is then asked to go on.",
            }))
        }
        "finish_execution" => {
            let summary = arguments["summary"].as_str().unwrap_or_default();
            let file = finish_execution(dir, summary)?;
            log_phase_transition(&phase_before, tool, &format!("{file} written"));
            Ok(json!({
                "tool": tool,
                "file": file,
                "next": "End your turn with one sentence: the harness goes on with the next deliverable, or offers the review.",
            }))
        }
        "route_task" => {
            let next = arguments["next"].as_str().unwrap_or_default();
            let instructions = arguments["instructions"].as_str().unwrap_or_default();
            let route = crate::infra::harness::agents::lead::choose(dir, next, instructions)?;
            Ok(json!({
                "tool": tool,
                "next": route.next.as_str(),
                "then": "End your turn now, in one sentence: the harness goes on with your choice.",
            }))
        }
        "report_task" => eval_report_task(dir, arguments),
        "escalate_user" => {
            let message = req_control_str(arguments, tool, "message")?;
            let question = req_control_str(arguments, tool, "question")?;
            let result = escalate_user(prompter, message, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "request_info" => {
            let question = req_control_str(arguments, tool, "question")?;
            let result = request_info(prompter, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "finish_architecture" => {
            let transitions = finish_architecture(dir)?;
            log_phase_transition(&phase_before, tool, "architecture APPROVED");
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "add_task" => eval_add_task(dir, arguments),
        "release_deliverable" => {
            let deliverable = arguments
                .get("deliverable")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if deliverable.is_empty() {
                bail!("`release_deliverable` requires `deliverable`");
            }
            let actor = crate::infra::harness::runtime::actor::capture();
            crate::infra::harness::board::backlog::release_deliverable(
                &actor,
                dir,
                deliverable,
                &crate::infra::harness::runtime::build::is_running,
            )?;
            Ok(json!({"tool": tool, "deliverable": deliverable, "status": "released"}))
        }
        "finish_backlog" => {
            let notes = arguments
                .get("notes")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let transitions = finish_backlog(dir)?;
            log_phase_transition(
                &phase_before,
                tool,
                if notes.is_empty() {
                    "backlog APPROVED"
                } else {
                    notes
                },
            );
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        other => bail!("Not a control tool: {other}"),
    }
}
