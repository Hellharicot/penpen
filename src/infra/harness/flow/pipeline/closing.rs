//! What looks back at a built deliverable: the tags of its tests, and its summary. When closing
//! is deferred (`merge_after = "feature"`), `PenTag` starts read-only in the background right
//! after acceptance while Build continues; summaries wait for the end of Build, where both join
//! before the review and the final branch trim.
use super::author_tests::author_deliverable_tests;
use super::journal::note;
use super::tag::tag_deliverable;
use super::turn::run_pilot_turn;
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::lead;
use crate::infra::harness::board::backlog::{Deliverable, load_backlog, load_deliverables};
use crate::infra::harness::board::folders::execution_file;
use crate::infra::harness::board::run;
use crate::infra::harness::logs::activity::with_subject;
use crate::infra::harness::runtime::lanes::lane_context;
use crate::infra::harness::workspace::git::head_commit;

use anyhow::Result;
use futures_util::future::join_all;
use tokio::task::JoinHandle;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex};

static TAG_TASKS: LazyLock<Mutex<HashMap<String, JoinHandle<Result<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static TAG_DONE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
static AUTHOR_TASKS: LazyLock<Mutex<HashMap<String, JoinHandle<Result<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static AUTHOR_DONE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Starts read-only `PenTag` in the background for a built deliverable whose closing is deferred.
/// Must be called after `finish_deliverable` so `run.head` and `run.closing` are already stored.
pub(super) fn spawn_tag(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) {
    let id = deliverable.id.clone();
    let done_id = id.clone();
    TAG_DONE.lock().unwrap().remove(&id);
    let tagging = lane_context(config);
    let dir = dir.to_path_buf();
    let deliverable = deliverable.clone();
    let abort_signal = abort_signal.clone();
    let handle = tokio::spawn(async move {
        let result = tag_deliverable(&tagging, &dir, &deliverable, &abort_signal).await;
        if result.is_ok() {
            TAG_DONE.lock().unwrap().insert(done_id);
        }
        result
    });
    if let Some(previous) = TAG_TASKS.lock().unwrap().insert(id, handle) {
        previous.abort();
    }
}

/// Starts an author-only `PenTest` pass in the background for a built deliverable when branch
/// review is enabled (`review = true` with `merge_after = "feature"`). Must be called after
/// `finish_deliverable` so `run.head` is already stored.
pub(super) fn spawn_author_tests(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) {
    let id = deliverable.id.clone();
    let done_id = id.clone();
    AUTHOR_DONE.lock().unwrap().remove(&id);
    let authoring = lane_context(config);
    let dir = dir.to_path_buf();
    let deliverable = deliverable.clone();
    let abort_signal = abort_signal.clone();
    let handle = tokio::spawn(async move {
        let result = author_deliverable_tests(&authoring, &dir, &deliverable, &abort_signal).await;
        if result.is_ok() {
            AUTHOR_DONE.lock().unwrap().insert(done_id);
        }
        result
    });
    if let Some(previous) = AUTHOR_TASKS.lock().unwrap().insert(id, handle) {
        previous.abort();
    }
}

fn take_tag_handle(id: &str) -> Option<JoinHandle<Result<()>>> {
    TAG_TASKS.lock().unwrap().remove(id)
}

fn take_author_handle(id: &str) -> Option<JoinHandle<Result<()>>> {
    AUTHOR_TASKS.lock().unwrap().remove(id)
}

/// Aborts and clears any in-flight background `PenTag` and author-only `PenTest` tasks before
/// the Build runtime drops. Completed IDs stay marked so `:resume` does not re-run them.
pub(super) fn abort_background_tags() {
    let handles: Vec<JoinHandle<Result<()>>> = TAG_TASKS
        .lock()
        .unwrap()
        .drain()
        .chain(AUTHOR_TASKS.lock().unwrap().drain())
        .map(|(_, handle)| handle)
        .collect();
    for handle in handles {
        handle.abort();
    }
}

/// Aborts in-flight background tasks and clears completed markers (full reset).
pub(super) fn reset_tags() {
    abort_background_tags();
    TAG_DONE.lock().unwrap().clear();
    AUTHOR_DONE.lock().unwrap().clear();
}

/// Whether a built deliverable should go through a per-deliverable review.
/// True only when `code.review = true` and `code.merge_after = "deliverable"`.
pub(super) fn should_review_deliverable(config: &AppContext, _dir: &Path) -> Result<bool> {
    Ok(config.settings.harness.read().reviews_deliverable())
}

/// Whether a built deliverable is only looked back at once all are built. Not when its review,
/// or its merge, comes first and needs it.
pub(super) fn defers_closing(config: &AppContext, _dir: &Path) -> Result<bool> {
    Ok(!config.settings.harness.read().merges_each())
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
    let tag_handle = take_tag_handle(id);
    let author_handle = take_author_handle(id);
    let reviews_branch = config.settings.harness.read().reviews_branch();
    // Each agent is the pilot of its own context.
    let summarizing = lane_context(config);
    let tag_future = async {
        match tag_handle {
            Some(handle) => match handle.await {
                Ok(result) => result,
                // If an earlier Build runtime dropped and cancelled the handle, rerun cleanly.
                Err(err) if err.is_cancelled() => {
                    let tagging = lane_context(config);
                    tag_deliverable(&tagging, dir, deliverable, abort_signal).await
                }
                Err(err) => Err(anyhow::anyhow!(
                    "background PenTag task failed for {id}: {err}"
                )),
            },
            None if TAG_DONE.lock().unwrap().contains(id) => Ok(()),
            None => {
                let tagging = lane_context(config);
                tag_deliverable(&tagging, dir, deliverable, abort_signal).await
            }
        }
    };
    let author_future = async {
        if !reviews_branch {
            return Ok(());
        }
        match author_handle {
            Some(handle) => match handle.await {
                Ok(result) => result,
                Err(err) if err.is_cancelled() => {
                    let authoring = lane_context(config);
                    author_deliverable_tests(&authoring, dir, deliverable, abort_signal).await
                }
                Err(err) => Err(anyhow::anyhow!(
                    "background PenTest author task failed for {id}: {err}"
                )),
            },
            None if AUTHOR_DONE.lock().unwrap().contains(id) => Ok(()),
            None => {
                let authoring = lane_context(config);
                author_deliverable_tests(&authoring, dir, deliverable, abort_signal).await
            }
        }
    };
    let (tagged, authored, summarized) = tokio::join!(
        tag_future,
        author_future,
        with_subject(
            id.clone(),
            summarize(&summarizing, dir, deliverable, abort_signal)
        ),
    );
    tagged?;
    authored?;
    summarized?;
    run::set_closing(dir, id, false)?;
    TAG_DONE.lock().unwrap().remove(id);
    AUTHOR_DONE.lock().unwrap().remove(id);
    Ok(())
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
        use super::{defers_closing, should_review_deliverable};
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

        // Default (review = true, merge_after = feature): branch review runs, not per-deliverable.
        save_deliverables(&dir, &[make("D-1"), make("D-2")]).unwrap();
        assert!(!should_review_deliverable(&config, &dir).unwrap());
        assert!(defers_closing(&config, &dir).unwrap());

        // review = true + merge_after = deliverable: per-deliverable review runs.
        config.settings.harness.write().merge_after = MergeAfter::Deliverable;
        assert!(should_review_deliverable(&config, &dir).unwrap());
        assert!(!defers_closing(&config, &dir).unwrap());

        // review = false: neither per-deliverable nor branch review runs.
        config.settings.harness.write().review = false;
        assert!(!should_review_deliverable(&config, &dir).unwrap());
        config.settings.harness.write().merge_after = MergeAfter::Feature;
        assert!(!should_review_deliverable(&config, &dir).unwrap());
        assert!(defers_closing(&config, &dir).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
