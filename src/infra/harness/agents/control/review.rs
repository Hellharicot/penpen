use super::phases::finish_review;
use super::types::{Defect, REVIEW_VERDICTS, validate_verdict};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::Path;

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
        match defect.kind {
            crate::infra::harness::board::run::DefectKind::Objective => {
                if !specs.objectives.iter().any(|v| v.id == defect.objective) {
                    bail!(
                        "`{}` is not an objective of the specs. A finding that none states is a \
                         spec gap: put it in `spec_gaps` (or use `kind: \"invariant\"` if an \
                         existing repository test or architectural invariant fails)",
                        defect.objective
                    );
                }
            }
            crate::infra::harness::board::run::DefectKind::Invariant => {
                if defect.objective.trim().is_empty() {
                    bail!(
                        "An invariant defect requires a short identifier in `objective` \
                         (e.g. `mod_rs_only_declares_modules_and_imports`)"
                    );
                }
            }
        }
    }
    match (verdict, defects.is_empty()) {
        ("APPROVED", false) => {
            bail!("`APPROVED` with defects: give `CHANGES_REQUESTED`, or leave them out")
        }
        ("CHANGES_REQUESTED", true) => bail!(
            "`CHANGES_REQUESTED` without defects: list each one against its objective in \
             `defects`. Spec gaps alone do not block the review"
        ),
        _ => {}
    }
    let gap_ids = crate::infra::harness::board::inbox::add_gaps(dir, "the final review", gaps)?;
    let rejections = crate::infra::harness::board::run::final_rejections(dir)?;
    // A later review only reads what comes after it.
    let head = crate::infra::harness::workspace::git::head_commit();
    crate::infra::harness::board::run::set_final_reviewed(dir, &head)?;
    let mut outcome = json!({
        "tool": "finish_review",
        "verdict": verdict,
        "spec_gaps": gap_ids,
        "next": "End your turn with a one-paragraph summary: the user is then asked what to do.",
    });
    if verdict == "CHANGES_REQUESTED" && !defects.is_empty() && rejections < review_rounds {
        // Made into a deliverable once the turn ends, as the user may want to choose.
        let pending: Vec<_> = defects
            .iter()
            .cloned()
            .map(Defect::into_final_defect)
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
        .map(Defect::from_final_defect)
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

fn collect_correction_commands<'a>(
    deliverables: &'a [crate::infra::harness::board::backlog::Deliverable],
    covers: &[String],
    defects: &[Defect],
) -> Result<Vec<&'a str>> {
    let mut commands: Vec<&'a str> = vec![];
    let covering = deliverables
        .iter()
        .filter(|d| d.covers.iter().any(|v| covers.contains(v)));
    for command in covering.map(|d| d.acceptance_command()) {
        if !command.is_empty() && !commands.contains(&command) {
            commands.push(command);
        }
    }
    let has_invariant = defects
        .iter()
        .any(|d| d.kind == crate::infra::harness::board::run::DefectKind::Invariant);
    if has_invariant {
        for command in deliverables.iter().map(|d| d.acceptance_command()) {
            if !command.is_empty() && !commands.contains(&command) {
                commands.push(command);
            }
        }
    }
    if commands.is_empty() {
        bail!(
            "No deliverable covers {}: there is no acceptance command to check them",
            covers.join(", ")
        );
    }
    Ok(commands)
}

/// Adds the deliverable that corrects what the final review found, and starts it.
fn add_corrections(dir: &Path, defects: &[Defect]) -> Result<String> {
    use crate::infra::harness::board::backlog::{Deliverable, load_deliverables};
    let mut covers: Vec<String> = defects.iter().map(|v| v.objective.clone()).collect();
    covers.sort();
    covers.dedup();
    let deliverables = load_deliverables(dir)?;
    let commands = collect_correction_commands(&deliverables, &covers, defects)?;
    let defects: Vec<String> = defects
        .iter()
        .map(|v| match v.kind {
            crate::infra::harness::board::run::DefectKind::Objective => {
                format!("{}: {}", v.objective, v.finding)
            }
            crate::infra::harness::board::run::DefectKind::Invariant => {
                format!("[invariant] {}: {}", v.objective, v.finding)
            }
        })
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
        ..Default::default()
    };
    start_followup(dir, deliverable, |id, base| {
        crate::infra::harness::board::run::plan_corrections(dir, id, base, &defects).map(|_| ())
    })
}

/// Plans `deliverable` as follow-up work, once `record` saved what it corrects.
pub(super) fn start_followup(
    dir: &Path,
    deliverable: crate::infra::harness::board::backlog::Deliverable,
    record: impl FnOnce(&str, &str) -> Result<()>,
) -> Result<String> {
    use crate::infra::harness::board::backlog::{Deliverable, add_followup_deliverable};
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
        // Corrections are follow-up work and wait for their own future Build lease.
        increment: increment.clone(),
        ..deliverable
    };
    let id = add_followup_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        deliverable,
        increment.clone(),
    )?;
    let base = crate::infra::harness::workspace::git::head_commit();
    record(&id, &base)?;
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
    validate_verdict(verdict, &REVIEW_VERDICTS, "finish_review")?;
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let Some(deliverable) = deliverables.iter().find(|d| d.id == id) else {
        bail!("Deliverable `{id}` not found in `backlog.toml`");
    };
    for defect in defects {
        if defect.finding.is_empty() {
            bail!("A defect has no `finding`: say what is wrong, with the input and the result");
        }
        match defect.kind {
            crate::infra::harness::board::run::DefectKind::Objective => {
                if !deliverable.covers.contains(&defect.objective) {
                    bail!(
                        "`{}` is not an objective of {id} (it covers {}). A finding that none of \
                         them states is a spec gap: put it in `spec_gaps` (or use \
                         `kind: \"invariant\"` if an existing repository test or architectural \
                         invariant fails)",
                        defect.objective,
                        deliverable.covers.join(", ")
                    );
                }
            }
            crate::infra::harness::board::run::DefectKind::Invariant => {
                if defect.objective.trim().is_empty() {
                    bail!(
                        "An invariant defect requires a short identifier in `objective` \
                         (e.g. `mod_rs_only_declares_modules_and_imports`)"
                    );
                }
            }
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
             `ask_pentest` to verify the key observable behaviors and main risks not already \
             covered by existing tests"
        );
    }
    let gap_ids = crate::infra::harness::board::inbox::add_gaps(dir, id, gaps)?;
    let defects: Vec<String> = defects
        .iter()
        .map(|v| match v.kind {
            crate::infra::harness::board::run::DefectKind::Objective => {
                format!("{}: {}", v.objective, v.finding)
            }
            crate::infra::harness::board::run::DefectKind::Invariant => {
                format!("[invariant] {}: {}", v.objective, v.finding)
            }
        })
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
