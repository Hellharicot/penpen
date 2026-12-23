//! The tools pilots use to drive the phases, and those that ask the user a question.
//! None of them moves to the next phase: that is done with `:next`.
use crate::infra::harness::board::attempts::{forget_task, record_failure, report_scope_gap};
use crate::infra::harness::board::state::{Phase, Status};
use crate::infra::harness::board::transitions::update_state_typed;
use crate::infra::harness::runtime::approval::UserPrompter;
use crate::infra::harness::workspace::commit::git_commit_task;
use crate::infra::harness::workspace::git::CommitType;

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;

pub const CONTROL_TOOLS: [&str; 12] = [
    "route_task",
    "finish_specs",
    "finish_audit",
    "finish_execution",
    "finish_review",
    "report_task",
    "escalate_user",
    "request_info",
    "finish_architecture",
    "finish_backlog",
    "release_deliverable",
    "add_task",
];

pub fn is_control_tool(name: &str) -> bool {
    CONTROL_TOOLS.contains(&name)
}

/// `escalate_user` and `request_info` block until `prompter` returns the user's answer.
pub fn eval_control_tool_in(
    dir: &Path,
    prompter: &mut dyn UserPrompter,
    tool: &str,
    arguments: &serde_json::Value,
) -> Result<Value> {
    use serde_json::json;
    // Read before the tool runs: `finish_backlog` would already make it Phase 4.
    let phase_before = crate::infra::harness::workspace::project::project_harness_dir()
        .map(|dir_h| crate::infra::harness::logs::activity::current_phase_str(&dir_h))
        .unwrap_or_default();
    let log_phase_transition = |tool: &str, detail: &str| {
        if let Ok(dir_h) = crate::infra::harness::workspace::project::project_harness_dir() {
            let phase = phase_before.clone();
            let _ = crate::infra::harness::logs::activity::append_activity(
                &dir_h,
                crate::infra::harness::logs::activity::DEFAULT_ACTIVITY_LOG_MAX_LINES,
                &phase,
                "",
                "phase_transition",
                tool,
                detail,
                "",
                0,
                0,
                0,
                0,
                0.0,
            );
        }
    };
    match tool {
        "finish_audit" => {
            let verdict = arguments
                .get("verdict")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `verdict` for finish_audit")
                })?;
            let transitions = finish_audit(dir, verdict)?;
            log_phase_transition(tool, &format!("verdict={verdict}"));
            Ok(
                json!({"tool": tool, "verdict": verdict, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "finish_review" => {
            let verdict = arguments
                .get("verdict")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `verdict` for finish_review")
                })?;
            let defects = defects_argument(arguments);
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
                log_phase_transition(tool, &detail);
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
            log_phase_transition(tool, &detail);
            Ok(outcome)
        }
        "finish_specs" => {
            finish_specs(dir)?;
            log_phase_transition(tool, "specs finished");
            Ok(json!({
                "tool": tool,
                "next": "End your turn with a short summary: the user is then asked to go on.",
            }))
        }
        "finish_execution" => {
            let summary = arguments["summary"].as_str().unwrap_or_default();
            let file = finish_execution(dir, summary)?;
            log_phase_transition(tool, &format!("{file} written"));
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
        "report_task" => {
            let task_id = arguments
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `task_id` for report_task")
                })?;
            let status = arguments
                .get("status")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `status` for report_task")
                })?;
            let summary = arguments
                .get("summary")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `summary` for report_task")
                })?;
            let commit_type = arguments["type"].as_str().unwrap_or_default();
            let title = arguments["title"].as_str().unwrap_or_default();
            let missing_scope = arguments["missing_scope"].as_str().unwrap_or_default();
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
                let event = format!("_dev stopped, and _outliner completes the outline. {summary}");
                crate::infra::harness::agents::lead::tell(dir, task_id, &event);
                return Ok(json!({
                    "tool": tool,
                    "task_id": task_id,
                    "status": "blocked",
                    "next": "End your turn: the outline is completed, then you go on with it.",
                }));
            }
            let report = report_task(dir, task_id, status, commit_type, title, &summary)?;
            Ok(json!({
                "tool": tool,
                "task_id": report.task_id,
                "status": match report.status { TaskStatus::Done => "done", TaskStatus::Blocked => "blocked" },
                "committed": report.committed,
                "commit_message": report.commit_message,
                "failures": report.failures,
            }))
        }
        "escalate_user" => {
            let message = arguments
                .get("message")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `message` for escalate_user")
                })?;
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for escalate_user")
                })?;
            let result = escalate_user(prompter, message, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "request_info" => {
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for request_info")
                })?;
            let result = request_info(prompter, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "finish_architecture" => {
            let transitions = finish_architecture(dir)?;
            log_phase_transition(tool, "architecture APPROVED");
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "add_task" => {
            let text = |key: &str| arguments[key].as_str().unwrap_or_default().to_string();
            let list = |key: &str| -> Vec<String> {
                let items = arguments[key].as_array().into_iter().flatten();
                items.filter_map(|v| v.as_str().map(String::from)).collect()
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
                depends_on: list("depends_on"),
                covers: list("covers"),
                notes: text("notes"),
                validation_only,
                ..Default::default()
            };
            let covers = task.covers.clone();
            let id = add_task(dir, &deliverable, task)?;
            Ok(json!({"tool": tool, "task_id": id, "deliverable": deliverable, "covers": covers}))
        }
        "release_deliverable" => {
            let deliverable = arguments
                .get("deliverable")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if deliverable.is_empty() {
                bail!("`release_deliverable` requires `deliverable`");
            }
            crate::infra::harness::board::backlog::release_deliverable(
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

pub const AUDIT_VERDICTS: [&str; 2] = ["GO", "BLOCKED"];

pub const REVIEW_VERDICTS: [&str; 2] = ["APPROVED", "CHANGES_REQUESTED"];

fn validate_verdict(verdict: &str, allowed: &[&str], tool: &str) -> Result<()> {
    if allowed.contains(&verdict) {
        Ok(())
    } else {
        bail!(
            "Invalid verdict `{verdict}` for `{tool}` (expected {})",
            allowed.join(" | ")
        )
    }
}

/// Locks nothing: the user does.
pub fn finish_specs(dir: &Path) -> Result<()> {
    if crate::infra::harness::board::specs::load_specs_yaml(dir)?
        .objectives
        .is_empty()
    {
        bail!("`finish_specs` rejected: `specs.yaml` has no objective yet");
    }
    crate::infra::harness::runtime::routing::set_specs_finished(true);
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(())
}

pub fn finish_audit(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &AUDIT_VERDICTS, "finish_audit")?;
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "audit.md",
        &[("verdict", verdict)],
    )?;
    // A new verdict is a new question for the user.
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(Vec::new())
}

pub fn finish_review(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &REVIEW_VERDICTS, "finish_review")?;
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "review.md",
        &[("verdict", verdict)],
    )?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(Vec::new())
}

fn list_argument(arguments: &Value, key: &str) -> Vec<String> {
    let items = arguments[key].as_array().into_iter().flatten();
    items.filter_map(|v| v.as_str().map(String::from)).collect()
}

fn defects_argument(arguments: &Value) -> Vec<Defect> {
    let items = arguments["defects"].as_array().into_iter().flatten();
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().trim().to_string();
    items
        .map(|v| Defect {
            objective: text(v, "objective"),
            finding: text(v, "finding"),
        })
        .collect()
}

/// The verdict on the whole branch. With defects, and while `review_rounds` allows it, a
/// corrective deliverable is added: it covers their objectives, and is accepted by the
/// acceptance commands of the deliverables that cover them already. Phase 4 then builds and
/// reviews it, and the final review comes again. Otherwise the user decides.
pub fn finish_final_review(
    dir: &Path,
    verdict: &str,
    defects: &[Defect],
    gaps: &[String],
    review_rounds: usize,
) -> Result<Value> {
    use serde_json::json;
    validate_verdict(verdict, &REVIEW_VERDICTS, "finish_review")?;
    let specs = match crate::infra::harness::runtime::build::final_review_increment() {
        Some(id) => crate::infra::harness::board::increments::specs_for(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            &id,
        )?,
        None => crate::infra::harness::board::increments::planned_specs(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
        )?,
    };
    for defect in defects {
        if defect.finding.is_empty() {
            bail!("A defect has no `finding`: say what is wrong, with the input and the result");
        }
        if !specs.objectives.iter().any(|v| v.id == defect.objective) {
            bail!(
                "`{}` is not an objective of the specs. A finding that none states is a spec \
                 gap: put it in `spec_gaps`",
                defect.objective
            );
        }
    }
    if verdict == "APPROVED" && !defects.is_empty() {
        bail!("`APPROVED` with defects: give `CHANGES_REQUESTED`, or leave them out");
    }
    let gap_ids = crate::infra::harness::board::inbox::add_gaps(dir, "the final review", gaps)?;
    let rejections = crate::infra::harness::board::run::final_rejections(dir)?;
    let mut outcome = json!({
        "tool": "finish_review",
        "verdict": verdict,
        "spec_gaps": gap_ids,
        "next": "End your turn with a one-paragraph summary: the user is then asked what to do.",
    });
    if verdict == "CHANGES_REQUESTED" && !defects.is_empty() && rejections < review_rounds {
        // Made into a deliverable once the turn ends, as the user may want to choose.
        let pending: Vec<(String, String)> = defects
            .iter()
            .map(|v| (v.objective.clone(), v.finding.clone()))
            .collect();
        crate::infra::harness::board::run::set_final_defects(dir, &pending)?;
        outcome["corrections"] = "pending".into();
        outcome["next"] = "End your turn with a one-paragraph summary: a deliverable then \
                           corrects the defects, and the final review comes again."
            .into();
        return Ok(outcome);
    }
    finish_review(dir, verdict)?;
    Ok(outcome)
}

/// After the final review: makes its defects into a deliverable and starts it, or, when
/// `make` is false, leaves the verdict to the user. Returns the deliverable, if any.
pub fn settle_final_defects(dir: &Path, make: bool) -> Result<Option<String>> {
    let pending = crate::infra::harness::board::run::take_final_defects(dir)?;
    if pending.is_empty() {
        return Ok(None);
    }
    if !make {
        finish_review(dir, "CHANGES_REQUESTED")?;
        return Ok(None);
    }
    let defects: Vec<Defect> = pending
        .iter()
        .cloned()
        .map(|(objective, finding)| Defect { objective, finding })
        .collect();
    match add_corrections(dir, &defects) {
        Ok(id) => {
            crate::infra::harness::board::transitions::update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "review.md",
                &[("verdict", "PENDING")],
            )?;
            Ok(Some(id))
        }
        Err(err) => {
            crate::infra::harness::board::run::set_final_defects(dir, &pending)?;
            Err(err)
        }
    }
}

/// Adds the deliverable that corrects what the final review found, and starts it.
fn add_corrections(dir: &Path, defects: &[Defect]) -> Result<String> {
    use crate::infra::harness::board::backlog::{
        Deliverable, add_followup_deliverable, load_deliverables,
    };
    let mut covers: Vec<String> = defects.iter().map(|v| v.objective.clone()).collect();
    covers.sort();
    covers.dedup();
    let deliverables = load_deliverables(dir)?;
    let mut commands: Vec<&str> = vec![];
    let covering = deliverables
        .iter()
        .filter(|d| d.covers.iter().any(|v| covers.contains(v)));
    for command in covering.map(|d| d.acceptance_command()) {
        if !command.is_empty() && !commands.contains(&command) {
            commands.push(command);
        }
    }
    if commands.is_empty() {
        bail!(
            "No deliverable covers {}: there is no acceptance command to check them",
            covers.join(", ")
        );
    }
    let defects: Vec<String> = defects
        .iter()
        .map(|v| format!("{}: {}", v.objective, v.finding))
        .collect();
    let round = crate::infra::harness::board::run::final_rejections(dir)? + 1;
    // Their scope, when they share one.
    let mut scopes: Vec<&str> = deliverables
        .iter()
        .filter(|d| d.covers.iter().any(|v| covers.contains(v)))
        .map(|d| d.scope.as_str())
        .collect();
    scopes.dedup();
    let scope = match scopes.as_slice() {
        [one] => one.to_string(),
        _ => String::new(),
    };
    let increment = match crate::infra::harness::board::increments::current(dir)? {
        Some(inc) if !inc.planned => {
            crate::infra::harness::board::increments::last_planned(dir)?
                .ok_or_else(|| anyhow::anyhow!("No increment to follow up"))?
                .id
        }
        _ => crate::infra::harness::board::increments::create_followup(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
        )?,
    };
    let deliverable = Deliverable {
        commit_type: "fix".to_string(),
        scope,
        title: format!("Corrections from the final review (round {round})"),
        description: format!(
            "What the final review of the branch found:\n\n- {}",
            defects.join("\n- ")
        ),
        covers,
        acceptance: commands.join(" && "),
        // Corrections are follow-up work and wait for their own future EXEC lease.
        increment: increment.clone(),
        ..Default::default()
    };
    let id = add_followup_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        deliverable,
        increment.clone(),
    )?;
    let base = crate::infra::harness::workspace::git::head_commit();
    crate::infra::harness::board::run::plan_corrections(dir, &id, &base, &defects)?;
    if crate::infra::harness::board::increments::planning_id(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
    )?
    .as_deref()
        == Some(increment.as_str())
    {
        crate::infra::harness::board::increments::keep(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            crate::infra::harness::board::backlog::BACKLOG_FILE,
        )?;
        crate::infra::harness::board::increments::mark_planned(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
        )?;
    }
    Ok(id)
}

/// What a review found against an objective of the deliverable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Defect {
    pub objective: String,
    pub finding: String,
}

/// The verdict on the deliverable under review. A defect is stated against one of its
/// objectives: what no objective states is a spec gap, which goes to the inbox and does not
/// block it.
pub fn finish_deliverable_review(
    dir: &Path,
    id: &str,
    verdict: &str,
    defects: &[Defect],
    gaps: &[String],
) -> Result<Value> {
    use serde_json::json;
    validate_verdict(verdict, &REVIEW_VERDICTS, "finish_review")?;
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let Some(deliverable) = deliverables.iter().find(|d| d.id == id) else {
        bail!("Deliverable `{id}` not found in `backlog.yaml`");
    };
    for defect in defects {
        if defect.finding.is_empty() {
            bail!("A defect has no `finding`: say what is wrong, with the input and the result");
        }
        if !deliverable.covers.contains(&defect.objective) {
            bail!(
                "`{}` is not an objective of {id} (it covers {}). A finding that none of them \
                 states is a spec gap: put it in `spec_gaps`",
                defect.objective,
                deliverable.covers.join(", ")
            );
        }
    }
    match (verdict, defects.is_empty()) {
        ("APPROVED", false) => {
            bail!("`APPROVED` with defects: give `CHANGES_REQUESTED`, or leave them out")
        }
        ("CHANGES_REQUESTED", true) => bail!(
            "`CHANGES_REQUESTED` without defects: list each one against its objective in \
             `defects`. Spec gaps alone do not block the deliverable"
        ),
        _ => {}
    }
    if !crate::infra::harness::board::state::load_state(dir)?.tester_ran_tests {
        bail!(
            "no verdict yet: the tester has run no test in this review. Ask it with \
             `ask_tester` to try what the existing tests do not, objective by objective"
        );
    }
    let gap_ids = crate::infra::harness::board::inbox::add_gaps(dir, id, gaps)?;
    let defects: Vec<String> = defects
        .iter()
        .map(|v| format!("{}: {}", v.objective, v.finding))
        .collect();
    match verdict {
        "APPROVED" => crate::infra::harness::board::run::approve_deliverable(dir, id)?,
        _ => {
            crate::infra::harness::board::run::reopen_deliverable(dir, id, &defects)?;
        }
    }
    Ok(json!({
        "tool": "finish_review",
        "deliverable": id,
        "verdict": verdict,
        "spec_gaps": gap_ids,
        "next": "End your turn with a one-paragraph summary: the harness goes on.",
    }))
}

/// Set by the planner, it unlocks `add_task`. Requires a non-empty `architecture.md`.
pub fn finish_architecture(dir: &Path) -> Result<Vec<Phase>> {
    let path = crate::infra::harness::board::increments::document_path(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "architecture.md",
    );
    if !path.exists() {
        bail!("`finish_architecture` requires `architecture.md` to have been created (Phase 3)");
    }
    let body = std::fs::read_to_string(&path)
        .with_context(|| format!("Unable to read `{}`", path.display()))?;
    if body.trim().is_empty() {
        bail!(
            "`finish_architecture` requires a non-empty `architecture.md` — call `write_architecture` first"
        );
    }
    if path != dir.join("architecture.md") {
        let user_edited = dir.join("architecture.md").exists()
            && crate::infra::harness::board::state::changed_files(dir)?
                .iter()
                .any(|file| file == "architecture.md");
        if !user_edited {
            crate::infra::harness::board::copies::write_document(dir, "architecture.md", &body)?;
            crate::infra::harness::board::state::record_checksum(dir, "architecture.md")?;
        }
    }
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "architecture.md",
        &[("status", "APPROVED")],
    )?;
    Ok(Vec::new())
}

pub fn architecture_approved(dir: &Path) -> Result<bool> {
    let state = crate::infra::harness::board::state::simple_state(dir, "architecture.md")?;
    Ok(state.status == Some(Status::Approved))
}

/// Whether `architecture.md` is approved globally OR already snapshotted for the increment
/// owning `deliverable_id` (so Build-lane backlogger edits on an already-planned increment
/// are never blocked after `open_next_increment` resets global `architecture: DRAFT`).
pub fn architecture_approved_for_deliverable(dir: &Path, deliverable_id: &str) -> Result<bool> {
    if architecture_approved(dir)? {
        return Ok(true);
    }
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let Some(deliverable) = deliverables.iter().find(|d| d.id == deliverable_id) else {
        return Ok(false);
    };
    if deliverable.increment.is_empty() {
        return Ok(false);
    }
    Ok(
        crate::infra::harness::board::increments::increment_folder(dir, &deliverable.increment)
            .join("architecture.md")
            .is_file(),
    )
}

/// Whether `architecture.md` is approved globally or for the deliverable owning `task_id`.
pub fn architecture_approved_for_task(dir: &Path, task_id: &str) -> Result<bool> {
    if architecture_approved(dir)? {
        return Ok(true);
    }
    let Ok(task) = crate::infra::harness::board::backlog::read_task(dir, task_id) else {
        return Ok(false);
    };
    architecture_approved_for_deliverable(dir, &task.deliverable)
}

/// Requires `architecture: APPROVED` (globally or on the deliverable's planned increment).
pub fn add_task(
    dir: &Path,
    deliverable: &str,
    task: crate::infra::harness::board::backlog::PlannedTask,
) -> Result<String> {
    if !architecture_approved_for_deliverable(dir, deliverable)? {
        bail!(
            "`add_task` locked: requires `architecture: APPROVED` in `state.yaml` (call `finish_architecture` after `write_architecture`)"
        );
    }
    crate::infra::harness::board::backlog::add_task(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        deliverable,
        task,
    )
}

#[cfg(test)]
pub fn backlog_approved(dir: &Path) -> Result<bool> {
    let state = crate::infra::harness::board::state::simple_state(dir, "backlog.yaml")?;
    Ok(state.status == Some(Status::Approved))
}

/// Requires `specs: LOCKED`, `gate: APPROVED` (the audit verdict is not enough),
/// `architecture: APPROVED`, and a plan that [`check_plan`] accepts: deliverables covering
/// every objective of `specs.yaml`, each with tasks covering its own.
///
/// [`check_plan`]: crate::infra::harness::board::backlog::check_plan
pub fn finish_backlog(dir: &Path) -> Result<Vec<Phase>> {
    let _backlog =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::BACKLOG);
    let _specs =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let spec = crate::infra::harness::board::state::spec_state(dir)?;
    if spec.status != Some(Status::Locked) {
        bail!("`finish_backlog` locked: requires `specs: LOCKED` in `state.yaml`");
    }
    let audit = crate::infra::harness::board::state::audit_state(dir)?;
    if !audit.gate.is_some_and(|v| v.is_passed()) {
        bail!(
            "`finish_backlog` locked: requires `gate: APPROVED` or `SKIPPED` in `state.yaml` (never `audit: APPROVED` — audit GO+APPROVED is not enough)"
        );
    }
    if !architecture_approved(dir)? {
        bail!(
            "`finish_backlog` locked: requires `architecture: APPROVED` in `state.yaml` (call `finish_architecture` after `write_architecture`)"
        );
    }
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let specs = crate::infra::harness::board::increments::current_specs(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
    )?;
    let objectives: Vec<String> = specs.objectives.into_iter().map(|v| v.id).collect();
    let approval_id = crate::infra::harness::board::increments::planning_id(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
    )?;
    let deliverable_runs = crate::infra::harness::board::run::load_deliverable_runs(dir)?;
    let task_runs = crate::infra::harness::board::run::load_runs(dir)?;
    let mut errors = crate::infra::harness::board::backlog::check_plan_with_status(
        &deliverables,
        &objectives,
        &deliverable_runs,
        &task_runs,
    );
    if let Some(id) = approval_id.as_deref() {
        let increment = crate::infra::harness::board::increments::get(dir, id)?;
        if increment.planned {
            bail!(
                "Increment `{}` is already approved and frozen",
                increment.id
            );
        }
        errors.extend(crate::infra::harness::board::backlog::check_increment(
            &deliverables,
            &increment,
            &deliverable_runs,
        ));
    }
    if !errors.is_empty() {
        bail!(
            "`finish_backlog` rejected, the plan in `backlog.yaml` is not complete:\n- {}",
            errors.join("\n- ")
        );
    }
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "backlog.yaml",
        &[("status", "APPROVED")],
    )?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    Ok(Vec::new())
}

/// Written by the lead once the deliverable that is building has passed its acceptance,
/// or the user accepted it. Returns the file it went to.
pub fn finish_execution(dir: &Path, summary: &str) -> Result<String> {
    if summary.trim().is_empty() {
        bail!("`summary` is empty: write the summary of the deliverable, for the reviewer");
    }
    let Some(id) = crate::infra::harness::board::run::building_deliverable(dir)? else {
        bail!("`finish_execution` rejected: no deliverable is being built");
    };
    let tasks = crate::infra::harness::board::backlog::load_backlog(dir)?;
    let pending: Vec<&str> = tasks
        .iter()
        .filter(|t| t.deliverable == id && !t.status().is_closed())
        .map(|t| t.id.as_str())
        .collect();
    if !pending.is_empty() {
        bail!(
            "`finish_execution` rejected: tasks of {id} still to finish: {}",
            pending.join(", ")
        );
    }
    let file = crate::infra::harness::board::folders::execution_file(&id);
    std::fs::create_dir_all(
        dir.join(crate::infra::harness::board::folders::deliverable_folder(
            &id,
        )),
    )?;
    crate::infra::harness::board::state::write_body(dir, &file, summary)?;
    Ok(file)
}

/// Each deliverable is built or accepted, with its summary: the review can start.
#[cfg(test)]
pub fn execution_approved(dir: &Path) -> Result<bool> {
    if !crate::infra::harness::board::backlog::all_deliverables_finished(dir)? {
        return Ok(false);
    }
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let has_summary = |id: &str| {
        dir.join(crate::infra::harness::board::folders::execution_file(id))
            .exists()
    };
    Ok(deliverables.iter().all(|d| has_summary(&d.id)))
}

pub fn is_valid_task_id(task_id: &str) -> bool {
    match task_id.strip_prefix("T-") {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Done,
    Blocked,
}

impl TaskStatus {
    pub fn parse(v: &str) -> Result<TaskStatus> {
        match v {
            "done" => Ok(TaskStatus::Done),
            "blocked" => Ok(TaskStatus::Blocked),
            other => bail!("Invalid task status `{other}` (expected done | blocked)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReport {
    pub task_id: String,
    pub status: TaskStatus,
    pub committed: bool,
    pub commit_message: Option<String>,
    pub failures: usize,
}

/// `done` commits the working tree if it is dirty. `blocked` leaves the task pending, and
/// keeps the reason for the next attempt.
pub fn report_task(
    dir: &Path,
    task_id: &str,
    status: &str,
    commit_type: &str,
    title: &str,
    summary: &str,
) -> Result<TaskReport> {
    if !is_valid_task_id(task_id) {
        bail!("Invalid task_id `{task_id}` (expected `^T-\\d+$`, e.g. T-1)");
    }
    let status = TaskStatus::parse(status)?;
    match status {
        TaskStatus::Done => {
            let commit_type = CommitType::parse(commit_type)?;
            crate::infra::harness::board::backlog::mark_task_done(dir, task_id)?;
            let tasks = crate::infra::harness::board::backlog::load_backlog(dir)?;
            let task = tasks
                .into_iter()
                .find(|t| t.id == task_id)
                .ok_or_else(|| anyhow::anyhow!("Task `{task_id}` not found in `backlog.yaml`"))?;
            let title = match title.trim() {
                "" => &task.title,
                title => title,
            };
            let scope = crate::infra::harness::workspace::commit::task_scope(dir, &task);
            let commit_message = crate::infra::harness::workspace::git::conventional_subject(
                commit_type,
                &scope,
                title,
            );
            let committed = git_commit_task(dir, task_id, commit_type, title, summary)?;
            forget_task(task_id);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed,
                commit_message: committed.then_some(commit_message),
                failures: 0,
            })
        }
        TaskStatus::Blocked => {
            let failures = record_failure(task_id, summary);
            let event = format!("_dev reported {task_id} as blocked:\n\n{summary}");
            crate::infra::harness::agents::lead::tell(dir, task_id, &event);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed: false,
                commit_message: None,
                failures,
            })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingResult {
    pub tool: &'static str,
    pub message: String,
    pub answer: String,
}

pub fn escalate_user(
    prompter: &mut dyn UserPrompter,
    message: &str,
    question: &str,
) -> Result<BlockingResult> {
    if message.trim().is_empty() || question.trim().is_empty() {
        bail!("`escalate_user` requires a non-empty `message` and `question`");
    }
    let answer = prompter
        .prompt(&format!("{message}\n{question}"))
        .context("`escalate_user`: user prompt failed")?;
    Ok(BlockingResult {
        tool: "escalate_user",
        message: message.to_string(),
        answer,
    })
}

pub fn request_info(prompter: &mut dyn UserPrompter, question: &str) -> Result<BlockingResult> {
    if question.trim().is_empty() {
        bail!("`request_info` requires a non-empty `question`");
    }
    let answer = prompter
        .prompt(question)
        .context("`request_info`: user prompt failed")?;
    Ok(BlockingResult {
        tool: "request_info",
        message: question.to_string(),
        answer,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Path, TaskStatus, backlog_approved, finish_architecture, finish_backlog, finish_execution,
        report_task, update_state_typed,
    };
    use crate::infra::harness::board::backlog::{Deliverable, add_task};
    use crate::infra::harness::runtime::approval::{ReplPrompter, UserPrompter};

    use crate::infra::harness::board::transitions::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    #[test]
    fn specs_without_an_objective_are_not_finished() {
        let dir = std::env::temp_dir().join(format!("penpen-finish-specs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(super::finish_specs(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repl_prompter_fails_closed_without_tty() {
        if *crate::base::IS_STDIN_TERMINAL {
            return;
        }
        let mut prompter = ReplPrompter;
        let err = prompter.prompt("question?").unwrap_err();
        assert!(err.to_string().contains("fail-closed"), "err: {err}");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-control-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn phase4_blackboard(dir: &Path) {
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "audit.md",
            "verdict: GO\ngate: APPROVED",
            "# Audit\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "backlog.yaml",
            "status: APPROVED",
            "deliverables: []\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "architecture.md",
            "status: APPROVED",
            "# Architecture\n",
        )
        .unwrap();
        crate::infra::harness::board::backlog::save_tasks(
            dir,
            &[crate::infra::harness::board::backlog::PlannedTask {
                id: "T-1".into(),
                title: "task one".into(),
                description: String::new(),
                oracle: String::new(),
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                validation_only: false,
            }],
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "review.md",
            "verdict: PENDING",
            "# Review\n",
        )
        .unwrap();
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let _ = git_in_out(dir, args);
    }

    fn git_in_out(dir: &Path, args: &[&str]) -> (bool, String) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git must be runnable");
        assert!(out.status.success(), "git {args:?} failed");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    }

    fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::infra::harness::test_support::CWD_TEST_LOCK
            .lock()
            .unwrap();
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(dir).unwrap();
        let out = f();
        env::set_current_dir(cwd).unwrap();
        out
    }

    #[test]
    fn finish_execution_errors_while_tasks_pending() {
        let dir = temp_dir("exec-pending");
        phase4_blackboard(&dir);
        let err = finish_execution(&dir, "summary").unwrap_err();
        assert!(err.to_string().contains("no deliverable"), "got: {err}");
        crate::infra::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
        let err = finish_execution(&dir, "summary").unwrap_err();
        assert!(err.to_string().contains("T-1"), "got: {err}");
        assert!(!dir.join("deliverables").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_deliverable_review_sorts_defects_from_spec_gaps() {
        use super::{Defect, finish_deliverable_review};
        use crate::infra::harness::board::backlog::{PlannedTask, planned, save_tasks};
        use crate::infra::harness::board::run;
        use crate::infra::harness::board::run::DeliverableStatus;
        let dir = temp_dir("deliverable-review");
        let task = PlannedTask {
            covers: vec!["OBJ-1".into()],
            ..planned("T-1", "t", &[])
        };
        save_tasks(&dir, &[task]).unwrap();
        run::start_deliverable(&dir, "D-1", "base").unwrap();
        run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
        run::start_review(&dir, "D-1").unwrap();
        let defect = |objective: &str| Defect {
            objective: objective.into(),
            finding: "an empty cart gives 1".into(),
        };
        let review = |verdict, defects: &[Defect]| {
            let gaps = ["two equal prices".to_string()];
            finish_deliverable_review(&dir, "D-1", verdict, defects, &gaps)
        };
        let err = review("CHANGES_REQUESTED", &[defect("OBJ-7")]).unwrap_err();
        assert!(err.to_string().contains("spec gap"), "{err}");
        let err = review("APPROVED", &[defect("OBJ-1")]).unwrap_err();
        assert!(err.to_string().contains("with defects"), "{err}");
        let err = review("CHANGES_REQUESTED", &[]).unwrap_err();
        assert!(err.to_string().contains("without defects"), "{err}");
        let err = review("CHANGES_REQUESTED", &[defect("OBJ-1")]).unwrap_err();
        assert!(err.to_string().contains("tester"), "{err}");
        assert!(
            crate::infra::harness::board::inbox::load_gaps(&dir)
                .unwrap()
                .is_empty()
        );

        crate::infra::harness::board::state::set_tester_ran_tests(&dir, true).unwrap();
        let out = review("CHANGES_REQUESTED", &[defect("OBJ-1")]).unwrap();
        assert_eq!(out["spec_gaps"], serde_json::json!(["G-1"]));
        let reopened = run::deliverable_run(&dir, "D-1").unwrap();
        assert_eq!(reopened.status, DeliverableStatus::Building);
        assert_eq!(reopened.rejections, 1);
        assert_eq!(reopened.defects, ["OBJ-1: an empty cart gives 1"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_final_review_has_its_defects_corrected_in_a_new_deliverable() {
        use super::{Defect, finish_final_review, settle_final_defects};
        use crate::infra::harness::board::backlog::{
            Deliverable, add_deliverable, load_deliverables,
        };
        use crate::infra::harness::board::run;
        use crate::infra::harness::board::run::DeliverableStatus;
        let dir = temp_dir("final-review");
        phase4_blackboard(&dir);
        let deliverable = |covers: &[&str], acceptance: &str| Deliverable {
            title: "d".into(),
            covers: covers.iter().map(|v| v.to_string()).collect(),
            acceptance: acceptance.into(),
            ..Default::default()
        };
        for title in ["one", "two"] {
            crate::infra::harness::board::specs::add_spec(&dir, title, "g", "w", "t", &[], &[])
                .unwrap();
        }
        crate::infra::harness::board::increments::lock(&dir).unwrap();
        crate::infra::harness::board::increments::mark_planned(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
        )
        .unwrap();
        // `phase4_blackboard` already has D-1, which covers nothing of these.
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable(&["OBJ-1"], "cargo test a"),
        )
        .unwrap();
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            deliverable(&["OBJ-1", "OBJ-2"], "cargo test b"),
        )
        .unwrap();
        let defect = |objective: &str| Defect {
            objective: objective.into(),
            finding: "the total is off by one".into(),
        };
        let gaps = ["rounding".to_string()];
        let err = finish_final_review(&dir, "CHANGES_REQUESTED", &[defect("OBJ-9")], &gaps, 2)
            .unwrap_err();
        assert!(err.to_string().contains("spec gap"), "{err}");

        let defects = [defect("OBJ-2"), defect("OBJ-1")];
        let out = finish_final_review(&dir, "CHANGES_REQUESTED", &defects, &gaps, 2).unwrap();
        assert_eq!(out["corrections"], "pending", "{out}");
        assert_eq!(
            settle_final_defects(&dir, true).unwrap().as_deref(),
            Some("D-4")
        );
        assert_eq!(settle_final_defects(&dir, true).unwrap(), None);
        let added = load_deliverables(&dir).unwrap().pop().unwrap();
        assert_eq!(added.covers, ["OBJ-1", "OBJ-2"]);
        assert_eq!(added.acceptance, "cargo test a && cargo test b");
        let started = run::deliverable_run(&dir, "D-4").unwrap();
        assert_eq!(started.status, DeliverableStatus::Planned);
        assert_eq!(started.defects.len(), 2);
        assert_eq!(added.increment, "I-2");
        assert_eq!(run::final_rejections(&dir).unwrap(), 1);
        let review = crate::infra::harness::board::state::simple_state(&dir, "review.md").unwrap();
        assert_eq!(
            review.verdict,
            Some(crate::infra::harness::board::state::Verdict::Pending)
        );

        // The user can decline it, then decides in the closing menu.
        finish_final_review(&dir, "CHANGES_REQUESTED", &defects, &[], 2).unwrap();
        assert_eq!(settle_final_defects(&dir, false).unwrap(), None);
        let review = crate::infra::harness::board::state::simple_state(&dir, "review.md").unwrap();
        assert_eq!(
            review.verdict,
            Some(crate::infra::harness::board::state::Verdict::ChangesRequested)
        );
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "review.md",
            &[("verdict", "PENDING")],
        )
        .unwrap();

        // Once `review_rounds` is reached, the user decides.
        let out = finish_final_review(&dir, "CHANGES_REQUESTED", &defects, &[], 1).unwrap();
        assert!(out["corrections"].is_null(), "{out}");
        let review = crate::infra::harness::board::state::simple_state(&dir, "review.md").unwrap();
        assert_eq!(
            review.verdict,
            Some(crate::infra::harness::board::state::Verdict::ChangesRequested)
        );
        assert_eq!(
            crate::infra::harness::board::inbox::load_gaps(&dir)
                .unwrap()
                .len(),
            1
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_rejects_drafting_or_superseded_coverage() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
                crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
            }
        }
        let dir = temp_dir("approval-superseded");
        crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
        crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[])
            .unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "audit.md").unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "audit.md",
            &[("gate", "SKIPPED")],
        )
        .unwrap();
        crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md")
            .unwrap();
        crate::infra::harness::board::state::write_body(
            &dir,
            "architecture.md",
            "# Architecture\n",
        )
        .unwrap();
        finish_architecture(&dir).unwrap();
        crate::infra::harness::board::increments::ensure_increment_architecture(&dir, "I-1")
            .unwrap();
        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
        crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-1".into()));
        let _reset = Reset;
        crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "only coverage".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            crate::infra::harness::board::backlog::PlannedTask {
                title: "only task".into(),
                covers: vec!["OBJ-1".into()],
                oracle: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();

        // Still drafting: finish_backlog rejects until released.
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("still drafting"), "{err}");

        crate::infra::harness::board::backlog::release_deliverable(
            &dir,
            "D-1",
            &crate::infra::harness::runtime::build::is_running,
        )
        .unwrap();
        crate::infra::harness::board::backlog::remove_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
        )
        .unwrap();

        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("OBJ-1"), "{err}");
        assert!(
            !crate::infra::harness::board::increments::current(&dir)
                .unwrap()
                .unwrap()
                .planned
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_correction_creation_restores_pending_defects() {
        use super::settle_final_defects;
        use crate::infra::harness::board::backlog::{Deliverable, add_deliverable};
        let dir = temp_dir("correction-restore");
        phase4_blackboard(&dir);
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "covered".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let pending = vec![("OBJ-1".to_string(), "wrong result".to_string())];
        crate::infra::harness::board::run::set_final_defects(&dir, &pending).unwrap();

        let err = settle_final_defects(&dir, true).unwrap_err();
        assert!(err.to_string().contains("No increment"), "{err}");
        assert_eq!(
            crate::infra::harness::board::run::take_final_defects(&dir).unwrap(),
            pending
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_done_on_clean_tree_makes_no_commit() {
        let dir = temp_dir("task-clean");
        phase4_blackboard(&dir);
        let repo = temp_dir("task-clean-repo");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);

        let report = with_cwd(&repo, || {
            report_task(&dir, "T-1", "done", "feat", "", "descriptive summary").unwrap()
        });
        assert_eq!(report.status, TaskStatus::Done);
        assert!(!report.committed, "clean tree must not produce a commit");
        let tasks = crate::infra::harness::board::backlog::load_backlog(&dir).unwrap();
        assert_eq!(
            tasks[0].status(),
            crate::infra::harness::board::run::TaskStatus::Done,
            "task must be done"
        );
        assert_eq!(
            crate::infra::harness::board::attempts::failure_count("T-1"),
            0
        );
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn report_task_done_dirty_tree_commits_a_conventional_commit() {
        let dir = temp_dir("task-dirty");
        phase4_blackboard(&dir);
        let repo = temp_dir("task-dirty-repo");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);
        fs::write(repo.join("dirty.txt"), "work\n").unwrap();

        let summary = "Add unit tests for the harness module";
        // Its deliverable has no scope.
        let expected = format!("test: {summary}");

        let report = with_cwd(&repo, || {
            report_task(&dir, "T-1", "done", "test", summary, "More about it").unwrap()
        });
        assert!(report.committed, "dirty tree must produce a commit");
        assert_eq!(report.commit_message.as_deref(), Some(expected.as_str()));
        let (_, log) = git_in_out(&repo, &["log", "-1", "--format=%B"]);
        assert!(log.starts_with(&expected), "{log}");
        assert!(log.contains("More about it"), "{log}");
        // Task commits carry the PenPen signature (without review or human lines yet).
        assert!(log.contains("Built with PenPen"), "{log}");
        assert!(!log.contains("AI review"), "{log}");
        assert!(!log.contains("Human:"), "{log}");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    fn phase3_blackboard(dir: &Path) {
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "audit.md",
            "verdict: GO\ngate: APPROVED",
            "# Audit\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "architecture.md",
            "status: APPROVED",
            "# Architecture\n",
        )
        .unwrap();
        crate::infra::harness::board::specs::persist_specs_yaml(
            dir,
            &crate::infra::harness::board::specs::SpecsYaml {
                objectives: vec![
                    crate::infra::harness::board::specs::SpecObjective {
                        id: "OBJ-1".into(),
                        title: "t".into(),
                        given: "g".into(),
                        when: "w".into(),
                        then: "t".into(),
                        examples: Vec::new(),
                        covers: Vec::new(),
                    },
                    crate::infra::harness::board::specs::SpecObjective {
                        id: "OBJ-2".into(),
                        title: "u".into(),
                        given: "g".into(),
                        when: "w".into(),
                        then: "t".into(),
                        examples: Vec::new(),
                        covers: Vec::new(),
                    },
                ],
                next_id: 3,
            },
        )
        .unwrap();
        crate::infra::harness::board::backlog::save_tasks(
            dir,
            &[
                crate::infra::harness::board::backlog::PlannedTask {
                    id: "T-1".into(),
                    title: "task one".into(),
                    description: String::new(),
                    oracle: String::new(),
                    depends_on: Vec::new(),
                    covers: vec!["OBJ-1".into()],
                    notes: String::new(),
                    validation_only: false,
                },
                crate::infra::harness::board::backlog::PlannedTask {
                    id: "T-2".into(),
                    title: "task two".into(),
                    description: String::new(),
                    oracle: String::new(),
                    depends_on: Vec::new(),
                    covers: vec!["OBJ-2".into()],
                    notes: String::new(),
                    validation_only: false,
                },
            ],
        )
        .unwrap();
    }

    #[test]
    fn finish_backlog_requires_specs_locked() {
        let dir = temp_dir("finish-backlog-specs");
        phase3_blackboard(&dir);
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            &[("status", "DRAFT")],
        )
        .unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("specs: LOCKED"), "got: {err}");
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_requires_gate_approved_not_audit_approved() {
        let dir = temp_dir("finish-backlog-gate");
        phase3_blackboard(&dir);
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "audit.md",
            &[("verdict", "APPROVED"), ("gate", "PENDING")],
        )
        .unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("gate: APPROVED"), "got: {err}");
        assert!(err.to_string().contains("audit: APPROVED"), "got: {err}");
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn coverage_rejects_cover_all_task_over_five_objectives() {
        let dir = temp_dir("coverage-coverall");
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "audit.md",
            "verdict: GO\ngate: APPROVED",
            "# Audit\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Architecture\n",
        )
        .unwrap();
        let objectives: Vec<crate::infra::harness::board::specs::SpecObjective> = (1..=6)
            .map(|i| crate::infra::harness::board::specs::SpecObjective {
                id: format!("OBJ-{i}"),
                title: format!("objective {i}"),
                given: String::new(),
                when: String::new(),
                then: String::new(),
                examples: Vec::new(),
                covers: Vec::new(),
            })
            .collect();
        crate::infra::harness::board::specs::persist_specs_yaml(
            &dir,
            &crate::infra::harness::board::specs::SpecsYaml {
                objectives,
                next_id: 7,
            },
        )
        .unwrap();
        crate::infra::harness::board::backlog::save_tasks(
            &dir,
            &[crate::infra::harness::board::backlog::PlannedTask {
                id: "T-1".into(),
                title: "do everything".into(),
                description: String::new(),
                oracle: String::new(),
                depends_on: Vec::new(),
                covers: (1..=6).map(|i| format!("OBJ-{i}")).collect(),
                notes: String::new(),
                validation_only: false,
            }],
        )
        .unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        for i in 1..=6 {
            assert!(
                err.to_string().contains(&format!("OBJ-{i}")),
                "expected OBJ-{i}: {err}"
            );
        }
        assert!(
            err.to_string().contains("no task of D-1 covers"),
            "expected a clear message: {err}"
        );
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_task_stays_unlocked_for_planned_increment_after_open_next_increment() {
        use super::{
            add_task, architecture_approved, architecture_approved_for_deliverable,
            architecture_approved_for_task, finish_architecture,
        };
        let dir = std::env::temp_dir().join(format!("penpen-ctrl-arch-inc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
        crate::infra::harness::board::specs::add_spec(&dir, "first", "g", "w", "t", &[], &[])
            .unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md")
            .unwrap();
        std::fs::write(dir.join("architecture.md"), "# Design\n").unwrap();
        finish_architecture(&dir).unwrap();
        crate::infra::harness::board::backlog::ensure_backlog_file(&dir).unwrap();
        let d_id = crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            crate::infra::harness::board::backlog::Deliverable {
                title: "first deliverable".into(),
                increment: "I-1".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "cargo test".into(),
                ..Default::default()
            },
        )
        .unwrap();

        // Opening the next increment resets global architecture.md back to DRAFT.
        crate::infra::harness::flow::phases::open_next_increment(&dir).unwrap();
        assert!(!architecture_approved(&dir).unwrap());
        assert!(architecture_approved_for_deliverable(&dir, &d_id).unwrap());

        // Build-lane backlogger can still add a task to I-1's deliverable.
        let task = crate::infra::harness::board::backlog::planned("", "follow-up task", &[]);
        let t_id = add_task(&dir, &d_id, task).unwrap();
        assert!(architecture_approved_for_task(&dir, &t_id).unwrap());

        // Unknown / unapproved deliverable remains locked.
        assert!(!architecture_approved_for_deliverable(&dir, "D-99").unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_architecture_preserves_user_edited_live_architecture() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::infra::harness::lane::set_current_for_test(
                    crate::infra::harness::lane::Lane::Design,
                );
                crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
            }
        }
        let dir = temp_dir("arch-user-edit");
        crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
        crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[])
            .unwrap();
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "specs.yaml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md")
            .unwrap();
        crate::infra::harness::board::state::write_body(&dir, "architecture.md", "# Initial\n")
            .unwrap();
        crate::infra::harness::board::state::record_checksum(&dir, "architecture.md").unwrap();
        crate::infra::harness::board::increments::ensure_increment_architecture(&dir, "I-1")
            .unwrap();

        // Simulate user editing the live architecture while Plan edits the increment copy.
        std::fs::write(dir.join("architecture.md"), "# User Edited Live\n").unwrap();
        crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
        crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-1".into()));
        let _reset = Reset;
        let inc_arch = crate::infra::harness::board::increments::increment_folder(&dir, "I-1")
            .join("architecture.md");
        std::fs::write(&inc_arch, "# Planned Snapshot\n").unwrap();

        finish_architecture(&dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("architecture.md")).unwrap(),
            "# User Edited Live\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn final_review_uses_pinned_increment_and_creates_corrections_while_next_plans() {
        use super::{Defect, finish_final_review, settle_final_defects};
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::infra::harness::runtime::build::set_final_review_increment(None);
            }
        }
        let dir = temp_dir("pinned-review");
        phase4_blackboard(&dir);
        crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[])
            .unwrap();
        crate::infra::harness::board::increments::lock(&dir).unwrap();
        crate::infra::harness::board::increments::mark_planned(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
        )
        .unwrap();
        crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            crate::infra::harness::board::backlog::Deliverable {
                title: "first".into(),
                increment: "I-1".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();

        // While I-1 is under final review, I-2 is locked & unplanned.
        crate::infra::harness::board::specs::add_spec(&dir, "two", "g", "w", "t", &[], &[])
            .unwrap();
        crate::infra::harness::board::increments::lock(&dir).unwrap();
        crate::infra::harness::runtime::build::set_final_review_increment(Some("I-1".into()));
        let _reset = Reset;

        // OBJ-2 belongs to unplanned I-2, not pinned I-1 -> rejected!
        let err = finish_final_review(
            &dir,
            "CHANGES_REQUESTED",
            &[Defect {
                objective: "OBJ-2".into(),
                finding: "wrong scope".into(),
            }],
            &[],
            2,
        )
        .unwrap_err();
        assert!(err.to_string().contains("OBJ-2"), "{err}");

        // OBJ-1 belongs to pinned I-1 -> accepted, and corrections attach without breaking I-2.
        finish_final_review(
            &dir,
            "CHANGES_REQUESTED",
            &[Defect {
                objective: "OBJ-1".into(),
                finding: "broken".into(),
            }],
            &[],
            2,
        )
        .unwrap();
        let correction = settle_final_defects(&dir, true).unwrap().unwrap();
        let deliverables = crate::infra::harness::board::backlog::load_deliverables(&dir).unwrap();
        let fix = deliverables.iter().find(|d| d.id == correction).unwrap();
        assert_eq!(fix.increment, "I-1");
        assert!(
            !crate::infra::harness::board::increments::get(&dir, "I-2")
                .unwrap()
                .planned
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_task_rejects_non_boolean_validation_only() {
        let dir = temp_dir("add-task-validation-only");
        phase3_blackboard(&dir);
        let mut prompter = ReplPrompter;
        let err = super::eval_control_tool_in(
            &dir,
            &mut prompter,
            "add_task",
            &serde_json::json!({"deliverable": "D-1", "title": "check", "validation_only": "yes"}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("must be a boolean"), "{err}");

        let ok = super::eval_control_tool_in(
            &dir,
            &mut prompter,
            "add_task",
            &serde_json::json!({"deliverable": "D-1", "title": "check", "validation_only": true}),
        )
        .unwrap();
        let id = ok["task_id"].as_str().unwrap();
        assert!(
            crate::infra::harness::board::backlog::read_task(&dir, id)
                .unwrap()
                .validation_only
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
