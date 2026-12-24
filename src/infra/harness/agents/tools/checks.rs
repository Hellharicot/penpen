use super::helpers::{approval, log_auto_approved, log_tool_event, str_argument};
use crate::base::AbortSignal;
use crate::domain::client::ToolCall;
use crate::domain::config::settings::AskBefore;
use crate::domain::harness::decision::Decision as CommitDecision;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::outline::check_scope;
use crate::infra::harness::board::backlog::read_task;
use crate::infra::harness::board::state::load_state;
use crate::infra::harness::runtime::approval::ask_commit;
use crate::infra::harness::sandbox::oracle::verify_task;
use crate::infra::harness::workspace::commit::task_scope;
use crate::infra::harness::workspace::git::{CommitType, conventional_subject, repo_root};
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::{Context, Result};
use serde_json::{Value, json};

/// The tests of the developer have the same blind spots as the code, and those that an agent
/// chooses to run may not be all of them. Returns why the review cannot approve it yet, if so.
pub(super) fn check_review(context: &AppContext, call: &ToolCall) -> Result<Option<Value>> {
    if call.name != "finish_review" || str_argument(call, "verdict") != "APPROVED" {
        return Ok(None);
    }
    // When a global review will run at the end, the tester requirement is enforced there;
    // when there is no global review (`merge_after: deliverable` or `review_global: false`),
    // each deliverable review is the only review and requires the tester to have run a test.
    let has_global_review = context.settings.harness.read().effective_review_global();
    let reviewing =
        crate::infra::harness::board::run::reviewing_deliverable(&project_harness_dir()?)?;
    if reviewing.is_some() && has_global_review {
        return Ok(None);
    }
    if load_state(&project_harness_dir()?)?.tester_ran_tests {
        return Ok(None);
    }
    Ok(Some(json!({
        "error": "not approved: the tester has run no test in this review. Ask it with \
                  `ask_tester` to try what the existing tests do not, objective by objective, \
                  then decide from its report."
    })))
}

/// Any oracle run by the tester counts, listed in `test_commands` or not: the allowlist only
/// spares the user from approving each command. A test that fails is a result: the reviewer
/// decides.
pub(super) fn is_test_run(tool: &str, output: &Value) -> bool {
    tool == "run_oracle" && output["exit_code"].is_number()
}

/// An agent saying that a task is done is not enough. Returns why it is refused, if so.
pub(super) async fn check_report(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    if call.name != "report_task" || str_argument(call, "status") != "done" {
        return Ok(None);
    }
    // Before running the tests for nothing.
    CommitType::parse(str_argument(call, "type"))?;
    let task = read_task(&project_harness_dir()?, str_argument(call, "task_id"))?;
    if let Some(refusal) = check_scope(&task)? {
        let files = refusal["outside_outline"].to_string();
        say!(
            Failed,
            "{} changed files outside its outline: {files}",
            task.id
        );
        log_tool_event(context, "outside_outline", call, &files);
        return Ok(Some(refusal));
    }
    let project = std::env::current_dir().context("Unable to read current directory")?;
    let settings = &context.settings;
    let refusal = verify_task(settings, &project, &task, abort_signal.clone()).await?;
    if refusal.is_some() || approval(context) == AskBefore::Merge {
        return Ok(refusal);
    }
    if !crate::infra::harness::workspace::git::is_git_dirty()? {
        return Ok(None);
    }
    let mode = context.settings.auto_mode();
    if mode.auto_approves_commits() {
        say!(Dim, "Auto-approved ({}): commit {}.", mode.badge(), task.id);
        log_auto_approved(context, "commit", &task.id, mode);
        return Ok(None);
    }
    let title = match str_argument(call, "title").trim() {
        "" => &task.title,
        title => title,
    };
    let commit_type = CommitType::parse(str_argument(call, "type"))?;
    let dir = project_harness_dir()?;
    let message = conventional_subject(commit_type, &task_scope(&dir, &task), title);
    let decision = ask_commit(&context.settings, &repo_root()?, &message, true).await?;
    crate::infra::harness::workspace::stamp::record_approval(
        &dir,
        &task.id,
        approval(context),
        &decision,
    )?;
    match decision {
        CommitDecision::Commit {
            is_changed: false, ..
        } => Ok(None),
        CommitDecision::Commit {
            is_changed: true, ..
        } => {
            say!(Next, "You changed files: checking again.");
            let refusal = verify_task(settings, &project, &task, abort_signal).await?;
            Ok(refusal.map(|mut refusal| {
                refusal["user"] = "The user also changed files: keep their changes.".into();
                refusal
            }))
        }
        CommitDecision::SendBack(text) => Ok(Some(json!({
            "error": "not committed: the user wants changes. Make them, then report again",
            "user_feedback": text,
        }))),
        CommitDecision::Stop => {
            if let Some(signal) = abort_signal {
                signal.set_ctrlc();
            }
            Ok(Some(
                json!({"error": "not committed: the user stopped here"}),
            ))
        }
    }
}
