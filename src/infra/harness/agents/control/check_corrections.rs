//! The deliverable that corrects what the final checks found.
use super::review::start_followup;
use crate::infra::harness::board::backlog::Deliverable;

use anyhow::Result;

use std::path::Path;

/// Stands for an objective, as a failing invariant does: a plan refuses a deliverable that
/// covers nothing, and would then refuse each increment after this one.
const COVERS: &str = "final-checks";

/// `failed` has each command, why it failed, and its output.
pub fn add_check_corrections(
    dir: &Path,
    failed: &[(String, String, String)],
    round: usize,
    max_command: usize,
) -> Result<String> {
    let defects: Vec<String> = failed
        .iter()
        .map(|(_, why, output)| {
            format!(
                "[invariant] {COVERS}: {why}. The tasks that fix it cover `{COVERS}`. Its output:\n\n{output}"
            )
        })
        .collect();
    let reasons: Vec<&str> = failed.iter().map(|(_, why, _)| why.as_str()).collect();
    let commands: Vec<&str> = failed.iter().map(|(line, ..)| line.as_str()).collect();
    let deliverable = Deliverable {
        commit_type: "fix".to_string(),
        title: format!("Fix the final checks (round {round})"),
        description: format!(
            "The final checks of the branch fail, on the code as it is now:\n\n- {}",
            reasons.join("\n- ")
        ),
        covers: vec![COVERS.to_string()],
        acceptance: acceptance(&commands, max_command),
        ..Default::default()
    };
    let id = start_followup(dir, deliverable, |id, base| {
        crate::infra::harness::board::run::plan_check_corrections(dir, id, base, &defects)
    })?;
    if dir.join("review.md").exists() {
        // A verdict on the branch as it was.
        crate::infra::harness::board::transitions::update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "review.md",
            &[("verdict", "PENDING")],
        )?;
    }
    Ok(id)
}

/// All run again afterwards, so the first is enough when they are too long for one line.
fn acceptance(commands: &[&str], max_command: usize) -> String {
    let all = commands.join(" && ");
    match commands.first() {
        Some(first) if all.chars().count() > max_command => (*first).to_string(),
        _ => all,
    }
}

/// How `PenShip` is asked for the tasks: no review found these, so none is to be read.
pub fn check_corrections_request(id: &str, defects: &[String]) -> Option<String> {
    let marker = format!("[invariant] {COVERS}:");
    // Those of the review of this deliverable come later, and are asked as usual.
    if defects.is_empty() || !defects.iter().all(|v| v.starts_with(&marker)) {
        return None;
    }
    Some(format!(
        "PenPen ran the final checks of the branch, and these fail:\n\n- {}\n\nAdd to {id} the \
         tasks that fix them, each with `{COVERS}` as what it covers and a success command that \
         fails until it is fixed. The code is all there: change only what the checks need.",
        defects.join("\n- ")
    ))
}
