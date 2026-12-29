use super::close_menu::{
    confirm_merge_or_quit, confirm_unchecked_merge, ensure_close_menu_ready, final_checks_problem,
    merge_and_keep_open, prompt_closing_choice, run_close_action_locked, show_feature_diff,
    show_review_doc, summarize_and_announce_close,
};
use super::closing_choices::{Closing, collect_review_text};
use super::journal::note;
use super::reset::{back_to_specs, purge_ram};
use crate::base::AbortSignal;
use crate::domain::config::settings::History;
use crate::domain::ui_port::{choose, say};
use crate::infra::chat::AppContext;
use crate::infra::harness::board::state::Verdict;
use crate::infra::harness::flow::close::{CloseAction, CloseOutcome, Feature};
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::{Result, bail};
use tokio::task::spawn_blocking;

use std::path::Path;

/// The end-of-work menu, once the build (and any configured review) is done: read the review
/// when there was one, merge into the user's branch, inspect the diff, continue working
/// without merging, or discard everything and quit.
///
/// Returns `Some((pilot, kickoff))` when a new feature should immediately start that pilot
/// session in the Design lane.
pub(super) async fn close_pipeline_menu_raw(
    config: &AppContext,
    abort_signal: AbortSignal,
) -> Result<Option<(&'static str, &'static str)>> {
    let dir = project_harness_dir()?;
    let (global_verdict, global_review_ran) = ensure_close_menu_ready(config, &dir)?;
    let history = config.settings.harness.read().history;
    let Some(_turn) =
        crate::infra::harness::runtime::turns::turn_async("What to do with the feature").await
    else {
        bail!("interrupted (CTRL+C)");
    };
    let _global_prompts = crate::infra::harness::runtime::lanes::global_prompts_guard();
    let _ = abort_signal;
    loop {
        // Again each time, as the user may have committed something meanwhile.
        let feature = Feature::read(&dir)?;
        let parent = feature.parent.as_str();
        let merges_each = config.settings.harness.read().merges_each();
        let review_doc = collect_review_text(&dir, global_review_ran);
        let unchecked = final_checks_problem(config, &dir)?;
        let (choices, title) = prompt_closing_choice(
            &feature,
            merges_each,
            global_review_ran,
            global_verdict,
            review_doc.is_some(),
        )?;
        let title = flag_unchecked(title, unchecked.as_deref());
        let labels: Vec<String> = choices.iter().map(|(_, label)| label.clone()).collect();
        let picked = spawn_blocking(move || choose(&title, &labels)).await?;
        let closing = picked.map_or(Closing::Later, |v| choices[v].0);
        if !matches!(closing, Closing::ShowDiff | Closing::ReadReview) {
            note(config, "user_decision", &format!("closing: {closing:?}"));
        }
        if matches!(closing, Closing::Merge | Closing::MergeAndContinue)
            && !confirm_unchecked_merge(unchecked.as_deref(), parent).await
        {
            continue;
        }
        let quit = closing == Closing::Quit;
        let action = match closing {
            Closing::ReadReview => {
                show_review_doc(review_doc).await;
                continue;
            }
            Closing::ShowDiff => {
                show_feature_diff(&feature).await?;
                continue;
            }
            Closing::Later => {
                say!(Paused, "Nothing was changed — `:finish` to decide.");
                return Ok(None);
            }
            Closing::MergeAndContinue => {
                if merge_and_keep_open(
                    config,
                    &dir,
                    parent,
                    history,
                    global_review_ran,
                    global_verdict,
                )
                .await
                {
                    return Ok(None);
                }
                continue;
            }
            Closing::Continue => {
                go_back_to_specs(config, &dir, history).await?;
                return Ok(None);
            }
            Closing::Merge | Closing::Quit => {
                let Some(action) = confirm_merge_or_quit(
                    closing,
                    &feature,
                    parent,
                    global_review_ran,
                    global_verdict,
                )
                .await
                else {
                    continue;
                };
                action
            }
        };
        // Only record a global review verdict on commits when a global review actually ran.
        let final_review = global_review_ran.then_some(global_verdict == Verdict::Approved);
        match run_close_action_locked(&dir, action, history, final_review, Some(config)).await {
            Ok(CloseOutcome::NewFeature { archive }) => {
                summarize_and_announce_close(config, &archive, action, merges_each, parent);
                if quit {
                    say!(Done, "Quitting PenPen.");
                    crate::domain::ui_port::request_quit();
                    return Ok(None);
                }
                return start_new_feature(config);
            }
            Ok(CloseOutcome::BackToPhase1) => return Ok(None),
            Err(err) => say!(Warning, "{err:#}"),
        }
    }
}

fn flag_unchecked(title: String, problem: Option<&str>) -> String {
    match problem {
        Some(problem) => {
            say!(Warning, "{problem}.");
            format!("Final checks not passed · {title}")
        }
        None => title,
    }
}

async fn go_back_to_specs(config: &AppContext, dir: &Path, history: History) -> Result<()> {
    run_close_action_locked(dir, CloseAction::BackToSpecs, history, None, None).await?;
    say!(
        Done,
        "Nothing was merged — back to the specs, no questions asked."
    );
    crate::domain::ui_port::select_design();
    back_to_specs(config, dir)
}

/// With an empty blackboard: nothing is left of the previous one.
fn start_new_feature(config: &AppContext) -> Result<Option<(&'static str, &'static str)>> {
    crate::domain::ui_port::select_design();
    if crate::infra::harness::lane::current() == crate::infra::harness::lane::Lane::Build {
        crate::infra::harness::runtime::build::request_new_feature();
        say!(
            Next,
            "The feature is closed: a new one starts with your next message."
        );
        return Ok(None);
    }
    purge_ram(config)?;
    crate::infra::harness::runtime::routing::set_next_prompted(false);
    crate::infra::harness::runtime::pilot::start_afresh(config)?;
    let start = crate::infra::harness::flow::phases::start_phase_pilot("specs")?;
    crate::infra::harness::runtime::pilot::set_dev_pilot(config, start.pilot);
    say!(Next, "A new feature — `:chat` to leave CODE mode.");
    Ok(Some((start.pilot, start.kickoff)))
}
