//! What the closing menu offers.
use crate::base::icons::{COMMENT, DELETE, DIFF, MERGE, OK, READ};
use crate::infra::harness::board::backlog::load_deliverables;
use crate::infra::harness::board::folders::review_file;
use crate::infra::harness::board::state::Verdict;

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Closing {
    ReadReview,
    ShowDiff,
    Merge,
    /// Merges finished deliverables without archiving the session or stopping the other lanes.
    MergeAndContinue,
    /// Keeps the repo as it is and goes straight back to the specs, without asking anything.
    Continue,
    /// Deletes the work branch (kept in the archive), then leaves PenPen.
    Quit,
    Later,
}

/// Collects the review document(s) to display for `Read the review`, if any review ran:
/// prefers the global `review.md` when a global review produced a verdict, otherwise gathers
/// any per-deliverable `deliverables/D-x/review.md` files in backlog order.
pub(super) fn collect_review_text(dir: &Path, global_review_ran: bool) -> Option<(String, String)> {
    if global_review_ran {
        let path = dir.join("review.md");
        if let Ok(text) = std::fs::read_to_string(&path)
            && !text.trim().is_empty()
        {
            return Some(("review.md".to_string(), text));
        }
    }
    let deliverables = load_deliverables(dir).unwrap_or_default();
    let mut found: Vec<(String, String, String)> = Vec::new();
    for d in deliverables {
        let rel = review_file(&d.id);
        let path = dir.join(&rel);
        if let Ok(text) = std::fs::read_to_string(&path)
            && !text.trim().is_empty()
        {
            found.push((d.id, d.title, text));
        }
    }
    match found.len() {
        0 => None,
        1 => {
            let (id, _, text) = found.pop().unwrap();
            Some((format!("{id}/review.md"), text))
        }
        _ => {
            let combined = found
                .into_iter()
                .map(|(id, title, text)| {
                    if title.is_empty() {
                        format!("# {id}\n\n{}", text.trim())
                    } else {
                        format!("# {id} — {title}\n\n{}", text.trim())
                    }
                })
                .collect::<Vec<_>>()
                .join("\n\n---\n\n");
            Some(("Deliverable reviews".to_string(), combined))
        }
    }
}

/// With `merge_after = "deliverable"`, each deliverable is already merged: the feature is
/// closed, or the work goes on without merging what is left. `left` says whether commits
/// are not merged yet.
pub(super) fn closing_choices_merged(
    has_review: bool,
    parent: &str,
    left: bool,
    merge_and_continue: bool,
) -> Vec<(Closing, String)> {
    let mut choices = Vec::new();
    if has_review {
        choices.push((Closing::ReadReview, format!("{READ} Read the review")));
    }
    if left {
        if merge_and_continue {
            choices.push((
                Closing::MergeAndContinue,
                format!("{MERGE} Merge finished work into {parent} & keep working"),
            ));
        }
        let close = if merge_and_continue {
            "& close feature"
        } else {
            "& close"
        };
        choices.push((
            Closing::Merge,
            format!("{MERGE} Merge into {parent} {close}"),
        ));
        choices.push((Closing::ShowDiff, format!("{DIFF} Show diff")));
    } else {
        choices.push((Closing::Merge, format!("{OK} Close feature")));
    }
    choices.push((
        Closing::Continue,
        format!("{COMMENT} Back to specs (keep branch as-is)"),
    ));
    choices
}

/// The end-of-work menu. `has_review` enables `Read the review` when either a global review
/// or deliverable review(s) ran. `global_verdict` is the global review verdict when one ran.
/// Pressing Esc defers (`Closing::Later`).
pub(super) fn closing_choices(
    has_review: bool,
    global_verdict: Option<Verdict>,
    parent: &str,
    merge_and_continue: bool,
) -> Vec<(Closing, String)> {
    let mut choices = Vec::new();
    if has_review {
        let label = if global_verdict.is_some_and(|v| v != Verdict::Approved) {
            format!("{READ} Inspect review.md")
        } else {
            format!("{READ} Read the review")
        };
        choices.push((Closing::ReadReview, label));
    }
    let changes_requested = global_verdict.is_some_and(|v| v != Verdict::Approved);
    if changes_requested {
        choices.push((
            Closing::ShowDiff,
            format!("{DIFF} Inspect diff vs {parent}"),
        ));
        if merge_and_continue {
            choices.push((
                Closing::MergeAndContinue,
                format!("{MERGE} Merge finished work into {parent} anyway & keep working"),
            ));
        }
    } else {
        if merge_and_continue {
            choices.push((
                Closing::MergeAndContinue,
                format!("{MERGE} Merge finished work into {parent} & keep working"),
            ));
        }
        let close = if merge_and_continue {
            " & close feature"
        } else {
            ""
        };
        choices.push((
            Closing::Merge,
            format!("{MERGE} Merge into {parent}{close}"),
        ));
        choices.push((Closing::ShowDiff, format!("{DIFF} Show diff")));
    }
    let continue_label = if changes_requested {
        format!("{COMMENT} Back to specs to address defects (keep branch as-is)")
    } else {
        format!("{COMMENT} Back to specs (keep branch as-is)")
    };
    choices.push((Closing::Continue, continue_label));
    if changes_requested {
        let close = if merge_and_continue {
            " & close feature"
        } else {
            ""
        };
        choices.push((
            Closing::Merge,
            format!("{MERGE} Merge into {parent} anyway{close}"),
        ));
    }
    choices.push((Closing::Quit, format!("{DELETE} Discard branch and quit")));
    choices
}

pub(super) fn count_commits(count: usize) -> String {
    match count {
        1 => "1 commit".to_string(),
        _ => format!("{count} commits"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_end_of_work_menu_offers_the_review_only_when_there_was_one() {
        let choices = closing_choices(true, Some(Verdict::Approved), "work/login", false);
        assert_eq!(
            choices.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                Closing::ReadReview,
                Closing::Merge,
                Closing::ShowDiff,
                Closing::Continue,
                Closing::Quit,
            ]
        );
        assert!(choices[0].1.contains("Read the review"));
        assert!(choices[1].1.contains("Merge into work/login"));
        assert!(choices[3].1.contains("Back to specs (keep branch as-is)"));
        assert!(choices[4].1.contains("Discard branch and quit"));

        let choices = closing_choices(true, Some(Verdict::ChangesRequested), "work/login", false);
        assert_eq!(
            choices.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                Closing::ReadReview,
                Closing::ShowDiff,
                Closing::Continue,
                Closing::Merge,
                Closing::Quit,
            ]
        );
        assert!(choices[0].1.contains("Inspect review.md"));
        assert!(choices[1].1.contains("Inspect diff vs work/login"));
        assert!(choices[2].1.contains("Back to specs to address defects"));
        assert!(choices[3].1.contains("Merge into work/login anyway"));

        // Deliverable reviews only (no global verdict): ReadReview is still offered, Merge is first after it.
        let choices = closing_choices(true, None, "work/login", false);
        assert_eq!(
            choices.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                Closing::ReadReview,
                Closing::Merge,
                Closing::ShowDiff,
                Closing::Continue,
                Closing::Quit,
            ]
        );

        // No review ran at all: no ReadReview entry.
        let choices = closing_choices(false, None, "work/login", false);
        assert_eq!(
            choices.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                Closing::Merge,
                Closing::ShowDiff,
                Closing::Continue,
                Closing::Quit,
            ]
        );
    }

    #[test]
    fn exec_menu_offers_a_nonclosing_merge() {
        let choices = closing_choices(true, Some(Verdict::Approved), "main", true);
        assert_eq!(
            choices
                .iter()
                .map(|(choice, _)| *choice)
                .collect::<Vec<_>>(),
            [
                Closing::ReadReview,
                Closing::MergeAndContinue,
                Closing::Merge,
                Closing::ShowDiff,
                Closing::Continue,
                Closing::Quit,
            ]
        );
        assert!(
            choices[1]
                .1
                .contains("Merge finished work into main & keep working")
        );
        assert!(choices[2].1.contains("Merge into main & close feature"));

        let choices = closing_choices_merged(false, "main", true, true);
        assert_eq!(
            choices
                .iter()
                .map(|(choice, _)| *choice)
                .collect::<Vec<_>>(),
            [
                Closing::MergeAndContinue,
                Closing::Merge,
                Closing::ShowDiff,
                Closing::Continue,
            ]
        );
    }

    #[test]
    fn collect_review_text_falls_back_to_deliverable_reviews() {
        use super::collect_review_text;
        use crate::infra::harness::board::backlog::{Deliverable, save_deliverables};

        let dir = tmp_bb("collect-review");
        let make = |id: &str, title: &str| Deliverable {
            id: id.into(),
            title: title.into(),
            ..Default::default()
        };
        save_deliverables(&dir, &[make("D-1", "First"), make("D-2", "Second")]).unwrap();

        assert!(collect_review_text(&dir, false).is_none());

        std::fs::create_dir_all(dir.join("deliverables/D-1")).unwrap();
        std::fs::write(dir.join("deliverables/D-1/review.md"), "D-1 looks good\n").unwrap();
        let (title, body) = collect_review_text(&dir, false).unwrap();
        assert_eq!(title, "D-1/review.md");
        assert!(body.contains("D-1 looks good"));

        std::fs::create_dir_all(dir.join("deliverables/D-2")).unwrap();
        std::fs::write(dir.join("deliverables/D-2/review.md"), "D-2 looks good\n").unwrap();
        let (title, body) = collect_review_text(&dir, false).unwrap();
        assert_eq!(title, "Deliverable reviews");
        assert!(body.contains("# D-1 — First") && body.contains("# D-2 — Second"));

        std::fs::write(dir.join("review.md"), "Global review ok\n").unwrap();
        let (title, body) = collect_review_text(&dir, true).unwrap();
        assert_eq!(title, "review.md");
        assert!(body.contains("Global review ok"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
