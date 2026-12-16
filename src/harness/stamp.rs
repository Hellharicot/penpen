//! What PenPen signs its commits with: the version that built them, who reviewed them, and
//! what the user approved. The penguin by default, or plain trailers with
//! `code.commit_mascot: false`.
//!
//! It only says what PenPen knows: approving a commit is not proof that it was read.
use crate::config::settings::HarnessSettings;
use crate::harness::backlog::{BacklogTask, load_backlog};
use crate::harness::run::{DeliverableRun, DeliverableStatus, deliverable_run};
use crate::utils::mascot::{Eye, still};

use anyhow::Result;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

static MASCOT: AtomicBool = AtomicBool::new(true);

/// Read again whenever settings are at hand, so a changed `config.yaml` applies.
pub fn use_settings(harness: &HarnessSettings) {
    MASCOT.store(harness.commit_mascot, Ordering::Relaxed);
}

/// What the user did on a task, recorded when they did it.
pub const APPROVED_CHANGES: &str = "change";
pub const APPROVED_COMMIT: &str = "commit";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    /// What the AI review said.
    pub ai: String,
    /// What the user approved or accepted.
    pub human: String,
}

impl Stamp {
    /// `body`, then the signature.
    pub fn sign(&self, body: &str) -> String {
        let version = env!("CARGO_PKG_VERSION");
        let signature = match MASCOT.load(Ordering::Relaxed) {
            true => {
                let built = format!("Built with PenPen {version}");
                let ai = format!("AI review: {}", self.ai);
                let human = format!("Human: {}", self.human);
                still(Eye::Happy, &["", &built, &ai, &human]).join("\n")
            }
            false => format!(
                "Built-with: PenPen {version}\nAI-review: {}\nHuman-review: {}",
                self.ai, self.human
            ),
        };
        match body.trim() {
            "" => signature,
            body => format!("{body}\n\n{signature}"),
        }
    }
}

/// A commit of a task, on the work branch: its deliverable is reviewed as a whole, later.
pub fn task_stamp(task: &BacklogTask) -> Stamp {
    let human = match task.run.human.as_str() {
        _ if task.status() == crate::harness::run::TaskStatus::Accepted => {
            "accepted it without its success command"
        }
        APPROVED_CHANGES => "approved each change, and this commit",
        APPROVED_COMMIT => "approved this commit",
        _ => "none",
    };
    Stamp {
        ai: format!("none yet, {} is reviewed as a whole", task.deliverable),
        human: human.to_string(),
    }
}

/// The commit of a deliverable, on the branch of the user. `merge_approved` says whether
/// the user approved bringing it there.
pub fn deliverable_stamp(dir: &Path, id: &str, merge_approved: bool) -> Result<Stamp> {
    let run = deliverable_run(dir, id)?;
    let tasks: Vec<BacklogTask> = load_backlog(dir)?
        .into_iter()
        .filter(|t| t.deliverable == id)
        .collect();
    Ok(Stamp {
        ai: ai_review(&run),
        human: human_review(&tasks, &run, merge_approved),
    })
}

fn ai_review(run: &DeliverableRun) -> String {
    if run.status != DeliverableStatus::Reviewed {
        return "none".to_string();
    }
    let rounds = run.rejections;
    match (run.accepted_after_review, rounds) {
        (true, n) => format!("not approved after {n} round(s), accepted by the human"),
        (false, 0) => "approved".to_string(),
        (false, 1) => "approved, after 1 correction".to_string(),
        (false, n) => format!("approved, after {n} corrections"),
    }
}

fn human_review(tasks: &[BacklogTask], run: &DeliverableRun, merge_approved: bool) -> String {
    let mut parts = vec![];
    let approved: Vec<&str> = tasks.iter().map(|t| t.run.human.as_str()).collect();
    let count = approved.iter().filter(|v| !v.is_empty()).count();
    if !tasks.is_empty() && approved.iter().all(|v| *v == APPROVED_CHANGES) {
        parts.push("approved each change".to_string());
    } else if !tasks.is_empty() && count == tasks.len() {
        parts.push("approved each commit".to_string());
    } else if count > 0 {
        parts.push(format!("approved {count} of {} commits", tasks.len()));
    }
    let accepted: Vec<&str> = tasks
        .iter()
        .filter(|t| t.status() == crate::harness::run::TaskStatus::Accepted)
        .map(|t| t.id.as_str())
        .collect();
    if !accepted.is_empty() {
        parts.push(format!(
            "accepted {} without its check",
            accepted.join(", ")
        ));
    }
    if run.accepted {
        parts.push("accepted it without its acceptance command".to_string());
    }
    if merge_approved {
        parts.push("approved the merge".to_string());
    }
    match parts.is_empty() {
        true => "none".to_string(),
        false => parts.join("; "),
    }
}

#[cfg(test)]
mod tests {
    use super::{APPROVED_COMMIT, Stamp, ai_review, human_review};
    use crate::harness::backlog::{BacklogTask, planned};
    use crate::harness::run::{DeliverableRun, DeliverableStatus, TaskStatus};

    #[test]
    fn the_penguin_signs_with_what_was_reviewed() {
        let stamp = Stamp {
            ai: "approved, after 1 correction".into(),
            human: "approved each commit".into(),
        };
        let text = stamp.sign("- Total of a cart (OBJ-1)");
        let version = env!("CARGO_PKG_VERSION");
        let expected = format!(
            "- Total of a cart (OBJ-1)\n\n ,,,\n( ^ >    Built with PenPen {version}\n\
             /u  ){{}}  AI review: approved, after 1 correction\n\
             \\ _/_    Human: approved each commit"
        );
        assert_eq!(text, expected);
    }

    #[test]
    fn the_review_lines_say_only_what_is_known() {
        let task = |id: &str, human: &str, status: TaskStatus| {
            let mut task: BacklogTask = planned(id, "t", &[]).into();
            task.run.human = human.to_string();
            task.run.status = status;
            task
        };
        let mut run = DeliverableRun {
            status: DeliverableStatus::Reviewed,
            rejections: 1,
            ..Default::default()
        };
        assert_eq!(ai_review(&run), "approved, after 1 correction");
        let tasks = [
            task("T-1", APPROVED_COMMIT, TaskStatus::Done),
            task("T-2", APPROVED_COMMIT, TaskStatus::Done),
        ];
        assert_eq!(human_review(&tasks, &run, false), "approved each commit");
        let tasks = [
            task("T-1", APPROVED_COMMIT, TaskStatus::Done),
            task("T-2", "", TaskStatus::Accepted),
        ];
        run.accepted = true;
        assert_eq!(
            human_review(&tasks, &run, true),
            "approved 1 of 2 commits; accepted T-2 without its check; accepted it without its \
             acceptance command; approved the merge"
        );
        run.accepted_after_review = true;
        assert_eq!(
            ai_review(&run),
            "not approved after 1 round(s), accepted by the human"
        );
        assert_eq!(human_review(&[], &DeliverableRun::default(), false), "none");
    }
}
