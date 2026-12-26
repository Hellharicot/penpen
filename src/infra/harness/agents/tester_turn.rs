//! The turn of `_tester`: the copy it works in, and the tester that waits for the reviewer.
use crate::domain::tools::truncate_tool_output_with;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};
use crate::infra::harness::sandbox::tester::TesterCopy;
use crate::infra::harness::workspace::project::project_root;
use crate::infra::tools::snapshot::{Snapshot, git_in};

use anyhow::{Context, Result};
use serde_json::Value;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// The copy, while it is the tester's turn.
pub struct TesterTurn {
    config: AppContext,
    copy: Arc<TesterCopy>,
    project: PathBuf,
    before: String,
}

impl TesterTurn {
    pub fn start(config: &AppContext) -> Result<Self> {
        let project = project_root()?;
        let copy = Arc::new(TesterCopy::create(&project)?);
        let before = state_of(&project)?;
        dev_state_mut(&mut config.conversation.write()).tester_copy = Some(copy.clone());
        Ok(Self {
            config: config.clone(),
            copy,
            project,
            before,
        })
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
        output["thrown_away"] =
            "These tests are not on the branch: quote in `review.md` those that show a defect"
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

impl Drop for TesterTurn {
    fn drop(&mut self) {
        dev_state_mut(&mut self.config.conversation.write()).tester_copy = None;
    }
}

/// A tester that asked the reviewer, with its copy and its conversation, until the answer.
struct Waiting {
    session: String,
    turn: TesterTurn,
}

static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

fn waiting() -> MutexGuard<'static, Option<Waiting>> {
    WAITING.lock().unwrap_or_else(|err| err.into_inner())
}

/// Keeps the tester until the reviewer answers its question.
pub fn wait(session: &str, turn: TesterTurn) {
    let session = session.to_string();
    *waiting() = Some(Waiting { session, turn });
}

/// The tester that waits for an answer, and the name of its conversation.
pub fn resume() -> Option<(String, TesterTurn)> {
    waiting().take().map(|v| (v.session, v.turn))
}

/// Deletes its copy: the reviewer asked something else, or the phase changed.
pub fn forget_waiting() {
    waiting().take();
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
