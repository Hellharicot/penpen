//! What looks back at a built deliverable: the tags of its tests, and its summary. Nothing that
//! is built next needs them, only the trim of the branch and the final review. So they wait for
//! the last deliverable, then run side by side.
use super::journal::note;
use super::tag::tag_deliverable;
use super::turn::run_pilot_turn;
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead;
use crate::infra::harness::board::backlog::{
    Deliverable, has_pending_plan_deliverables, load_backlog, load_deliverables,
};
use crate::infra::harness::board::folders::execution_file;
use crate::infra::harness::board::run;
use crate::infra::harness::logs::activity::with_subject;
use crate::infra::harness::runtime::lanes::lane_context;
use crate::infra::harness::workspace::git::head_commit;

use anyhow::Result;
use futures_util::future::join_all;

use std::path::Path;

/// Whether a built deliverable should go through a per-deliverable review.
/// Skipped when `review_deliverables = false`, OR when there is only a single deliverable in the
/// backlog (and Plan is no longer adding more) and the global review will run instead.
pub(super) fn should_review_deliverable(config: &AppContext, dir: &Path) -> Result<bool> {
    let harness = config.settings.harness.read();
    if !harness.review_deliverables {
        return Ok(false);
    }
    let planning_more = crate::infra::harness::runtime::plan::is_running()
        || has_pending_plan_deliverables(dir)?
        || crate::infra::harness::board::increments::current(dir)?.is_some_and(|inc| !inc.planned);
    Ok(
        !(!planning_more
            && harness.effective_review_global()
            && load_deliverables(dir)?.len() == 1),
    )
}

/// Whether a built deliverable is only looked back at once all are built. Not when its review,
/// or its merge, comes first and needs it.
pub(super) fn defers_closing(config: &AppContext, dir: &Path) -> Result<bool> {
    let merges_each = config.settings.harness.read().merges_each();
    Ok(!merges_each && !should_review_deliverable(config, dir)?)
}

/// `id` is built. Until its closing, its summary only has the facts, for whoever reads it
/// before.
pub(super) fn defer(dir: &Path, id: &str) -> Result<()> {
    if !dir.join(execution_file(id)).exists() {
        let base = run::deliverable_run(dir, id)?.base;
        let commits = commits_between(&base, &head_commit());
        let plain = lead::plain_summary(dir, id, false, &commits)?;
        crate::infra::harness::agents::control::finish_execution(dir, &plain)?;
    }
    run::set_closing(dir, id, true)
}

/// Closes the deliverables that wait for it. After a failure or a stop, those left wait on.
pub async fn close_deferred(
    config: &AppContext,
    dir: &Path,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let runs = run::load_deliverable_runs(dir)?;
    let mut waiting = load_deliverables(dir)?;
    waiting.retain(|d| runs.get(&d.id).is_some_and(|v| v.closing));
    if waiting.is_empty() {
        return Ok(());
    }
    let ids: Vec<&str> = waiting.iter().map(|d| d.id.as_str()).collect();
    say!(Next, "PenTag and PenBuild look back at {}", ids.join(", "));
    let closings = waiting.iter().map(|d| close(config, dir, d, abort_signal));
    for closed in join_all(closings).await {
        closed?;
    }
    Ok(())
}

async fn close(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let id = &deliverable.id;
    // Each agent is the pilot of its own context.
    let (tagging, summarizing) = (lane_context(config), lane_context(config));
    let (tagged, summarized) = tokio::join!(
        tag_deliverable(&tagging, dir, deliverable, abort_signal),
        with_subject(
            id.clone(),
            summarize(&summarizing, dir, deliverable, abort_signal)
        ),
    );
    tagged?;
    summarized?;
    run::set_closing(dir, id, false)
}

async fn summarize(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let path = dir.join(execution_file(&deliverable.id));
    let facts = std::fs::read_to_string(&path).unwrap_or_default();
    let subject = lead::Subject::acceptance(deliverable, &load_backlog(dir)?);
    write_summary(config, dir, &subject, abort_signal).await?;
    let is_written = std::fs::read_to_string(&path).is_ok_and(|v| v != facts);
    match is_written {
        true => note(config, "summary_written", &execution_file(&deliverable.id)),
        false => note(config, "summary_plain", "the lead wrote none"),
    }
    Ok(())
}

/// The lead writes, for the review, what happened on the deliverable. It is still building:
/// `outcome` is how it ends.
pub(super) async fn summarize_deliverable(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
    accepted: bool,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let id = &subject.id;
    let file = execution_file(id);
    if dir.join(&file).exists() {
        return Ok(());
    }
    write_summary(config, dir, subject, abort_signal).await?;
    if dir.join(&file).exists() {
        note(config, "summary_written", &file);
        return Ok(());
    }
    note(config, "summary_plain", "the lead wrote none");
    say!(
        Warning,
        "PenBuild wrote no summary: `{file}` only has the facts."
    );
    let commits = commits_between(&run::deliverable_run(dir, id)?.base, &head_commit());
    let plain = lead::plain_summary(dir, id, accepted, &commits)?;
    crate::infra::harness::agents::control::finish_execution(dir, &plain).map(|_| ())
}

/// A turn of the lead, which may write the summary of the deliverable or not.
async fn write_summary(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let id = &subject.id;
    let run = run::deliverable_run(dir, id)?;
    // Once built, what comes after it is not its own.
    let head = match run.closing {
        true => run.head,
        false => head_commit(),
    };
    let commits = commits_between(&run.base, &head);
    let max_chars = config.settings.tools.read().max_tool_output_chars;
    let request = lead::build_summary_request(dir, id, &commits, max_chars)?;
    say!(Next, "PenBuild sums up {id}");
    // Interrupted, it may still have written it.
    let signal = abort_signal.clone();
    let turn = run_pilot_turn(config, signal, "PenBuild", Some(subject), &request, false);
    crate::infra::harness::agents::control::summarizing(id, turn).await?;
    Ok(())
}

/// The subjects of the commits after `base`, up to `head`, oldest first.
fn commits_between(base: &str, head: &str) -> Vec<String> {
    if base.is_empty() || head.is_empty() {
        return vec![];
    }
    let range = format!("{base}..{head}");
    match crate::infra::sys::git(&["log", "--reverse", "--no-merges", "--format=%s", &range]) {
        Ok((true, out, _)) => out.lines().map(String::from).collect(),
        _ => vec![],
    }
}

#[cfg(test)]
mod tests {

    fn tmp_bb(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-repl-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn single_deliverable_skips_deliverable_review_when_global_review_runs() {
        use super::should_review_deliverable;
        use crate::domain::config::settings::MergeAfter;
        use crate::infra::chat::AppContext;
        use crate::infra::harness::board::backlog::{Deliverable, save_deliverables};

        let dir = tmp_bb("single-deliv-review");
        let make = |id: &str| Deliverable {
            id: id.into(),
            title: id.into(),
            ..Default::default()
        };
        let config = AppContext::default();

        // Single deliverable + both reviews on -> skip per-deliverable review (global runs instead).
        save_deliverables(&dir, &[make("D-1")]).unwrap();
        assert!(!should_review_deliverable(&config, &dir).unwrap());

        // Single deliverable + global review off -> per-deliverable review runs.
        config.settings.harness.write().review_global = false;
        assert!(should_review_deliverable(&config, &dir).unwrap());

        // Single deliverable + merge_after: deliverable (no global review) -> per-deliverable review runs.
        config.settings.harness.write().review_global = true;
        config.settings.harness.write().merge_after = MergeAfter::Deliverable;
        assert!(should_review_deliverable(&config, &dir).unwrap());

        // Two deliverables + both reviews on -> per-deliverable review runs.
        config.settings.harness.write().merge_after = MergeAfter::Feature;
        save_deliverables(&dir, &[make("D-1"), make("D-2")]).unwrap();
        assert!(should_review_deliverable(&config, &dir).unwrap());

        // review_deliverables: false -> never runs per-deliverable review.
        config.settings.harness.write().review_deliverables = false;
        assert!(!should_review_deliverable(&config, &dir).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
