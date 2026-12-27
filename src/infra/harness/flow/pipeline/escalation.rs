//! After a failure: who goes on, up to the user.
use crate::base::AbortSignal;
use crate::base::icons::{COMMENT, EDIT, OK, PAUSED};
use crate::domain::tools::truncate_tool_output_with;
use crate::domain::ui_port::{choose, edit_text, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::blackboard_tools::eval_blackboard_tool;
use crate::infra::harness::agents::lead;
use crate::infra::harness::agents::lead::Route;
use crate::infra::harness::board::attempts;
use crate::infra::harness::board::backlog::{
    BacklogTask, DeliverableChange, change_success_command, load_deliverables, read_task,
    update_deliverable,
};
use crate::infra::harness::board::folders::fix_file;
use crate::infra::harness::flow::gate::{open_document, read_label};
use crate::infra::harness::runtime::routing::Caller;
use crate::infra::harness::sandbox::oracle::run_success_command;

use anyhow::{Result, bail};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use super::journal::note;
use super::journal::preview_text;
use super::turn::ask_agent;
use super::turn::run_pilot_turn;
use std::path::Path;

/// What to do with a task, or an acceptance, that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Next {
    Retry,
    Accept,
    Stop,
    /// The lead chose the user: they decide in a menu.
    AskUser,
}

/// The lead chooses who goes on with a task, or an acceptance, that failed, within the
/// limits of the harness.
pub(super) async fn choose_route(
    config: &AppContext,
    subject: &lead::Subject,
    failures: usize,
    abort_signal: &AbortSignal,
) -> Result<Route> {
    // On the last failed attempt, the user decides, whatever the lead chose.
    let task_failures = config.settings.harness_limits().task_failures;
    let is_last = failures >= task_failures;
    let choice = match is_last {
        true => format!(
            "This was attempt {failures}: the user decides now. Call `route_task` with `user`, \
             and give them in `instructions` what was tried, what you think blocks, and what \
             they have to decide."
        ),
        false => format!(
            "Choose who goes on with it, with `route_task`. On attempt {task_failures}, \
             the user decides."
        ),
    };
    let id = &subject.id;
    let message = match subject.kind {
        lead::SubjectKind::Review => unreachable!("only the lead chooses who goes on"),
        lead::SubjectKind::Task => format!("{id} failed (attempt {failures}). {choice}"),
        lead::SubjectKind::Acceptance => format!(
            "All the tasks of {id} are closed, but its acceptance command failed (attempt \
             {failures}). No developer works on it: to fix it, have the backlogger add \
             corrective tasks to {id} with `dispatch_penship` (the user accepts them), then \
             choose `retry`: they are built, and the command runs again. The explorer and the \
             fixer answer you, and you choose again. {choice}"
        ),
    };
    let signal = abort_signal.clone();
    let Some(_) =
        run_pilot_turn(config, signal, "PenBuild", Some(subject), &message, false).await?
    else {
        bail!("interrupted (CTRL+C)");
    };
    let route = match lead::take_route() {
        Some(route) if is_last => {
            note(
                config,
                "limit_reached",
                &format!("task_failures {task_failures}"),
            );
            Route {
                next: lead::Next::User,
                ..route
            }
        }
        Some(route) => route,
        None => {
            let next = lead::Next::by_default(failures, task_failures);
            note(config, "route_default", next.as_str());
            say!(
                Warning,
                "PenBuild chose no one: `{}` goes on.",
                next.as_str()
            );
            Route {
                next,
                instructions: String::new(),
            }
        }
    };
    let detail = format!(
        "{}: {}",
        route.next.as_str(),
        preview_text(&route.instructions)
    );
    note(config, "route_chosen", &detail);
    Ok(route)
}

/// Gets advice for the next attempt, or leaves the decision to the user.
pub(super) async fn follow_route(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
    failures: usize,
    route: Route,
    abort_signal: &AbortSignal,
) -> Result<Next> {
    let focus = route.instructions.trim();
    let id = &subject.id;
    let (from, advice) = match route.next {
        lead::Next::Retry => {
            match subject.kind {
                lead::SubjectKind::Task => {
                    say!(Next, "PenDev tries again, with the advice of PenBuild")
                }
                lead::SubjectKind::Acceptance => say!(Next, "{id} is checked again"),
                lead::SubjectKind::Review => unreachable!("only the lead chooses who goes on"),
            }
            ("PenBuild", focus.to_string())
        }
        lead::Next::Explorer => {
            say!(Next, "PenSearch looks for the cause");
            let ask = match focus.is_empty() {
                true => {
                    "Find in the repository the facts that explain why, and what the next \
                         attempt needs to know."
                }
                false => focus,
            };
            let what = match subject.kind {
                lead::SubjectKind::Review => unreachable!("only the lead chooses who goes on"),
                lead::SubjectKind::Task => "The task below failed.",
                lead::SubjectKind::Acceptance => {
                    "The acceptance command of the deliverable below failed."
                }
            };
            let question = format!(
                "{what} {ask}\n\n{}{}",
                subject.context,
                attempts::describe_failures(id)
            );
            let args = json!({"question": question});
            let pinned_before =
                crate::infra::harness::agents::blackboard_tools::snapshot_pinned_explorations(dir);
            let reply = ask_agent(config, "ask_pensearch", &args, abort_signal).await?;
            // The reply is only a summary: include ephemeral files plus any pinned file just written.
            let files =
                crate::infra::harness::agents::blackboard_tools::read_explorations_for_reply(
                    dir,
                    &pinned_before,
                );
            ("PenSearch", with_document(reply, files))
        }
        lead::Next::Fixer => {
            say!(Next, "PenFix looks for a fix");
            let path = dir.join(fix_file(dir));
            let before = std::fs::read_to_string(&path).unwrap_or_default();
            let reply = dispatch_fixer(config, subject, focus, abort_signal).await?;
            let is_new = std::fs::read_to_string(&path).is_ok_and(|v| v != before);
            let file = match is_new {
                true => eval_blackboard_tool("read_fix", &json!({}), None),
                false => Ok(None),
            };
            ("PenFix", with_document(reply, file))
        }
        lead::Next::User => {
            if !focus.is_empty() {
                say!(Next, "PenBuild: {focus}");
            }
            return Ok(Next::AskUser);
        }
    };
    if route.next != lead::Next::Retry {
        note(
            config,
            "helper_answered",
            &format!("{from}: {}", preview_text(&advice)),
        );
        // Whole, whereas the developer gets it cut.
        let event = format!("After failed attempt {failures}, {from} answered:\n\n{advice}");
        lead::tell(dir, id, &event);
    }
    let max_chars = config.settings.tools.read().max_tool_output_chars;
    let advice = truncate_tool_output_with(advice, max_chars);
    attempts::advise(id, from, &advice);
    Ok(Next::Retry)
}

/// The user has the last word on an acceptance. `Next::AskUser` means that the lead
/// chooses again, with what the user told it.
pub(super) async fn ask_user_acceptance(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
) -> Result<Next> {
    let id = &subject.id;
    let Some(_turn) =
        crate::infra::harness::runtime::turns::turn_async(&format!("{id} failed its acceptance"))
            .await
    else {
        return Ok(Next::Stop);
    };
    show!("{}", attempts::describe_failures(id));
    let deliverables = load_deliverables(dir)?;
    let Some(deliverable) = deliverables.into_iter().find(|d| d.id == *id) else {
        bail!("Deliverable `{id}` is no longer in `backlog.yaml`");
    };
    let title = format!("{id} failed its acceptance. What do you want to do?");
    let options = vec![
        format!("{COMMENT} Tell PenBuild how to go on"),
        format!(
            "{EDIT} Change its acceptance command (`{}`)",
            deliverable.acceptance_command()
        ),
        format!("{OK} Accept the deliverable as built"),
        format!("{PAUSED} Stop here"),
        read_label(&fix_file(dir)),
    ];
    let picked = loop {
        let (title, options) = (title.clone(), options.clone());
        match spawn_blocking(move || choose(&title, &options)).await? {
            Some(4) => open_document(&config.settings, dir, &fix_file(dir)).await,
            picked => break picked,
        }
    };
    let choices = [
        "tell the lead",
        "change the acceptance command",
        "accept",
        "stop",
    ];
    let choice = picked.and_then(|v| choices.get(v)).unwrap_or(&"stop");
    note(config, "user_decision", choice);
    match picked {
        Some(0) => {
            let question = format!("How should PenBuild go on with {id}?");
            let Some(advice) = spawn_blocking(move || edit_text(&question, "")).await? else {
                return Ok(Next::Stop);
            };
            lead::tell(dir, id, &format!("The user says:\n\n{advice}"));
            Ok(Next::AskUser)
        }
        Some(1) => {
            let current = deliverable.acceptance_command().to_string();
            let edited = spawn_blocking(move || edit_text("Acceptance command:", &current)).await?;
            let Some(command) = edited else {
                return Ok(Next::Stop);
            };
            let change = DeliverableChange {
                acceptance: Some(command.clone()),
                ..Default::default()
            };
            update_deliverable(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                id,
                change,
            )?;
            let event = format!("The user changed the acceptance command to `{command}`.");
            lead::tell(dir, id, &event);
            Ok(Next::Retry)
        }
        Some(2) => Ok(Next::Accept),
        _ => {
            let event = format!("The user stopped the work on {id} for now.");
            lead::tell(dir, id, &event);
            attempts::forget_task(id);
            crate::infra::harness::runtime::build::stopped_on(id);
            say!(
                Paused,
                "stopped on {id} — `:answer` tells PenBuild how to go on, or `:resume` tries \
                 again"
            );
            Ok(Next::Stop)
        }
    }
}

/// The user has the last word on a task.
pub(super) async fn ask_user(
    config: &AppContext,
    dir: &Path,
    task: &BacklogTask,
    abort_signal: &AbortSignal,
) -> Result<Next> {
    let Some(_turn) =
        crate::infra::harness::runtime::turns::turn_async(&format!("{} failed", task.id)).await
    else {
        return Ok(Next::Stop);
    };
    show!("{}", attempts::describe_failures(&task.id));
    let title = format!("{} failed. What do you want to do?", task.id);
    let options = vec![
        format!("{COMMENT} Give advice to PenDev and try again"),
        format!(
            "{EDIT} Change its success command (`{}`)",
            task.success_command()
        ),
        format!("{OK} Accept the task as done"),
        format!("{PAUSED} Stop here"),
        // What _fixer found.
        read_label(&fix_file(dir)),
    ];
    let picked = loop {
        let (title, options) = (title.clone(), options.clone());
        match spawn_blocking(move || choose(&title, &options)).await? {
            Some(4) => open_document(&config.settings, dir, &fix_file(dir)).await,
            picked => break picked,
        }
    };
    let choices = [
        "advise the developer",
        "change the success command",
        "accept",
        "stop",
    ];
    let choice = picked.and_then(|v| choices.get(v)).unwrap_or(&"stop");
    note(config, "user_decision", choice);
    match picked {
        Some(0) => {
            let question = format!("How should PenDev go on with {}?", task.id);
            let Some(advice) = spawn_blocking(move || edit_text(&question, "")).await? else {
                return Ok(Next::Stop);
            };
            attempts::advise(&task.id, "the user", &advice);
            let event = format!("The user advised PenDev:\n\n{advice}");
            lead::tell(dir, &task.id, &event);
            attempts::allow_scope_gaps(&task.id);
            Ok(Next::Retry)
        }
        Some(1) => {
            let current = task.success_command().to_string();
            let edited = spawn_blocking(move || edit_text("Success command:", &current)).await?;
            let Some(command) = edited else {
                return Ok(Next::Stop);
            };
            let command = command.trim();
            if command.is_empty()
                || !change_success_command(
                    &crate::infra::harness::runtime::actor::capture(),
                    dir,
                    &task.id,
                    command,
                )?
            {
                return Ok(Next::Stop);
            }
            let event = format!("The user changed the success command to `{command}`.");
            lead::tell(dir, &task.id, &event);
            let task = read_task(dir, &task.id)?;
            let project = std::env::current_dir()?;
            let signal = Some(abort_signal.clone());
            let result = {
                let _worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
                run_success_command(&config.settings, &project, &task, signal).await?
            };
            if result.is_some_and(|v| v["exit_code"] == 0) {
                return Ok(Next::Accept);
            }
            let advice = format!("The success command is now `{command}`.");
            attempts::advise(&task.id, "the user", &advice);
            Ok(Next::Retry)
        }
        Some(2) => Ok(Next::Accept),
        _ => Ok(Next::Stop),
    }
}

/// The lead answers the questions of the fixer: it knows the specs, the backlog and what
/// the user said.
async fn dispatch_fixer(
    config: &AppContext,
    subject: &lead::Subject,
    focus: &str,
    abort_signal: &AbortSignal,
) -> Result<String> {
    let id = &subject.id;
    let mut args = match subject.kind {
        lead::SubjectKind::Review => unreachable!("only the lead calls the fixer"),
        lead::SubjectKind::Task => json!({"task_id": id, "focus": focus}),
        lead::SubjectKind::Acceptance => json!({"deliverable": id, "focus": focus}),
    };
    // So that two agents cannot go on asking each other.
    for _ in 0..config.settings.harness_limits().fixer_questions {
        let caller = Caller::listen();
        let reply = ask_agent(config, "dispatch_penfix", &args, abort_signal).await?;
        let Some(question) = caller.take_question() else {
            return Ok(reply);
        };
        say!(Next, "PenBuild answers: {question}");
        let message = format!(
            "The fixer works on {id} and asks:\n\n{question}\n\nFind the answer in what \
             happened on it, on the blackboard, with `ask_pensearch`, or from the user with \
             `escalate_user`. Your reply is passed on to the fixer as is, so write only the \
             answer, self-contained, and do not call `route_task`: the harness then goes on \
             by itself. If a success or acceptance command is itself wrong, have it corrected \
             with `dispatch_penship` first."
        );
        let signal = abort_signal.clone();
        let Some(answer) =
            run_pilot_turn(config, signal, "PenBuild", Some(subject), &message, false).await?
        else {
            bail!("interrupted (CTRL+C)");
        };
        args["answer"] = answer.into();
    }
    // Nobody listens anymore: further questions go to the user.
    ask_agent(config, "dispatch_penfix", &args, abort_signal).await
}

/// Agents that cannot read the document get it with the reply.
fn with_document(reply: String, document: Result<Option<Value>>) -> String {
    let document = document.ok().flatten();
    match document.as_ref().and_then(|v| v["content"].as_str()) {
        Some(content) if !content.trim().is_empty() => format!("{reply}\n\n{content}"),
        _ => reply,
    }
}
