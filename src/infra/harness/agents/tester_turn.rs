//! The turn of `_tester`: the copy it works in, and the tester that waits for the reviewer.
use crate::domain::tools::truncate_tool_output_with;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};
use crate::infra::harness::runtime::lanes::lane_context;
use crate::infra::harness::sandbox::suite::{self, SuiteApplyReport, SuiteBaseline};
use crate::infra::harness::sandbox::tester::{ExtractedAdditions, TesterCopy};
use crate::infra::harness::workspace::project::project_root;
use crate::infra::tools::snapshot::{Snapshot, git_in};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// The copy, while it is the tester's turn.
pub struct TesterTurn {
    config: AppContext,
    copy: Arc<TesterCopy>,
    project: PathBuf,
    before: String,
    suite_baseline: Option<SuiteBaseline>,
}

impl TesterTurn {
    pub fn start(config: &AppContext) -> Result<Self> {
        let project = project_root()?;
        let copy = Arc::new(TesterCopy::create(&project)?);
        let before = state_of(&project)?;
        // One of its own: others can run, or wait, at the same time.
        let config = lane_context(config);
        dev_state_mut(&mut config.conversation.write()).tester_copy = Some(copy.clone());
        Ok(Self {
            config,
            copy,
            project,
            before,
            suite_baseline: None,
        })
    }

    /// Starts an author-only copy at an immutable commit while Build continues on the live tree.
    pub(in crate::infra::harness) fn start_author(
        config: &AppContext,
        commit: &str,
    ) -> Result<Self> {
        let project = project_root()?;
        let copy = Arc::new(TesterCopy::create_at_commit(&project, commit, true)?);
        let config = lane_context(config);
        dev_state_mut(&mut config.conversation.write()).tester_copy = Some(copy.clone());
        Ok(Self {
            config,
            copy,
            project,
            before: String::new(),
            suite_baseline: None,
        })
    }

    /// Starts a normal copy of the current branch and applies any pre-authored temporary suite
    /// tests after recording the baseline snapshot, so those tests stay editable while branch
    /// lines stay immutable.
    pub(in crate::infra::harness) fn start_with_suite(
        config: &AppContext,
    ) -> Result<(Self, SuiteApplyReport)> {
        let project = project_root()?;
        let copy = Arc::new(TesterCopy::create(&project)?);
        let (report, baseline) = suite::apply_to_copy(&project, copy.root())?;
        let before = state_of(&project)?;
        let config = lane_context(config);
        dev_state_mut(&mut config.conversation.write()).tester_copy = Some(copy.clone());
        Ok((
            Self {
                config,
                copy,
                project,
                before,
                suite_baseline: Some(baseline),
            },
            report,
        ))
    }

    /// Where its conversation and its copy are.
    pub fn context(&self) -> AppContext {
        self.config.clone()
    }

    pub(in crate::infra::harness) fn project(&self) -> &Path {
        &self.project
    }

    pub(in crate::infra::harness) fn extract_additions(&self) -> Result<ExtractedAdditions> {
        self.copy.extract_additions()
    }

    pub(in crate::infra::harness) fn save_review_files(&self) -> Result<()> {
        let Some(baseline) = &self.suite_baseline else {
            return Ok(());
        };
        let (current_files, current_patch) = self.copy.extract_additions()?;
        suite::save_review_updates(&self.project, baseline, current_files, &current_patch)
    }

    pub fn bound_output(&self, output: &mut Value) {
        let max_chars = self.config.settings.tools.read().max_tool_output_chars;
        bound_response(output, max_chars);
    }

    /// Adds to the output of `ask_tester` what the harness saw.
    pub fn report(&self, output: &mut Value) -> Result<()> {
        let max_chars = self.config.settings.tools.read().max_tool_output_chars;
        bound_response(output, max_chars);
        let (runs, tests) = self.copy.evidence(max_chars)?;
        output["tests_run"] = runs;
        output["tests_added"] = tests.into();
        if self.copy.author_only() {
            output["suite_saved"] = true.into();
            return Ok(());
        }
        output["thrown_away"] = if self.suite_baseline.is_some() {
            "These tests are not on the branch (kept in the temporary suite until the feature closes): quote in `review.md` those that show a defect"
        } else {
            "These tests are not on the branch: quote in `review.md` those that show a defect"
        }
        .into();
        // Nothing stops a program from writing elsewhere with an absolute path.
        if state_of(&self.project)? != self.before {
            let warning = "the project changed while the tester worked in its copy";
            say!(Warning, "Check `git status`: {warning}.");
            output["warning"] = warning.into();
        }
        Ok(())
    }
}

/// A tester that asked the reviewer, with its copy and its conversation, until the answer.
struct Waiting {
    /// What the reviewer had asked it.
    question: String,
    session: String,
    turn: TesterTurn,
}

static WAITING: Mutex<Vec<Waiting>> = Mutex::new(vec![]);

fn waiting() -> MutexGuard<'static, Vec<Waiting>> {
    WAITING.lock().unwrap_or_else(|err| err.into_inner())
}

/// Keeps the tester until the reviewer answers its question.
pub fn wait(question: &str, session: &str, turn: TesterTurn) {
    waiting().push(Waiting {
        question: question.trim().to_string(),
        session: session.to_string(),
        turn,
    });
}

/// The tester that waits for an answer about `question`, and the name of its conversation.
/// When only one waits, the answer is for it, even if the question is worded otherwise.
pub fn resume(question: &str) -> Result<Option<(String, TesterTurn)>> {
    let mut waiting = waiting();
    let found = waiting.iter().position(|v| v.question == question.trim());
    let index = match (found, waiting.len()) {
        (Some(index), _) => index,
        (None, 0) => return Ok(None),
        (None, 1) => 0,
        (None, _) => {
            let questions: Vec<&str> = waiting.iter().map(|v| v.question.as_str()).collect();
            bail!(
                "Several testers wait for an answer. Give the `question` of the one you answer, \
                 as you wrote it:\n\n- {}",
                questions.join("\n- ")
            )
        }
    };
    let found = waiting.remove(index);
    Ok(Some((found.session, found.turn)))
}

/// The reviewer asks the same again, without an answer: the tester that waited is thrown away.
pub fn forget(question: &str) {
    waiting().retain(|v| v.question != question.trim());
}

/// Deletes the copies: the review is over, or the phase changed.
pub fn forget_waiting() {
    waiting().clear();
}

/// Its files, commit and branch.
fn state_of(project: &Path) -> Result<String> {
    let tree = Snapshot::take(project)?.tree;
    let head = git_in(
        project,
        &["rev-parse", "HEAD", "--abbrev-ref", "HEAD"],
        None,
    )?;
    Ok(format!("{tree}\n{head}"))
}

/// `None` for the other agents. The tester never falls back on the project.
pub fn current_copy(config: &AppContext) -> Result<Option<Arc<TesterCopy>>> {
    let conversation = config.conversation.read();
    let state = dev_state(&conversation);
    if state.pilot.as_deref() != Some("PenTest") {
        return Ok(None);
    }
    let copy = state.tester_copy.clone();
    copy.map(Some)
        .context("PenTest has no copy of the branch to work in, so nothing was done")
}

fn bound_response(output: &mut Value, max_chars: usize) {
    if let Some(response) = output.get("response").and_then(Value::as_str)
        && response.chars().count() > max_chars
    {
        output["response"] = truncate_tool_output_with(response.to_string(), max_chars).into();
    }
}

#[cfg(test)]
mod tests {
    use super::bound_response;
    use serde_json::json;

    #[test]
    fn oversized_tester_response_is_truncated_and_short_response_is_kept() {
        let mut short = json!({"response": "ok"});
        bound_response(&mut short, 100);
        assert_eq!(short["response"], "ok");

        let long_text = "x".repeat(500);
        let mut long = json!({"response": long_text});
        bound_response(&mut long, 100);
        let bounded = long["response"].as_str().unwrap();
        assert!(bounded.len() < 500);
        assert!(bounded.contains("[TRUNCATED:"), "{bounded}");
    }
}
