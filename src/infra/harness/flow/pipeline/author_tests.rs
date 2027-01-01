//! Background author-only `PenTest` pass for one built deliverable while Build continues.
//!
//! Exports the deliverable's pinned commit into an isolated author-only copy (no compilation,
//! no `TESTER_BUILD_LOCK`), asks `PenTest` to write black-box tests covering the deliverable's
//! objectives, and saves the new test files/patches into the persistent temporary suite overlay
//! so `final_review` can compile, run, and refine everything in one grouped pass.
use super::tag_objectives::deliverable_objectives;
use crate::base::AbortSignal;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::run_subagent_session_with_abort;
use crate::infra::harness::agents::tester_turn::TesterTurn;
use crate::infra::harness::board::backlog::Deliverable;
use crate::infra::harness::board::run;
use crate::infra::harness::logs::activity::with_subject;
use crate::infra::harness::sandbox::suite;
use crate::infra::tools::snapshot::git_in;

use anyhow::Result;
use serde_json::json;

use std::path::Path;

fn build_author_prompt(
    deliverable: &Deliverable,
    base: &str,
    head: &str,
    objectives: &[(String, String)],
    diff_stat: &str,
) -> String {
    let mut lines = vec![
        "Mode: AUTHOR-ONLY (background pass while Build continues).".to_string(),
        "Write focused black-box tests for the objectives below and DO NOT run `run_check` or `run_oracle` (compiling and running happen once at the end of Build).".to_string(),
        format!(
            "Name any new test file after `{}` (e.g. `review_{}`) so tests authored for different deliverables never collide.",
            deliverable.id.to_lowercase(),
            deliverable.id.to_lowercase().replace('-', "_"),
        ),
        "Prefer standalone new test files over appending to existing repository test files so the overlay stays clean and editable across review rounds.".to_string(),
        String::new(),
        format!("Deliverable: {} — {}", deliverable.id, deliverable.title),
        format!("Pinned commit: `{head}` (diff from `{base}`)"),
    ];
    if !diff_stat.trim().is_empty() {
        lines.push(String::new());
        lines.push("Changed files summary:".to_string());
        lines.push(diff_stat.trim().to_string());
    }
    lines.push(String::new());
    lines.push("Objectives to verify:".to_string());
    if objectives.is_empty() {
        lines.push("- (none listed)".to_string());
    } else {
        for (id, desc) in objectives {
            lines.push(format!("- {id}: {desc}"));
        }
    }
    lines.push(String::new());
    lines.push(
        "Finish with a short summary listing each test file you wrote, the objectives it checks, and any behavior that needs manual visual verification."
            .to_string(),
    );
    lines.join("\n")
}

/// Runs an author-only `PenTest` pass against `deliverable`'s pinned commit and stores any
/// written tests in the persistent temporary suite overlay.
pub(super) async fn author_deliverable_tests(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let id = &deliverable.id;
    let deliv_run = run::deliverable_run(dir, id)?;
    let (base, head) = (deliv_run.base, deliv_run.head);
    if head.is_empty() {
        return Ok(());
    }
    let objectives = deliverable_objectives(dir, deliverable);
    let diff_stat = crate::infra::harness::workspace::project::project_root()
        .ok()
        .and_then(|root| git_in(&root, &["diff", "--stat", &format!("{base}..{head}")], None).ok())
        .unwrap_or_default();

    let turn = TesterTurn::start_author(config, &head)?;
    let prompt = build_author_prompt(deliverable, &base, &head, &objectives.covered, &diff_stat);
    let session = format!("PenTest-author-{id}");
    let ctx = turn.context();
    let max_rounds = ctx
        .settings
        .harness
        .read()
        .max_rounds_before_nudge_for("PenTest");
    let (notes, _, _, _, _) = with_subject(
        format!("{id}/author"),
        run_subagent_session_with_abort(
            &ctx,
            "PenTest",
            &session,
            false,
            &prompt,
            max_rounds,
            Some(abort_signal.clone()),
        ),
    )
    .await?;

    let (added_files, patch) = turn.extract_additions()?;
    let saved = suite::save_entry(
        turn.project(),
        id,
        &head,
        &deliverable.covers,
        added_files,
        &patch,
        &notes,
    )?;
    super::journal::note(
        config,
        "pentest_authored",
        &json!({
            "deliverable": id,
            "files": saved.added_files,
            "patches": saved.file_patches.keys().collect::<Vec<_>>(),
        })
        .to_string(),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn author_prompt_names_deliverable_and_author_only_mode() {
        let d = Deliverable {
            id: "D-3".into(),
            title: "Add cursor mode".into(),
            covers: vec!["OBJ-7".into()],
            ..Default::default()
        };
        let prompt = build_author_prompt(
            &d,
            "aaa",
            "bbb",
            &[("OBJ-7".into(), "Cursor hides in chat".into())],
            " src/ui.rs | 10 ++++++++++\n",
        );
        assert!(prompt.contains("AUTHOR-ONLY"), "{prompt}");
        assert!(prompt.contains("review_d_3"), "{prompt}");
        assert!(prompt.contains("OBJ-7: Cursor hides in chat"), "{prompt}");
        assert!(prompt.contains("src/ui.rs"), "{prompt}");
        assert!(prompt.contains("`bbb`"), "{prompt}");
    }
}
