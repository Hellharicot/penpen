//! What PenPen signs the commits that reach the branch of the user with: the version that
//! built them and what the AI review said, by default, as that is about the code. What the
//! user did is about them: it is added only when they choose to share it
//! (`code.commit_signature: full`). Signed by the penguin, or with plain trailers.
//!
//! It only says what PenPen knows: approving a commit is not proof that it was read.
use crate::domain::config::settings::{AskBefore, CommitSignature, HarnessSettings};
use crate::domain::harness::decision::Decision;
use crate::domain::ui_port::{Eye, mascot_still};
use crate::infra::harness::board::backlog::BacklogTask;
use crate::infra::harness::board::run::{DeliverableRun, DeliverableStatus, deliverable_run};

use anyhow::Result;
use std::path::Path;
use std::sync::Mutex;

/// What to say, and whether the penguin says it.
static SIGNATURE: Mutex<(CommitSignature, bool)> = Mutex::new((CommitSignature::Ai, true));

/// Read again whenever settings are at hand, so a changed `config.yaml` applies.
pub fn use_settings(harness: &HarnessSettings) {
    let settings = (harness.commit_signature, harness.commit_mascot);
    *SIGNATURE.lock().unwrap_or_else(|v| v.into_inner()) = settings;
}

fn signature() -> (CommitSignature, bool) {
    *SIGNATURE.lock().unwrap_or_else(|v| v.into_inner())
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
    /// `body`, then the signature, as `code.commit_signature` and `commit_mascot` say.
    pub fn sign(&self, body: &str) -> String {
        let (what, mascot) = signature();
        self.sign_with(body, what, mascot)
    }

    fn sign_with(&self, body: &str, what: CommitSignature, mascot: bool) -> String {
        let version = env!("CARGO_PKG_VERSION");
        let human = (what == CommitSignature::Full && !self.human.is_empty())
            .then_some(self.human.as_str());
        let signature = match (what, mascot) {
            (CommitSignature::None, _) => return body.trim().to_string(),
            (_, true) => {
                let mut side = vec![String::new(), format!("Built with PenPen {version}")];
                if !self.ai.is_empty() {
                    side.push(format!("AI review: {}", self.ai));
                }
                if let Some(human) = human {
                    side.push(format!("Human: {human}"));
                }
                let refs: Vec<&str> = side.iter().map(String::as_str).collect();
                let lines = mascot_still(Eye::Happy, &refs);
                let lines: Vec<&str> = lines.iter().map(|v| v.trim_end()).collect();
                lines.join("\n")
            }
            (_, false) => {
                let mut trailers = format!("Built-with: PenPen {version}");
                if !self.ai.is_empty() {
                    trailers += &format!("\nAI-review: {}", self.ai);
                }
                if let Some(human) = human {
                    trailers += &format!("\nHuman-review: {human}");
                }
                trailers
            }
        };
        match body.trim() {
            "" => signature,
            body => format!("{body}\n\n{signature}"),
        }
    }
}

/// Records what the user did when asked to commit `task_id`: nothing when they were not
/// asked, as there was nothing to commit.
pub fn record_approval(
    dir: &Path,
    task_id: &str,
    ask_before: AskBefore,
    decision: &Decision,
) -> Result<()> {
    let Decision::Commit {
        is_changed,
        viewed,
        asked: true,
    } = decision
    else {
        return Ok(());
    };
    let approved = match ask_before {
        AskBefore::Edit => APPROVED_CHANGES,
        _ => APPROVED_COMMIT,
    };
    crate::infra::harness::board::run::record_approval(dir, task_id, approved, *viewed, *is_changed)
}

/// The commit of a deliverable, on the branch of the user. `merge_approved` says whether
/// the user approved bringing it there, `final_review` what the final review of the branch
/// said, if there was one: `true` when it approved it.
pub fn deliverable_stamp(
    dir: &Path,
    id: &str,
    merge_approved: bool,
    final_review: Option<bool>,
) -> Result<Stamp> {
    let run = deliverable_run(dir, id)?;
    let tasks: Vec<BacklogTask> = crate::infra::harness::board::backlog::load_backlog(dir)?
        .into_iter()
        .filter(|t| t.deliverable == id)
        .collect();
    Ok(Stamp {
        ai: ai_review(&run, final_review),
        human: human_review(&tasks, &run, merge_approved),
    })
}

fn ai_review(run: &DeliverableRun, final_review: Option<bool>) -> String {
    let mut parts = Vec::new();
    match (run.status, run.accepted_after_review, run.rejections) {
        (DeliverableStatus::Reviewed, true, n) => {
            parts.push(format!(
                "rejected after {n} round(s), accepted by the human"
            ));
        }
        (DeliverableStatus::Reviewed, false, 0) => parts.push("approved".to_string()),
        (DeliverableStatus::Reviewed, false, 1) => {
            parts.push("approved, after 1 correction".to_string());
        }
        (DeliverableStatus::Reviewed, false, n) => {
            parts.push(format!("approved, after {n} corrections"));
        }
        _ => {}
    }
    match final_review {
        Some(true) => parts.push("final review approved".to_string()),
        Some(false) => parts.push("final review rejected, merged by the human".to_string()),
        None => {}
    }
    parts.join("; ")
}

/// From what the user did, as recorded: the specs are theirs, as only they lock them.
fn human_review(tasks: &[BacklogTask], run: &DeliverableRun, merge_approved: bool) -> String {
    let mut parts = vec!["decided the specs".to_string()];
    let approved: Vec<&BacklogTask> = tasks.iter().filter(|t| !t.run.human.is_empty()).collect();
    let viewed = approved.iter().filter(|t| t.run.viewed).count();
    let each = !tasks.is_empty() && approved.len() == tasks.len();
    let approval = match approved.len() {
        0 => None,
        _ if each && approved.iter().all(|t| t.run.human == APPROVED_CHANGES) => {
            Some("approved each change".to_string())
        }
        _ if each => Some("approved each commit".to_string()),
        n => Some(format!("approved {n} of {} tasks", tasks.len())),
    };
    if let Some(approval) = approval {
        parts.push(match viewed {
            0 => approval,
            v if v == approved.len() => format!("viewed and {approval}"),
            v => format!("{approval}, viewing the diff of {v}"),
        });
    }
    let ids = |pick: &dyn Fn(&&BacklogTask) -> bool| -> Vec<&str> {
        tasks.iter().filter(pick).map(|t| t.id.as_str()).collect()
    };
    let edited = ids(&|t| t.run.edited);
    if !edited.is_empty() {
        parts.push(format!("edited {}", edited.join(", ")));
    }
    let accepted = ids(&|t| t.status() == crate::infra::harness::board::run::TaskStatus::Accepted);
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
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::{APPROVED_CHANGES, APPROVED_COMMIT, Stamp, ai_review, human_review};
    use crate::infra::harness::board::backlog::{BacklogTask, planned};
    use crate::infra::harness::board::run::{DeliverableRun, DeliverableStatus, TaskStatus};

    #[test]
    fn the_user_decides_how_much_is_said() {
        use crate::domain::config::settings::CommitSignature;
        let stamp = Stamp {
            ai: "approved".into(),
            human: "decided the specs".into(),
        };
        let version = env!("CARGO_PKG_VERSION");
        let ai = stamp.sign_with("body", CommitSignature::Ai, true);
        let expected = format!(
            "body\n\n*;;,\n( ^ >    Built with PenPen {version}\n/u  )]   AI review: approved\n\\ _/_"
        );
        assert_eq!(ai, expected);
        let trailers = stamp.sign_with("body", CommitSignature::Full, false);
        assert_eq!(
            trailers,
            format!(
                "body\n\nBuilt-with: PenPen {version}\nAI-review: approved\nHuman-review: decided the specs"
            )
        );
        let ai = stamp.sign_with("", CommitSignature::Ai, false);
        assert!(!ai.contains("Human"), "{ai}");
        assert_eq!(
            stamp.sign_with(" body ", CommitSignature::None, true),
            "body"
        );
    }

    #[test]
    fn the_penguin_signs_with_what_was_reviewed() {
        let stamp = Stamp {
            ai: "approved, after 1 correction".into(),
            human: "decided the specs; approved each commit".into(),
        };
        let text = stamp.sign_with(
            "- Total of a cart (OBJ-1)",
            crate::domain::config::settings::CommitSignature::Full,
            true,
        );
        let version = env!("CARGO_PKG_VERSION");
        let expected = format!(
            "- Total of a cart (OBJ-1)\n\n*;;,\n( ^ >    Built with PenPen {version}\n\
             /u  )]   AI review: approved, after 1 correction\n\
             \\ _/_    Human: decided the specs; approved each commit"
        );
        assert_eq!(text, expected);
    }

    fn task(id: &str, human: &str, viewed: bool, edited: bool, status: TaskStatus) -> BacklogTask {
        let mut task: BacklogTask = planned(id, "t", &[]).into();
        task.run.human = human.to_string();
        task.run.viewed = viewed;
        task.run.edited = edited;
        task.run.status = status;
        task
    }

    #[test]
    fn the_ai_line_says_what_the_reviews_concluded() {
        let mut run = DeliverableRun {
            status: DeliverableStatus::Reviewed,
            ..Default::default()
        };
        assert_eq!(ai_review(&run, None), "approved");
        run.rejections = 2;
        assert_eq!(
            ai_review(&run, Some(true)),
            "approved, after 2 corrections; final review approved"
        );
        run.accepted_after_review = true;
        assert_eq!(
            ai_review(&run, Some(false)),
            "rejected after 2 round(s), accepted by the human; final review rejected, merged \
             by the human"
        );

        let done = DeliverableRun {
            status: DeliverableStatus::Done,
            ..Default::default()
        };
        assert_eq!(ai_review(&done, None), "");
        assert_eq!(ai_review(&done, Some(true)), "final review approved");
        assert_eq!(
            ai_review(&done, Some(false)),
            "final review rejected, merged by the human"
        );
    }

    #[test]
    fn without_a_review_the_ai_line_is_omitted_from_mascot_and_trailers() {
        use crate::domain::config::settings::CommitSignature;
        let version = env!("CARGO_PKG_VERSION");
        let stamp = Stamp {
            ai: String::new(),
            human: "decided the specs".into(),
        };
        let mascot_ai = stamp.sign_with("body", CommitSignature::Ai, true);
        assert!(!mascot_ai.contains("AI review"), "{mascot_ai}");
        assert!(
            mascot_ai.contains(&format!("Built with PenPen {version}")),
            "{mascot_ai}"
        );

        let mascot_full = stamp.sign_with("body", CommitSignature::Full, true);
        assert!(!mascot_full.contains("AI review"), "{mascot_full}");
        assert!(
            mascot_full.contains("Human: decided the specs"),
            "{mascot_full}"
        );

        let trailer_ai = stamp.sign_with("body", CommitSignature::Ai, false);
        assert_eq!(trailer_ai, format!("body\n\nBuilt-with: PenPen {version}"));

        let trailer_full = stamp.sign_with("body", CommitSignature::Full, false);
        assert_eq!(
            trailer_full,
            format!("body\n\nBuilt-with: PenPen {version}\nHuman-review: decided the specs")
        );

        let unsigned_task = Stamp {
            ai: String::new(),
            human: String::new(),
        };
        let task_mascot_full = unsigned_task.sign_with("body", CommitSignature::Full, true);
        assert!(
            !task_mascot_full.contains("AI review"),
            "{task_mascot_full}"
        );
        assert!(!task_mascot_full.contains("Human:"), "{task_mascot_full}");
        assert!(
            task_mascot_full.contains(&format!("Built with PenPen {version}")),
            "{task_mascot_full}"
        );
        let task_trailer_full = unsigned_task.sign_with("body", CommitSignature::Full, false);
        assert_eq!(
            task_trailer_full,
            format!("body\n\nBuilt-with: PenPen {version}")
        );
    }

    #[test]
    fn the_human_line_says_only_what_was_recorded() {
        let run = DeliverableRun::default();
        let done = TaskStatus::Done;
        let tasks = [
            task("T-1", APPROVED_COMMIT, true, false, done),
            task("T-2", APPROVED_COMMIT, true, false, done),
        ];
        assert_eq!(
            human_review(&tasks, &run, false),
            "decided the specs; viewed and approved each commit"
        );
        let tasks = [
            task("T-1", APPROVED_CHANGES, false, true, done),
            task("T-2", APPROVED_CHANGES, false, false, done),
        ];
        assert_eq!(
            human_review(&tasks, &run, false),
            "decided the specs; approved each change; edited T-1"
        );
        let tasks = [
            task("T-1", APPROVED_COMMIT, true, false, done),
            task("T-2", APPROVED_COMMIT, false, false, done),
            task("T-3", "", false, false, TaskStatus::Accepted),
        ];
        let accepted = DeliverableRun {
            accepted: true,
            ..Default::default()
        };
        assert_eq!(
            human_review(&tasks, &accepted, true),
            "decided the specs; approved 2 of 3 tasks, viewing the diff of 1; accepted T-3 \
             without its check; accepted it without its acceptance command; approved the merge"
        );
        assert_eq!(human_review(&[], &run, false), "decided the specs");
    }
}
