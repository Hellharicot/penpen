//! Running the harness from the REPL: pilot sessions, the Phase 4 loop, `:next` and the
//! closing menu.
use crate::chat::{AppContext, internal_agent_role};
use crate::client::{Message, MessageContent, MessageRole};
use crate::config::settings::{AskBefore, AuditMode, MergeAfter};
use crate::function::truncate_tool_output_with;
use crate::harness::agents::delegate::{
    compress_after_code_turn, eval_delegate_tool, note_interruption, run_subagent_session_inner,
};
use crate::harness::agents::lead::{self, Route};
use crate::harness::agents::outline::head_commit;
use crate::harness::agents::pilot_session::{load_pilot_session, save_pilot_session};
use crate::harness::board::attempts;
use crate::harness::board::backlog::{
    BacklogTask, Deliverable, DeliverableChange, accept_task, all_deliverables_finished,
    change_success_command, has_pending_plan_deliverables, load_backlog, load_deliverables,
    next_deliverable, next_task_in, read_task, update_deliverable, waiting_tasks,
};
use crate::harness::board::blackboard::eval_blackboard_tool;
use crate::harness::board::folders::{execution_file, fix_file, review_file};
use crate::harness::board::run::{self, DeliverableStatus, TaskStatus};
use crate::harness::board::seen::Seen;
use crate::harness::board::specs::{SpecsYaml, load_specs_yaml, read_specs};
use crate::harness::board::state::{Phase, Verdict};
use crate::harness::flow::approval::{Decision, ask_commit, print_diff, print_files, printable};
use crate::harness::flow::close::{
    CloseAction, CloseOutcome, Feature, apply_close_action, current_review_verdict,
};
use crate::harness::flow::dev_state::{dev_state, dev_state_mut};
use crate::harness::flow::gate::{Answer, ask_gate, check_document, open_document, read_label};
use crate::harness::flow::routing::{Caller, is_aborted, route_free_message};
use crate::harness::sandbox::oracle::{run_acceptance_command, run_success_command};
use crate::harness::{
    CommitType, conventional_subject, git_commit_task, is_git_dirty, project_harness_dir,
    repo_root, workbench_branch,
};
use crate::utils::icons::{ACCEPT, COMMENT, DELETE, DIFF, EDIT, MERGE, NEXT, OK, PAUSED, READ};
use crate::utils::mascot::{self, Eye};
use crate::utils::ui::{say, show};
use crate::utils::{AbortSignal, confirm, dimmed_text, edit_text, select_menu};

use anyhow::{Result, bail};
use crossterm::cursor;
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// `build::is_running` also covers Review and the closing menu. This flag says specifically
/// that Exec finished its deliverables, which is when deferred work may start.
static EXEC_FINISHED: AtomicBool = AtomicBool::new(false);
static EXEC_FINISHED_GENERATION: AtomicU64 = AtomicU64::new(0);

fn set_exec_finished(finished: bool) {
    EXEC_FINISHED.store(finished, Ordering::SeqCst);
    EXEC_FINISHED_GENERATION.store(
        if finished {
            crate::harness::flow::build::generation()
        } else {
            0
        },
        Ordering::SeqCst,
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitFor {
    Plan,
    Exec,
    Both,
}

/// A Plan request held until the selected lane generations finish. Validation and
/// `start_plan` share the SPECS lock, so Design cannot replace the specs before the snapshot.
#[derive(Clone)]
struct DeferredPlan {
    config: AppContext,
    abort_signal: AbortSignal,
    answer: Answer,
    dir: PathBuf,
    specs: SpecsYaml,
    wait: WaitFor,
    plan_generation: u64,
    exec_generation: u64,
}

static DEFERRED_PLAN: Mutex<Option<DeferredPlan>> = Mutex::new(None);
/// Saved `AppContext` when Plan releases a deliverable while Build is finishing or paused on Plan.
static PENDING_BUILD_WAKE: Mutex<Option<AppContext>> = Mutex::new(None);

/// Serializes queue handoffs with explicit starts and feature closing. Reentrant because a
/// reset clears queues while the closing path already holds this lock.
static HANDOFF: parking_lot::ReentrantMutex<()> = parking_lot::ReentrantMutex::new(());

fn handoff_lock() -> parking_lot::ReentrantMutexGuard<'static, ()> {
    HANDOFF.lock()
}

fn deferred_plan_lock() -> std::sync::MutexGuard<'static, Option<DeferredPlan>> {
    DEFERRED_PLAN.lock().unwrap_or_else(|err| err.into_inner())
}

fn pending_build_wake_lock() -> std::sync::MutexGuard<'static, Option<AppContext>> {
    PENDING_BUILD_WAKE
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

fn clear_deferred_plan() {
    let _handoff = handoff_lock();
    *deferred_plan_lock() = None;
}

fn clear_pending_build_wake() {
    *pending_build_wake_lock() = None;
}

fn reset_deferred_work() {
    let _handoff = handoff_lock();
    clear_deferred_plan();
    clear_pending_build_wake();
    set_exec_finished(false);
}

fn defer_plan(
    config: &AppContext,
    abort_signal: AbortSignal,
    answer: Answer,
    wait: WaitFor,
    plan_generation: u64,
    exec_generation: u64,
) -> Result<()> {
    let _handoff = handoff_lock();
    let dir = project_harness_dir()?;
    let specs = load_specs_yaml(&dir)?;
    let already_idle = match wait {
        WaitFor::Plan => !crate::harness::flow::plan::is_running(),
        WaitFor::Exec => !crate::harness::flow::build::is_running(),
        WaitFor::Both => {
            !crate::harness::flow::plan::is_running() && !crate::harness::flow::build::is_running()
        }
    };
    if already_idle {
        clear_deferred_plan();
        if abort_signal.aborted() {
            say!(Paused, "The deferred Plan request was cancelled.");
            return Ok(());
        }
        return launch_plan_from_specs(config, &dir, answer);
    }
    *deferred_plan_lock() = Some(DeferredPlan {
        config: config.clone(),
        abort_signal,
        answer,
        dir,
        specs,
        wait,
        plan_generation,
        exec_generation,
    });
    crate::harness::flow::routing::set_next_prompted(false);
    match wait {
        WaitFor::Plan => say!(Next, "The current specs are queued for the next Plan slot."),
        WaitFor::Exec => say!(
            Next,
            "Exec is still working. The current specs will be sent to the Plan lane when Exec finishes."
        ),
        WaitFor::Both => say!(
            Next,
            "The current specs will be sent to the Plan lane when Plan and Exec finish."
        ),
    }
    start_deferred_plan();
    Ok(())
}

fn validate_deferred_plan(
    plan: &DeferredPlan,
    current_dir: &Path,
    current_specs: &SpecsYaml,
) -> Result<()> {
    if plan.dir != current_dir {
        bail!("the project changed while Exec was running");
    }
    if plan.specs != *current_specs {
        bail!("the specs changed while Exec was running");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readiness {
    NotReady,
    Ready,
    Stale,
}

fn exec_readiness_at(
    generation: u64,
    current_generation: u64,
    finished_generation: u64,
    finished: bool,
) -> Readiness {
    if finished && finished_generation == generation {
        return Readiness::Ready;
    }
    if current_generation != generation && finished_generation != generation {
        return Readiness::Stale;
    }
    Readiness::NotReady
}

fn exec_readiness(generation: u64) -> Readiness {
    exec_readiness_at(
        generation,
        crate::harness::flow::build::generation(),
        EXEC_FINISHED_GENERATION.load(Ordering::SeqCst),
        EXEC_FINISHED.load(Ordering::SeqCst),
    )
}

fn plan_slot_ready(plan: &DeferredPlan) -> bool {
    !crate::harness::flow::plan::is_running()
        && crate::harness::flow::plan::generation() > plan.plan_generation
}

fn deferred_readiness(plan: &DeferredPlan) -> Readiness {
    match plan.wait {
        WaitFor::Plan => {
            if plan_slot_ready(plan) {
                Readiness::Ready
            } else {
                Readiness::NotReady
            }
        }
        WaitFor::Exec => exec_readiness(plan.exec_generation),
        WaitFor::Both => {
            let exec = exec_readiness(plan.exec_generation);
            if exec == Readiness::Stale {
                Readiness::Stale
            } else if exec == Readiness::Ready && plan_slot_ready(plan) {
                Readiness::Ready
            } else {
                Readiness::NotReady
            }
        }
    }
}

/// Starts a request only when its selected lane generations are ready. This is synchronous so
/// the SPECS guard covers validation, phase preparation, the increment snapshot, and `plan::start`.
fn start_deferred_plan() {
    let _handoff = handoff_lock();
    let plan = deferred_plan_lock().clone();
    let Some(plan) = plan else {
        return;
    };
    match deferred_readiness(&plan) {
        Readiness::NotReady => return,
        Readiness::Stale => {
            deferred_plan_lock().take();
            say!(
                Paused,
                "The deferred Plan request is stale and was cancelled."
            );
            return;
        }
        Readiness::Ready => {}
    }
    deferred_plan_lock().take();
    if plan.abort_signal.aborted() {
        say!(Paused, "The deferred Plan request was cancelled.");
        return;
    }
    let started = (|| -> Result<()> {
        let _specs = crate::harness::board::lock::hold(&crate::harness::board::lock::SPECS);
        let current_dir = project_harness_dir()?;
        let current_specs = load_specs_yaml(&plan.dir)?;
        validate_deferred_plan(&plan, &current_dir, &current_specs)?;
        if crate::harness::flow::plan::is_running() {
            bail!("the Plan lane is already running");
        }
        crate::harness::check_blackboard(&plan.dir)?;
        if read_specs(&plan.dir)?.is_empty() {
            bail!("`specs.yaml` has no objective yet");
        }
        launch_plan_from_specs(&plan.config, &plan.dir, plan.answer)?;
        Ok(())
    })();
    if let Err(err) = started {
        say!(
            Warning,
            "Deferred Plan request cancelled: {err:#}. Review the specs and run `:plan` when ready."
        );
    }
}

/// Wakes or schedules Build when Plan releases a deliverable (`release_deliverable`).
pub fn wake_build_on_release(config: &AppContext) {
    let _handoff = handoff_lock();
    let Ok(dir) = project_harness_dir() else {
        return;
    };
    let has_ready = next_deliverable(&dir).ok().flatten().is_some();
    if !has_ready {
        return;
    }
    if crate::harness::flow::build::is_running() {
        *pending_build_wake_lock() = Some(config.clone());
        return;
    }
    clear_pending_build_wake();
    if let Err(err) = start_build(config, None) {
        crate::harness::flow::plan::step(&format!("could not wake build: {err:#}"));
    }
}

fn maybe_wake_build_on_exit() {
    let _handoff = handoff_lock();
    let Some(config) = pending_build_wake_lock().take() else {
        return;
    };
    if crate::harness::flow::build::is_running() {
        *pending_build_wake_lock() = Some(config);
        return;
    }
    let Ok(dir) = project_harness_dir() else {
        return;
    };
    let ready = next_deliverable(&dir).ok().flatten().is_some()
        || (!crate::harness::flow::plan::is_running()
            && !has_pending_plan_deliverables(&dir).unwrap_or(true)
            && all_deliverables_finished(&dir).unwrap_or(false));
    if ready && let Err(err) = start_build(&config, None) {
        say!(Warning, "Could not resume the build: {err:#}");
    }
}

/// Called by `build::start` after the old lane has released `RUNNING`.
pub(crate) fn on_build_lane_exit() {
    start_deferred_plan();
    maybe_wake_build_on_exit();
}

/// Called by `plan::start` after the old Plan lane has released its increment.
pub(crate) fn on_plan_lane_exit() {
    start_deferred_plan();
    maybe_wake_build_on_exit();
}

/// `None` at the end of the pipeline: activating a pilot would reopen its phase, and the
/// closing menu would never be offered.
pub fn pilot_after_phase_sync(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::EndOfPipeline => None,
        other => Some(crate::harness::flow::routing::route_target_pilot(other)),
    }
}

pub async fn start_pilot_session(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    kickoff: &str,
) -> Result<()> {
    // A pilot whose files have not changed since its last run has nothing to do.
    if let Ok(dir) = project_harness_dir() {
        let phase_name = match pilot {
            "_specifier" => "specs",
            "_auditor" => "audit",
            "_planner" => "plan",
            "_lead" => "exec",
            "_reviewer" => "review",
            _ => "",
        };
        if !phase_name.is_empty() {
            let current = crate::harness::board::state::current_pilot_checksums(&dir, phase_name);
            let state = crate::harness::board::state::load_state(&dir)?;
            if let Some(last) = state.last_pilot_checksums.as_ref() {
                let same = current.iter().all(|(k, v)| last.get(k) == Some(v))
                    && last.keys().all(|k| current.contains_key(k));
                if same && !current.is_empty() {
                    say!(
                        Next,
                        "phase resumed, files unchanged — staying on pilot {pilot}."
                    );
                    return Ok(());
                }
            }
            let mut state = state;
            state.last_pilot_checksums = Some(current);
            let _ = crate::harness::board::state::save_state(&dir, &state);
        }
    }
    run_pilot_message(config, abort_signal, pilot, kickoff, true).await
}

pub async fn route_and_run_free_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    message: &str,
) -> Result<()> {
    let (pilot, message) = route_free_message(config, message)?;
    show!(
        "{}",
        dimmed_text(&format!("{NEXT} message routed to {pilot}"))
    );
    run_pilot_message(config, abort_signal, &pilot, &message, false).await
}

#[async_recursion::async_recursion]
async fn run_pilot_message(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    message: &str,
    is_kickoff: bool,
) -> Result<()> {
    // What the build left to the design: a feature closed, or sent back to the specs.
    let mut pilot = pilot.to_string();
    if sync_new_feature(config)? {
        pilot = "_specifier".to_string();
    }
    let pilot = pilot.as_str();
    // Only the build has a deliverable or a task to be about.
    if !matches!(pilot, "_lead" | "_reviewer") {
        about("");
    }
    log_new_increment(config)?;
    if !is_kickoff {
        note(
            config,
            "user_message",
            &format!("to {pilot}: {}", preview_text(message)),
        );
    }
    // The build asks through `:answer`, while the user talks to the design.
    if crate::harness::flow::build::is_running() && matches!(pilot, "_lead" | "_reviewer") {
        say!(
            Next,
            "The build runs in the background: `:answer` answers its questions, and `:stop` \
             stops it."
        );
        return Ok(());
    }
    // During the review of a deliverable, the reviewer has the user's answer.
    if pilot == "_lead" {
        let dir = project_harness_dir()?;
        if let Some(id) = run::reviewing_deliverable(&dir)? {
            let subject = review_subject(&dir, &id)?;
            let reviewed = run_reviewer_turn(config, &dir, &subject, message, &abort_signal);
            let reviewed = reviewed.await;
            crate::harness::record_repo_state();
            return match reviewed {
                Ok(true) => start_build(config, None),
                Ok(false) => Ok(()),
                Err(_) if is_aborted(&abort_signal) => {
                    say!(Paused, "_reviewer interrupted — type a message to go on.");
                    Ok(())
                }
                Err(err) => Err(err),
            };
        }
    }
    let subject = match pilot {
        "_lead" => lead::current_subject(&project_harness_dir()?)?,
        _ => None,
    };
    let signal = abort_signal.clone();
    let reply = run_pilot_turn(config, signal, pilot, subject.as_ref(), message, is_kickoff).await;
    crate::harness::record_repo_state();
    let reply = reply?;
    if reply.is_none() {
        say!(Paused, "{pilot} interrupted — type a message to go on.");
        return Ok(());
    }
    // Also after the user stopped the task: it is the one way to start it again.
    if let Some(route) = lead::take_route() {
        return start_build(config, Some(route));
    }
    // The final review asked for corrections: they are built at once.
    if pilot == "_reviewer"
        && let Some(id) = correct_final_review(config, &project_harness_dir()?).await?
    {
        say!(Next, "{id} corrects what the final review found");
        return start_build(config, None);
    }
    maybe_prompt_next_phase(config, abort_signal).await
}

/// Makes what the final review found into a deliverable, unless the user, when asked,
/// declines: the closing menu then lets them decide. Returns the deliverable, if any.
async fn correct_final_review(config: &AppContext, dir: &Path) -> Result<Option<String>> {
    let pending = run::take_final_defects(dir)?;
    if pending.is_empty() {
        return Ok(None);
    }
    run::set_final_defects(dir, &pending)?;
    let mut make = true;
    if config.settings.harness.read().ask_before_corrections {
        let mode = config.settings.auto_mode();
        if mode.auto_approves_commits() {
            say!(
                Dim,
                "Auto-approved ({}): create corrective deliverable.",
                mode.badge()
            );
            note(
                config,
                "auto_approved",
                &format!("{}: corrective deliverable", mode.name()),
            );
        } else {
            for (objective, finding) in &pending {
                show!("  {objective}: {finding}");
            }
            let question =
                "The final review found these defects. Correct them in a new deliverable?";
            let answer = spawn_blocking(move || confirm(question, true)).await?;
            make = answer == Some(true);
            let choice = match make {
                true => "corrective deliverable",
                false => "no corrective deliverable",
            };
            note(config, "user_decision", choice);
        }
    }
    let id = crate::harness::agents::control::settle_final_defects(dir, make)?;
    if let Some(id) = &id {
        note(
            config,
            "corrections_added",
            &format!("{id}, {} defect(s)", pending.len()),
        );
    }
    Ok(id)
}

/// Returns the reply of the pilot, or `None` if the user interrupted it. `subject` is what
/// `_lead` talks about.
async fn run_pilot_turn(
    config: &AppContext,
    abort_signal: AbortSignal,
    pilot: &str,
    subject: Option<&lead::Subject>,
    message: &str,
    is_kickoff: bool,
) -> Result<Option<String>> {
    // In CODE mode, only the agents of the harness talk.
    crate::harness::clear_role_for_dev(config);
    let role = internal_agent_role(pilot)
        .ok_or_else(|| anyhow::anyhow!("Invalid harness pilot name `{pilot}`"))?;
    crate::harness::load_pilot_agent_override(config, pilot);
    say!(Dim, "{NEXT} pilot {pilot}");
    // Even if the cursor is not reported at column 0, the next block must not stick
    // to this line.
    show!();
    let phase_name = match pilot {
        "_specifier" => "specs",
        "_auditor" => "audit",
        "_planner" => "plan",
        "_lead" => "exec",
        "_reviewer" => "review",
        _ => "",
    };
    let harness_dir = project_harness_dir().ok();
    {
        let mut conversation = config.conversation.write();
        let state = dev_state_mut(&mut conversation);
        state.forget_session_of_other_pilots(pilot);
        if pilot == "_lead" {
            // It has one for each task: the one in RAM may be of another.
            state.pilot_session = None;
            // Only a choice made in this turn is followed.
            lead::take_route();
        }
    }
    if let Some(subject) = subject {
        say!(Dim, "  about {}", subject.id);
    }
    let is_new_session = dev_state(&config.conversation.read())
        .pilot_session
        .is_none();
    if is_new_session {
        let loaded = harness_dir
            .as_ref()
            .filter(|_| !phase_name.is_empty())
            .and_then(|dir| match subject {
                Some(subject) if subject.kind == lead::SubjectKind::Review => {
                    lead::load_review_session(dir, &subject.id)
                }
                Some(subject) => lead::load_session(dir, &subject.id),
                None => load_pilot_session(dir, phase_name),
            });
        let mut session = loaded.unwrap_or_default();
        session.set_save_session(Some(false));
        if session.messages_mut().is_empty() {
            let system_prompt =
                crate::harness::agents::delegate::build_subagent_system_prompt(role)?;
            session.push_message(Message::new(
                MessageRole::System,
                MessageContent::Text(system_prompt),
            ));
        }
        dev_state_mut(&mut config.conversation.write()).pilot_session = Some(session);
    }
    let is_resumed = dev_state(&config.conversation.read())
        .pilot_session
        .as_ref()
        .is_some_and(|v| v.messages().len() > 1 || v.has_compressed_messages());
    if is_kickoff && is_resumed {
        // Some APIs refuse a conversation that ends with a reply, so wait for the user.
        say!(
            Next,
            "{pilot} is back with its conversation: type a message to go on."
        );
        return Ok(Some(String::new()));
    }
    crate::harness::logs::activity::log_event(
        &config.settings.harness,
        role,
        "pilot_start",
        "",
        &format!("pilot {pilot} started"),
        "",
        0,
        0,
        0,
        0.0,
    );
    let result = {
        let mut message = message.to_string();
        if let Some(seen) = harness_dir.as_ref().and_then(|v| Seen::by(v, pilot)) {
            match is_resumed {
                true => {
                    if let Some(changes) = seen.take_changes()? {
                        message = format!("{message}\n\n{changes}");
                        say!(Dim, "  with your changes to the documents");
                    }
                }
                false => seen.forget(),
            }
        }
        let mut read_events = 0;
        match (harness_dir.as_ref(), subject) {
            (_, Some(subject)) if subject.kind == lead::SubjectKind::Review => {
                if !is_resumed {
                    message = format!("{}\n\n## Message\n\n{message}", subject.context.trim_end());
                }
            }
            (Some(dir), Some(subject)) => {
                (message, read_events) = lead::build_message(dir, subject, !is_resumed, &message)?;
            }
            _ => {}
        }
        let user_msg = Message::new(MessageRole::User, MessageContent::Text(message));
        let mut session = dev_state_mut(&mut config.conversation.write())
            .pilot_session
            .take()
            .unwrap_or_default();
        session.push_message(user_msg);
        let max_rounds_before_nudge = config
            .settings
            .harness
            .read()
            .max_rounds_before_nudge_for(role);
        let mut result = run_subagent_session_inner(
            config,
            role,
            &mut session,
            max_rounds_before_nudge,
            Some(abort_signal.clone()),
        )
        .await;
        if let Ok((text, _, _, _, _, _)) = &result {
            if !text.is_empty() {
                session.push_message(Message::new(
                    MessageRole::Assistant,
                    MessageContent::Text(text.clone()),
                ));
            }
            let interrupted =
                compress_after_code_turn(config, role, &mut session, Some(abort_signal.clone()))
                    .await;
            if interrupted {
                result = Err(anyhow::anyhow!("pilot `{pilot}` interrupted (CTRL+C)"));
            }
        }
        if result.is_err() && abort_signal.aborted_ctrlc() {
            note_interruption(session.messages_mut());
        }
        dev_state_mut(&mut config.conversation.write()).pilot_session = Some(session);
        if let (Some(dir), Some(session)) = (
            harness_dir.as_ref(),
            dev_state(&config.conversation.read())
                .pilot_session
                .as_ref(),
        ) && !phase_name.is_empty()
        {
            match subject {
                Some(subject) if subject.kind == lead::SubjectKind::Review => {
                    if let Err(err) = lead::save_review_session(dir, &subject.id, session) {
                        say!(Warning, "_reviewer will forget this turn: {err:#}");
                    }
                }
                Some(subject) => {
                    if let Err(err) = lead::save_session(dir, &subject.id, session, read_events) {
                        say!(Warning, "_lead will forget this turn: {err:#}");
                    }
                }
                None => {
                    let _ = save_pilot_session(dir, phase_name, session);
                }
            }
        }
        result
    };
    if result.is_err() && abort_signal.aborted_ctrlc() {
        crate::harness::logs::activity::log_event(
            &config.settings.harness,
            role,
            "interrupted",
            "",
            "CTRL+C",
            "",
            0,
            0,
            0,
            0.0,
        );
        crate::utils::ui::start_line();
        return Ok(None);
    } else {
        crate::harness::logs::activity::log_event(
            &config.settings.harness,
            role,
            "pilot_end",
            "",
            &format!("pilot {pilot} ended"),
            "",
            0,
            0,
            0,
            0.0,
        );
    }
    let (text, ..) = result?;
    // The design session may have moved to another phase: the prompt shows its pilot. After
    // `finish_backlog` it stays `_planner` until the build takes the plan. The build manages
    // its own pilot (`_lead` / `_reviewer`).
    if crate::harness::flow::lane::current() == crate::harness::flow::lane::Lane::Design
        && let Ok(dir) = project_harness_dir()
        && let Ok(phase) = crate::harness::board::state::current_phase(&dir)
        && let Some(pilot) = pilot_after_phase_sync(phase)
    {
        crate::harness::set_dev_pilot(config, pilot);
    }
    // Streamed text has already been displayed.
    if !text.is_empty() && !config.settings.run.read().stream {
        show!("{text}");
    }
    let (total_in, total_cached, total_out, total_cost) = {
        let cfg = config.conversation.read();
        let u = dev_state(&cfg).usage_snapshot();
        (u.input_tokens, u.cached_tokens, u.output_tokens, u.cost_usd)
    };
    if !crate::utils::ui::is_tui()
        && let Ok((col, _)) = cursor::position()
        && col != 0
    {
        show!();
    }
    show!(
        "{}",
        dimmed_text(&format!(
            "(total cumulative usage: in={total_in} cached={total_cached} out={total_out} cost=${total_cost:.6})"
        ))
    );
    Ok(Some(text))
}

/// Starts the build in the background, where it builds and reviews the deliverables one
/// after the other while the user talks to the design. `route` is what the lead chose for
/// the task, or the acceptance, in progress: it goes there first.
pub fn start_build(config: &AppContext, route: Option<Route>) -> Result<()> {
    let _handoff = handoff_lock();
    let started = crate::harness::flow::build::start(
        config,
        move |build, signal| async move {
            build_lane(&build, signal, route).await;
        },
        on_build_lane_exit,
    )?;
    match started {
        true => {
            clear_pending_build_wake();
            set_exec_finished(false);
            say!(
                Next,
                "The build runs in the background: its steps show here, `:answer` answers its \
                 questions, and `:stop` stops it."
            );
            Ok(())
        }
        false => {
            say!(Dim, "The build runs already.");
            Ok(())
        }
    }
}

enum FinishOutcome {
    MoreWork,
    Waiting,
    Done,
}

/// The build, until each deliverable is reviewed, the user stops it, or it fails. When the
/// user stops a task, they say how the lead goes on, and it goes on from there.
async fn build_lane(config: &AppContext, abort_signal: AbortSignal, mut route: Option<Route>) {
    use crate::harness::flow::build::{step, take_stopped_on};
    loop {
        let result = run_deliverables(config, abort_signal.clone(), route.take()).await;
        crate::harness::record_repo_state();
        match result {
            Ok(true) => {
                // Recheck atomically under `handoff_lock` so a concurrent Plan start cannot
                // slip past `run_deliverables` into `finish_feature`.
                let wait_for_plan = {
                    let _handoff = handoff_lock();
                    if let Ok(dir) = project_harness_dir() {
                        if next_deliverable(&dir).ok().flatten().is_some() {
                            None
                        } else if crate::harness::flow::plan::is_running()
                            || has_pending_plan_deliverables(&dir).unwrap_or(false)
                        {
                            *pending_build_wake_lock() = Some(config.clone());
                            Some(true)
                        } else {
                            Some(false)
                        }
                    } else {
                        Some(false)
                    }
                };
                match wait_for_plan {
                    None => continue,
                    Some(true) => return,
                    Some(false) => {}
                }
                // All deliverables are closed and Plan has no pending drafting/stale work.
                match finish_feature(config, &abort_signal).await {
                    Ok(FinishOutcome::MoreWork) => {
                        set_exec_finished(false);
                        continue;
                    }
                    Ok(FinishOutcome::Waiting) => {
                        set_exec_finished(false);
                        return;
                    }
                    Ok(FinishOutcome::Done) => {
                        set_exec_finished(true);
                        return;
                    }
                    Err(_) if is_aborted(&abort_signal) => {
                        clear_pending_build_wake();
                        set_exec_finished(false);
                        return step("stopped — `:resume` goes on");
                    }
                    Err(err) => {
                        clear_pending_build_wake();
                        set_exec_finished(false);
                        return step(&format!("failed: {err:#} — `:resume` tries again"));
                    }
                }
            }
            Err(_) if is_aborted(&abort_signal) => {
                clear_pending_build_wake();
                set_exec_finished(false);
                return step("stopped — `:resume` goes on");
            }
            Err(err) => {
                clear_pending_build_wake();
                set_exec_finished(false);
                return step(&format!("failed: {err:#} — `:resume` tries again"));
            }
            Ok(false) => {
                let Some(id) = take_stopped_on() else {
                    let _handoff = handoff_lock();
                    let dir = project_harness_dir().ok();
                    let ready_now = dir
                        .as_deref()
                        .and_then(|d| next_deliverable(d).ok().flatten())
                        .is_some();
                    if ready_now {
                        continue;
                    }
                    let waiting_for_plan = crate::harness::flow::plan::is_running()
                        || dir
                            .as_deref()
                            .and_then(|d| has_pending_plan_deliverables(d).ok())
                            .unwrap_or(false);
                    if waiting_for_plan {
                        *pending_build_wake_lock() = Some(config.clone());
                        return;
                    }
                    return step("waits — `:resume` goes on");
                };
                match ask_lead_how(config, &abort_signal, &id).await {
                    Ok(Some(chosen)) => route = Some(chosen),
                    // The lead chose no one: it goes on as it was.
                    Ok(None) => {}
                    Err(_) => {
                        clear_pending_build_wake();
                        return step(&format!("stopped on {id} — `:resume` goes on"));
                    }
                }
            }
        }
    }
}

/// Starts the Plan lane (`_auditor` -> `_planner`) in the background on a locked
/// increment, leaving the Design lane on `_specifier` so the user can keep refining specs.
///
/// When `fresh` is true, locks `specs.yaml` (snapshotting a new increment if changed) and
/// resets the target phase (`"audit"` or `"plan"`). When `fresh` is false, resumes an
/// existing unplanned increment from `start_phase` without wiping its pilot session.
pub fn start_plan(config: &AppContext, start_phase: &str, fresh: bool) -> Result<bool> {
    let _handoff = handoff_lock();
    if crate::harness::flow::plan::is_running() {
        let inc = crate::harness::flow::plan::active_increment().unwrap_or_default();
        let on = match inc.is_empty() {
            true => String::new(),
            false => format!(" on {inc}"),
        };
        say!(
            Paused,
            "The plan lane is already running{on} — wait for it to finish, press `Alt+A` / \
             `:answer` for its questions, or `:stop plan` to stop it."
        );
        return Ok(false);
    }
    let dir = project_harness_dir()?;
    if read_specs(&dir)?.is_empty() {
        say!(
            Failed,
            "Cannot start plan lane — `specs.yaml` has no objective yet."
        );
        return Ok(false);
    }
    if fresh {
        crate::harness::board::state::update_state_typed(
            &dir,
            "specs.yaml",
            &[("status", "LOCKED")],
        )?;
        if let Some(increment) = crate::harness::board::increments::current(&dir)?
            && increment.planned
        {
            crate::harness::board::state::update_state_typed(
                &dir,
                "specs.yaml",
                &[("status", "DRAFT")],
            )?;
            say!(
                Paused,
                "The specs are those of {}, which is planned: change them first.",
                increment.id
            );
            return Ok(false);
        }
        crate::harness::prepare_plan_phase(&dir, start_phase)?;
    }
    let increment_id = crate::harness::board::increments::current(&dir)?.map(|v| v.id);
    if let Some(increment) = increment_id.as_deref() {
        crate::harness::board::increments::ensure_increment_architecture(&dir, increment)?;
    }
    crate::harness::flow::routing::reset_design_prompt_state();
    crate::harness::set_dev_pilot(config, "_specifier");
    let phase_owned = start_phase.to_string();
    let started = crate::harness::flow::plan::start(
        config,
        increment_id.clone(),
        move |plan, signal| async move {
            plan_lane(&plan, signal, phase_owned, fresh).await;
        },
        on_plan_lane_exit,
    )?;
    if started {
        let label = increment_id.as_deref().unwrap_or("current increment");
        say!(
            Next,
            "Increment {label} sent to the Plan lane ({start_phase}). You can keep working with \
             _specifier here — `Alt+2` to watch Plan, `Alt+A` / `:answer` for its questions, \
             `:stop plan` to stop."
        );
    }
    Ok(started)
}

/// Resumes an interrupted Plan lane (`Phase2Audit` or `Phase3Plan`) in the background,
/// such as after restarting PenPen.
pub fn resume_plan_if_needed(config: &AppContext) -> Result<bool> {
    if crate::harness::flow::plan::is_running() {
        return Ok(false);
    }
    let dir = project_harness_dir()?;
    let locked = crate::harness::board::state::spec_state(&dir)?.status
        == Some(crate::harness::board::state::Status::Locked);
    let unplanned = crate::harness::board::increments::current(&dir)?.is_some_and(|v| !v.planned);
    if !locked || !unplanned {
        return Ok(false);
    }
    let gate_passed = crate::harness::board::state::audit_state(&dir)?
        .gate
        .is_some_and(crate::harness::board::state::Gate::is_passed);
    let target = if gate_passed { "plan" } else { "audit" };
    start_plan(config, target, false)
}

/// Runs Phase 2 (Audit) and/or Phase 3 (Plan) in the background `Lane::Plan` thread.
async fn plan_lane(config: &AppContext, abort_signal: AbortSignal, mut phase: String, fresh: bool) {
    use crate::harness::board::state::{Gate, Status, audit_state, simple_state};
    use crate::harness::flow::plan::step;

    let dir = match project_harness_dir() {
        Ok(dir) => dir,
        Err(err) => return step(&format!("failed: {err:#}")),
    };
    let increment_id = crate::harness::board::increments::current(&dir)
        .ok()
        .flatten()
        .map(|v| v.id)
        .unwrap_or_default();
    about(&increment_id);
    if let Err(err) = log_new_increment(config) {
        step(&format!("warning: {err:#}"));
    }

    if phase == "audit" {
        if !run_plan_audit(config, &dir, &increment_id, &abort_signal, fresh).await {
            about("");
            return;
        }
        // Audit finished with a verdict: check whether the gate is already passed or ask the user.
        let gate_passed = audit_state(&dir)
            .ok()
            .and_then(|a| a.gate)
            .is_some_and(Gate::is_passed);
        if !gate_passed {
            let verdict = audit_state(&dir)
                .ok()
                .and_then(|a| a.verdict)
                .unwrap_or(Verdict::Pending);
            let question = match verdict {
                Verdict::Go => format!(
                    "Audit verdict ({increment_id}): GO. Approve it and move to Phase 3 (Plan)?"
                ),
                _ => format!(
                    "Audit verdict ({increment_id}): BLOCKED. Move to Phase 3 (Plan) anyway?"
                ),
            };
            let Some(_turn) = crate::harness::flow::build::turn_async(&question).await else {
                about("");
                return step("stopped — `:resume plan` goes on");
            };
            match ask_gate(&config.settings, &dir, Phase::Phase2Audit, &question).await {
                Ok(Answer::GoOn | Answer::SkipAudit) => {
                    if let Err(err) = crate::harness::board::state::update_state_typed(
                        &dir,
                        "audit.md",
                        &[("gate", "APPROVED")],
                    ) {
                        about("");
                        return step(&format!("failed: {err:#}"));
                    }
                    let _ = crate::harness::flow::routing::purge_phase_ram(config, "audit");
                    if let Err(err) = crate::harness::prepare_plan_phase(&dir, "plan") {
                        about("");
                        return step(&format!("failed: {err:#}"));
                    }
                    phase = "plan".to_string();
                }
                Ok(Answer::NotYet) => {
                    about("");
                    if is_aborted(&abort_signal) {
                        return step("stopped — `:resume plan` goes on");
                    }
                    return step("audit paused — `:resume plan` or `:plan skip-audit` to go on");
                }
                Err(err) => {
                    about("");
                    return step(&format!(
                        "audit gate failed: {err:#} — `:resume plan` tries again"
                    ));
                }
            }
        } else {
            phase = "plan".to_string();
        }
    }

    if phase == "plan" {
        let already_approved = simple_state(&dir, "backlog.yaml")
            .ok()
            .and_then(|s| s.status)
            == Some(Status::Approved);
        if !already_approved
            && !run_plan_planner(config, &dir, &increment_id, &abort_signal, fresh).await
        {
            about("");
            return;
        }
        if let Err(err) = begin_build(config) {
            step(&format!(
                "failed to start build: {err:#} — `:resume build` tries again"
            ));
        }
    }
    about("");
}

async fn run_plan_audit(
    config: &AppContext,
    dir: &Path,
    increment_id: &str,
    abort_signal: &AbortSignal,
    fresh: bool,
) -> bool {
    use crate::harness::board::state::audit_state;
    use crate::harness::flow::plan::step;

    if audit_state(dir)
        .ok()
        .and_then(|a| a.verdict)
        .is_some_and(|v| v != Verdict::Pending)
    {
        return true;
    }
    step(&format!("{increment_id}: auditing specs (_auditor)"));
    crate::harness::set_dev_pilot(config, "_auditor");
    let has_session = !fresh && load_pilot_session(dir, "audit").is_some();
    let mut message = match has_session {
        true => "Continue the audit from where you were.".to_string(),
        false => crate::harness::phase_kickoff("audit").to_string(),
    };
    loop {
        crate::harness::set_dev_pilot(config, "_auditor");
        let reply = run_pilot_turn(
            config,
            abort_signal.clone(),
            "_auditor",
            None,
            &message,
            false,
        )
        .await;
        crate::harness::record_repo_state();
        let reply = match reply {
            Ok(Some(text)) => text,
            Ok(None) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(_) if is_aborted(abort_signal) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(err) => {
                step(&format!(
                    "audit failed: {err:#} — `:resume plan` tries again"
                ));
                return false;
            }
        };
        if audit_state(dir)
            .ok()
            .and_then(|a| a.verdict)
            .is_some_and(|v| v != Verdict::Pending)
        {
            return true;
        }
        let Some(_turn) = crate::harness::flow::build::turn_async("_auditor asks").await else {
            step("stopped — `:resume plan` goes on");
            return false;
        };
        let question = format!(
            "_auditor asks ({increment_id}):\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, ""))
            .await
            .ok()
            .flatten();
        if is_aborted(abort_signal) {
            step("stopped — `:resume plan` goes on");
            return false;
        }
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            step("audit waits — `:resume plan` goes on");
            return false;
        };
        message = answer;
    }
}

async fn run_plan_planner(
    config: &AppContext,
    dir: &Path,
    increment_id: &str,
    abort_signal: &AbortSignal,
    fresh: bool,
) -> bool {
    use crate::harness::board::state::{Status, simple_state};
    use crate::harness::flow::plan::step;

    step(&format!("{increment_id}: planning deliverables (_planner)"));
    crate::harness::set_dev_pilot(config, "_planner");
    let has_session = !fresh && load_pilot_session(dir, "plan").is_some();
    let mut message = plan_kickoff_message(dir, has_session);
    loop {
        crate::harness::set_dev_pilot(config, "_planner");
        let reply = run_pilot_turn(
            config,
            abort_signal.clone(),
            "_planner",
            None,
            &message,
            false,
        )
        .await;
        crate::harness::record_repo_state();
        let reply = match reply {
            Ok(Some(text)) => text,
            Ok(None) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(_) if is_aborted(abort_signal) => {
                step("stopped — `:resume plan` goes on");
                return false;
            }
            Err(err) => {
                step(&format!(
                    "plan failed: {err:#} — `:resume plan` tries again"
                ));
                return false;
            }
        };
        if simple_state(dir, "backlog.yaml")
            .ok()
            .and_then(|s| s.status)
            == Some(Status::Approved)
        {
            return true;
        }
        let Some(_turn) = crate::harness::flow::build::turn_async("_planner asks").await else {
            step("stopped — `:resume plan` goes on");
            return false;
        };
        let question = format!(
            "_planner asks ({increment_id}):\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, ""))
            .await
            .ok()
            .flatten();
        if is_aborted(abort_signal) {
            step("stopped — `:resume plan` goes on");
            return false;
        }
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            step("plan waits — `:resume plan` goes on");
            return false;
        };
        message = answer;
    }
}

/// The plan is approved: ensures the build is running in the background (if not already
/// started by `release_deliverable`), and opens the locks for the next increment while
/// Design keeps its live `specs.yaml` untouched.
pub fn begin_build(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    let increment = crate::harness::board::increments::current(&dir)?
        .map(|v| v.id)
        .unwrap_or_default();
    // Only clear the planner's session — never wipe Build's attempts/tester or Design's specifier.
    crate::harness::flow::routing::purge_phase_ram(config, "plan")?;
    crate::harness::open_next_increment(&dir)?;
    if crate::harness::flow::lane::current() == crate::harness::flow::lane::Lane::Design {
        crate::harness::flow::routing::reset_design_prompt_state();
        crate::harness::set_dev_pilot(config, "_specifier");
        say!(
            Done,
            "The plan of {increment} is approved, and the build starts on it. The specs are yours \
             again, for the next increment."
        );
    } else {
        crate::harness::flow::plan::step(&format!("{increment} planned — build ready"));
    }
    let has_work = next_deliverable(&dir)?.is_some()
        || (!has_pending_plan_deliverables(&dir)? && all_deliverables_finished(&dir)?);
    if !has_work {
        return Ok(());
    }
    let _handoff = handoff_lock();
    if crate::harness::flow::build::is_running() {
        *pending_build_wake_lock() = Some(config.clone());
        return Ok(());
    }
    start_build(config, None)
}

/// What an approved plan left to build goes on in the background, such as after a restart.
pub fn resume_build_if_needed(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    if crate::harness::flow::build::is_running() || next_deliverable(&dir)?.is_none() {
        return Ok(());
    }
    start_build(config, None)
}

/// Each deliverable is reviewed: the final review of the branch, then the closing menu, as
/// questions of the build.
async fn finish_feature(config: &AppContext, abort_signal: &AbortSignal) -> Result<FinishOutcome> {
    let dir = project_harness_dir()?;
    if merges_each(config) {
        finish_deliverables(config)?;
    } else if effective_review_global(config) && current_review_verdict(&dir)? == Verdict::Pending {
        if !final_review(config, &dir, abort_signal).await? {
            crate::harness::flow::build::step("the final review waits — `:resume` goes on");
            clear_pending_build_wake();
            return Ok(FinishOutcome::Waiting);
        }
        if let Some(id) = correct_final_review(config, &dir).await? {
            say!(Next, "{id} corrects what the final review found");
            return Ok(FinishOutcome::MoreWork);
        }
    }
    let concurrent_work = {
        let _handoff = handoff_lock();
        if next_deliverable(&dir)?.is_some() {
            if dir.join("review.md").exists() {
                let _ = crate::harness::board::state::update_state_typed(
                    &dir,
                    "review.md",
                    &[("verdict", "PENDING")],
                );
            }
            Some(FinishOutcome::MoreWork)
        } else if crate::harness::flow::plan::is_running() || has_pending_plan_deliverables(&dir)? {
            *pending_build_wake_lock() = Some(config.clone());
            crate::harness::flow::build::step(
                "waiting for Plan to finish or release the next deliverable",
            );
            Some(FinishOutcome::Waiting)
        } else {
            None
        }
    };
    if let Some(outcome) = concurrent_work {
        return Ok(outcome);
    }
    close_pipeline_menu(config, abort_signal.clone()).await?;
    Ok(FinishOutcome::Done)
}

/// The final review of the whole branch, in the build: its questions wait for `:answer`.
/// Returns whether it gave its verdict.
async fn final_review(config: &AppContext, dir: &Path, abort_signal: &AbortSignal) -> Result<bool> {
    struct ClearFinalReviewInc;
    impl Drop for ClearFinalReviewInc {
        fn drop(&mut self) {
            crate::harness::flow::build::set_final_review_increment(None);
        }
    }
    let pinned = crate::harness::board::increments::last_planned(dir)?.map(|v| v.id);
    crate::harness::flow::build::set_final_review_increment(pinned);
    let _clear_pinned = ClearFinalReviewInc;

    crate::harness::ensure_blackboard_file(dir, "review.md")?;
    crate::harness::board::state::update_state_typed(dir, "review.md", &[("verdict", "PENDING")])?;
    crate::harness::board::state::set_tester_ran_tests(dir, false)?;
    crate::harness::set_dev_pilot(config, "_reviewer");
    about("");
    note(config, "final_review_start", "");
    say!(Next, "_reviewer reviews the whole branch");
    let mut message = crate::harness::phase_kickoff("review").to_string();
    if crate::harness::board::increments::current(dir)?.is_some_and(|v| !v.planned) {
        message += " A newer increment is being designed meanwhile: review what was built.";
    }
    loop {
        crate::harness::set_dev_pilot(config, "_reviewer");
        let signal = abort_signal.clone();
        let reply = run_pilot_turn(config, signal, "_reviewer", None, &message, false).await?;
        let Some(reply) = reply else {
            bail!("interrupted (CTRL+C)");
        };
        if current_review_verdict(dir)? != Verdict::Pending {
            return Ok(true);
        }
        let question = format!(
            "_reviewer asks, in the final review:\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, "")).await?;
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            return Ok(false);
        };
        message = answer;
    }
}

/// Each deliverable is finished. With `merge_after: deliverable`, each one was merged too,
/// so there is no final review.
fn finish_deliverables(config: &AppContext) -> Result<()> {
    if merges_each(config) {
        let detail = if config.settings.harness.read().review_deliverables {
            "each deliverable was reviewed and merged"
        } else {
            "each deliverable was built and merged without review"
        };
        note(config, "feature_merged", detail);
    }
    crate::harness::flow::routing::set_next_prompted(false);
    Ok(())
}

/// The user stopped the work on `id`: what they say goes to the lead, who chooses who goes
/// on. An error when they say nothing: the build stays stopped.
async fn ask_lead_how(
    config: &AppContext,
    abort_signal: &AbortSignal,
    id: &str,
) -> Result<Option<Route>> {
    let question = format!("How should _lead go on with {id}? (empty: stay stopped)");
    let answer = spawn_blocking(move || edit_text(&question, "")).await?;
    let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
        bail!("stopped");
    };
    let dir = project_harness_dir()?;
    lead::tell(
        &dir,
        id,
        &format!("The user says how to go on:\n\n{answer}"),
    );
    let subject = lead::current_subject(&dir)?;
    let message =
        format!("{answer}\n\nChoose who goes on with `route_task`, from what the user says.");
    let signal = abort_signal.clone();
    run_pilot_turn(config, signal, "_lead", subject.as_ref(), &message, false).await?;
    Ok(lead::take_route())
}

/// The lock of an increment, once, with the deliverables it made stale.
fn stale_deliverables_notice(dir: &std::path::Path) -> Option<String> {
    let runs = run::load_deliverable_runs(dir).ok()?;
    let stale: Vec<&str> = runs
        .iter()
        .filter(|(_, v)| v.status == DeliverableStatus::Stale)
        .map(|(id, _)| id.as_str())
        .collect();
    if stale.is_empty() {
        return None;
    }
    Some(format!(
        "Priority: these deliverables are currently `stale` and must be handled first \
         (replan each with `update_deliverable` -> `dispatch_backlogger` -> \
         `release_deliverable`, or supersede it immediately with `remove_deliverable` \
         before adding any replacement): {}.",
        stale.join(", ")
    ))
}

fn plan_kickoff_message(dir: &std::path::Path, resume: bool) -> String {
    let mut message = match resume {
        true => "Continue planning from where you were.".to_string(),
        false => crate::harness::phase_kickoff("plan").to_string(),
    };
    if let Some(notice) = stale_deliverables_notice(dir) {
        message.push_str("\n\n");
        message.push_str(&notice);
    }
    message
}

fn log_new_increment(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    let Some(increment) = crate::harness::board::increments::take_unlogged(&dir)? else {
        return Ok(());
    };
    let runs = run::load_deliverable_runs(&dir)?;
    let stale: Vec<&str> = runs
        .iter()
        .filter(|(_, v)| v.status == DeliverableStatus::Stale)
        .map(|(id, _)| id.as_str())
        .collect();
    let mut detail = increment.describe();
    if !stale.is_empty() {
        detail += &format!(" Stale: {}.", stale.join(", "));
    }
    note(config, "increment_locked", &detail);
    Ok(())
}

/// A step of the harness, in `logs.csv`, about the subject set last.
fn note(config: &AppContext, event: &str, detail: &str) {
    crate::harness::logs::activity::harness_event(&config.settings.harness, event, detail);
}

/// What the rows logged from now on are about, such as `D-2/T-5`.
fn about(subject: &str) {
    crate::harness::logs::activity::set_subject(subject);
}

/// Returns whether all the deliverables are finished. `route` is what the lead chose for
/// the task, or the acceptance, in progress: it goes there first.
pub async fn run_deliverables(
    config: &AppContext,
    abort_signal: AbortSignal,
    mut route: Option<Route>,
) -> Result<bool> {
    crate::harness::set_dev_pilot(config, "_lead");
    let dir = project_harness_dir()?;
    while let Some(deliverable) = next_deliverable(&dir)? {
        let id = &deliverable.id;
        about(id);
        say!(Next, "deliverable {id}: {}", deliverable.title);
        loop {
            let run = run::deliverable_run(&dir, id)?;
            let goes_on = match run.status {
                // `next_deliverable` never gives one, as the planner plans it again.
                DeliverableStatus::Drafting | DeliverableStatus::Stale => return Ok(false),
                DeliverableStatus::Planned => {
                    let base = head_commit();
                    if !run::try_start_deliverable(&dir, id, &base)? {
                        break;
                    }
                    let covers = deliverable.covers.join(" ");
                    note(
                        config,
                        "deliverable_start",
                        &format!("covers {covers}, base {base}"),
                    );
                    // What the build changed after the plan: the outliner checks it.
                    let changed = crate::harness::agents::outline::changed_between(
                        &deliverable.planned_at,
                        &base,
                    );
                    if !changed.is_empty() {
                        run::set_changed_since_plan(&dir, id, &changed)?;
                        note(config, "changed_since_plan", &changed.join(" "));
                        say!(
                            Warning,
                            "{id}: {} file(s) changed since its plan, which _outliner checks",
                            changed.len()
                        );
                    }
                    true
                }
                DeliverableStatus::Building => {
                    correct_defects(config, &dir, id, &run, &abort_signal).await?
                        && build_deliverable(config, &dir, id, &mut route, &abort_signal).await?
                }
                DeliverableStatus::Built => {
                    if should_review_deliverable(config, &dir)? {
                        start_review(config, &dir, id).await?
                    } else {
                        run::finish_without_review(&dir, id)?;
                        note(config, "review_skipped", id);
                        if !config.settings.harness.read().review_deliverables {
                            say!(
                                Dim,
                                "{id} is built — `code.review_deliverables: false`: done, no deliverable review."
                            );
                        } else {
                            say!(
                                Dim,
                                "{id} is built — single deliverable: skipping per-deliverable review in favour of the global review."
                            );
                        }
                        true
                    }
                }
                DeliverableStatus::Reviewing => {
                    review_deliverable(config, &dir, id, &abort_signal).await?
                }
                DeliverableStatus::Reviewed | DeliverableStatus::Done
                    if !run.merged && merges_each(config) =>
                {
                    if !merge_reviewed(config, &dir, &deliverable).await? {
                        return Ok(false);
                    }
                    break;
                }
                DeliverableStatus::Reviewed | DeliverableStatus::Done => break,
                DeliverableStatus::Superseded => break,
            };
            if !goes_on {
                return Ok(false);
            }
        }
    }
    about("");
    let plan_active = crate::harness::flow::plan::is_running();
    let plan_pending = has_pending_plan_deliverables(&dir)?;
    if !plan_active && !plan_pending && all_deliverables_finished(&dir)? {
        note(config, "deliverables_finished", "");
        return Ok(true);
    }
    if plan_active || plan_pending {
        crate::harness::flow::build::step(
            "waiting for Plan to finish or release the next deliverable",
        );
        return Ok(false);
    }
    say!(Warning, "No task can start:");
    for (task, waits) in waiting_tasks(&dir)? {
        show!("  {task} waits for {}", waits.join(", "));
    }
    Ok(false)
}

/// With `merge_after: deliverable`.
fn merges_each(config: &AppContext) -> bool {
    config.settings.harness.read().merge_after == MergeAfter::Deliverable
}

/// Whether the global review of the whole branch runs after all deliverables finish.
fn effective_review_global(config: &AppContext) -> bool {
    config.settings.harness.read().effective_review_global()
}

/// Whether the audit of locked specs (Phase 2) runs before planning (Phase 3).
fn audit_mode(config: &AppContext) -> AuditMode {
    config.settings.harness.read().audit
}

/// Whether a built deliverable should go through a per-deliverable review.
/// Skipped when `review_deliverables: false`, OR when there is only a single deliverable in the
/// backlog (and Plan is no longer adding more) and the global review will run instead.
fn should_review_deliverable(config: &AppContext, dir: &Path) -> Result<bool> {
    let harness = config.settings.harness.read();
    if !harness.review_deliverables {
        return Ok(false);
    }
    let planning_more = crate::harness::flow::plan::is_running()
        || has_pending_plan_deliverables(dir)?
        || crate::harness::board::increments::current(dir)?.is_some_and(|inc| !inc.planned);
    Ok(
        !(!planning_more
            && harness.effective_review_global()
            && load_deliverables(dir)?.len() == 1),
    )
}

/// Merges what `penpen` has into the branch of the user, once the deliverable is finished
/// (`reviewed` or `done`). When the user declines, the next merge carries it. Returns whether
/// to go on: not after a conflict.
async fn merge_reviewed(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
) -> Result<bool> {
    let id = &deliverable.id;
    let parent = crate::harness::flow::close::parent_branch(dir)?;
    let state = run::deliverable_run(dir, id)?.status.as_str();
    // Merges into the user's branch are never auto-approved; when task commits were
    // auto-approved, ask before merging even if `ask_before` is not `merge`.
    let asks = config.settings.harness.read().ask_before == AskBefore::Merge
        || config.settings.auto_mode().auto_approves_commits();
    if asks {
        let question = format!("{id} is {state}. Merge it into `{parent}`?");
        let answer = spawn_blocking(move || confirm(&question, true)).await?;
        if answer != Some(true) {
            note(config, "user_decision", "merge later");
            say!(Next, "{id} is not merged: the next merge carries it.");
            return Ok(true);
        }
    }
    let history = config.settings.harness.read().history;
    crate::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    let _worktree = crate::harness::board::lock::WORKTREE.lock().await;
    match crate::harness::flow::close::integrate(dir, history, asks, true, None) {
        Ok(merged) => {
            note(
                config,
                "merged",
                &format!("{} into {parent}", merged.join(" ")),
            );
            mascot::say(
                Eye::Happy,
                OK,
                &format!("{} merged into `{parent}`.", merged.join(", ")),
            );
            Ok(true)
        }
        Err(err) => {
            note(config, "merge_failed", &format!("{err:#}"));
            say!(Warning, "{err:#}");
            say!(
                Paused,
                "{id} is {state}, not merged — `:resume` tries again."
            );
            Ok(false)
        }
    }
}

/// Starts the review of a built deliverable. Returns whether to go on.
async fn start_review(config: &AppContext, dir: &Path, id: &str) -> Result<bool> {
    run::start_review(dir, id)?;
    crate::harness::set_dev_pilot(config, "_reviewer");
    let round = run::deliverable_run(dir, id)?.rejections + 1;
    note(config, "review_start", &format!("round {round}"));
    // Each review has its own tests, and its own conversation.
    crate::harness::board::state::set_tester_ran_tests(dir, false)?;
    lead::forget_review(dir, id);
    Ok(true)
}

/// What the reviewer is given about the deliverable under review.
fn review_subject(dir: &Path, id: &str) -> Result<lead::Subject> {
    let deliverables = load_deliverables(dir)?;
    let Some(deliverable) = deliverables.iter().find(|d| d.id == id).cloned() else {
        bail!("Deliverable `{id}` is no longer in `backlog.yaml`");
    };
    let objectives = crate::harness::board::increments::specs_for(dir, &deliverable.increment)?;
    let objectives = objectives.objectives;
    let run = run::deliverable_run(dir, id)?;
    let mut subject = lead::Subject::review(&deliverable, &load_backlog(dir)?, &objectives, &run);
    subject.context += &describe_removals(dir, &deliverable, &deliverables)?;
    Ok(subject)
}

/// What a deliverable that removes objectives takes out: the objective as it was, and the
/// commits of the deliverable that built it, which stay as they are.
fn describe_removals(
    dir: &Path,
    deliverable: &Deliverable,
    deliverables: &[Deliverable],
) -> Result<String> {
    let mut text = String::new();
    for objective in &deliverable.removes {
        let built = deliverables
            .iter()
            .find(|d| d.id != deliverable.id && d.covers.contains(objective));
        let Some(built) = built else {
            continue;
        };
        let specs = crate::harness::board::increments::specs_for(dir, &built.increment)?;
        let found = specs.objectives.iter().find(|v| v.id == *objective);
        let what = found.map_or(String::new(), |v| {
            format!(": given {}, when {}, then {}", v.given, v.when, v.then)
        });
        let built_run = run::deliverable_run(dir, &built.id)?;
        text += &format!(
            "\n## It removes {objective}\n\n{objective} was{what}. {} built it, in commits `{}` \
             to `{}`. Check that what they added for it is gone, and that nothing else \
             depended on it.\n",
            built.id, built_run.base, built_run.head
        );
    }
    Ok(text)
}

/// A turn of `_reviewer` on the deliverable. Returns whether to go on: not while it waits
/// for an answer of the user.
async fn review_deliverable(
    config: &AppContext,
    dir: &Path,
    id: &str,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    let subject = review_subject(dir, id)?;
    say!(Next, "_reviewer reviews {id}");
    let message = format!(
        "Review the deliverable {id}, from the context above. Have the tester run one \
         end-to-end scenario per objective against the real deliverable. \
         Sort each finding with one test: can it be \
         stated against one of its objectives? Then it is a defect. Otherwise it is a spec gap, \
         for the specifier, and it does not block {id}. Write your review with \
         `write_review`, then give the verdict with `finish_review`: `APPROVED`, or \
         `CHANGES_REQUESTED` with the `defects`, and the `spec_gaps` either way."
    );
    let reviewed = run_reviewer_turn(config, dir, &subject, &message, abort_signal).await?;
    Ok(reviewed)
}

/// Returns whether the deliverable left its review: approved, or reopened.
async fn run_reviewer_turn(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
    message: &str,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    let id = &subject.id;
    let mut message = message.to_string();
    loop {
        crate::harness::set_dev_pilot(config, "_reviewer");
        let signal = abort_signal.clone();
        let reply =
            run_pilot_turn(config, signal, "_reviewer", Some(subject), &message, false).await;
        crate::harness::set_dev_pilot(config, "_lead");
        let Some(reply) = reply? else {
            bail!("interrupted (CTRL+C)");
        };
        let is_waiting = run::deliverable_run(dir, id)?.status == DeliverableStatus::Reviewing;
        if !is_waiting
            || crate::harness::flow::lane::current() != crate::harness::flow::lane::Lane::Build
        {
            break;
        }
        // In the background, its question waits for `:answer`.
        note(
            config,
            "review_waiting",
            "no verdict: the reviewer asks the user",
        );
        let question = format!(
            "_reviewer asks, on {id}:\n\n{}\n\nYour answer:",
            reply.trim()
        );
        let answer = spawn_blocking(move || edit_text(&question, "")).await?;
        let Some(answer) = answer.filter(|v| !v.trim().is_empty()) else {
            break;
        };
        message = answer;
    }
    match run::deliverable_run(dir, id)?.status {
        DeliverableStatus::Reviewing => {
            note(
                config,
                "review_waiting",
                "no verdict: the reviewer waits for the user",
            );
            say!(Paused, "_reviewer waits for you on {id}: type your answer.");
            Ok(false)
        }
        DeliverableStatus::Reviewed => {
            note(config, "review_approved", "");
            mascot::say(Eye::Happy, OK, &format!("deliverable {id} reviewed."));
            Ok(true)
        }
        _ => {
            let run = run::deliverable_run(dir, id)?;
            let detail = format!("rejection {}: {}", run.rejections, run.defects.join(" | "));
            note(config, "review_changes", &detail);
            say!(Next, "the review of {id} asks for changes.");
            Ok(true)
        }
    }
}

/// After a review that asked for changes, the backlogger writes corrective tasks, which the
/// user accepts. After `review_rounds` such reviews, the user decides. Returns whether to
/// go on.
async fn correct_defects(
    config: &AppContext,
    dir: &Path,
    id: &str,
    run: &run::DeliverableRun,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    if run.defects.is_empty() {
        return Ok(true);
    }
    let defects = run
        .defects
        .iter()
        .map(|v| format!("- {v}"))
        .collect::<Vec<_>>()
        .join("\n");
    let review_rounds = config.settings.harness_limits().review_rounds;
    if run.rejections >= review_rounds {
        let Some(_turn) =
            crate::harness::flow::build::turn_async(&format!("{id}: the reviews ask for changes"))
                .await
        else {
            return Ok(false);
        };
        note(
            config,
            "limit_reached",
            &format!("review_rounds {review_rounds}"),
        );
        show!("{defects}");
        let title = format!(
            "{} reviews of {id} asked for changes. What do you want to do?",
            run.rejections
        );
        let review = crate::harness::board::folders::review_file(id);
        let options = vec![
            format!("{COMMENT} Have corrective tasks written once more"),
            format!("{OK} Accept the deliverable as it is"),
            format!("{PAUSED} Stop here"),
            read_label(&review),
        ];
        let picked = loop {
            let (title, options) = (title.clone(), options.clone());
            match spawn_blocking(move || select_menu(&title, options)).await? {
                Some(3) => open_document(&config.settings, dir, &review).await,
                picked => break picked,
            }
        };
        let choice = match picked {
            Some(0) => "corrective tasks once more",
            Some(1) => "accept as it is",
            _ => "stop",
        };
        note(config, "user_decision", choice);
        match picked {
            Some(0) => {}
            Some(1) => {
                run::accept_after_review(dir, id)?;
                mascot::say(Eye::Happy, OK, &format!("deliverable {id} accepted."));
                return Ok(true);
            }
            _ => {
                crate::harness::flow::build::stopped_on(id);
                say!(Paused, "stopped on {id} — `:resume` goes on.");
                return Ok(false);
            }
        }
    }
    say!(Next, "_backlogger writes corrective tasks for {id}");
    let question = format!(
        "The review of {id} found these defects, each against one of its objectives:\n\n\
         {defects}\n\nAdd to {id} the corrective tasks that fix them, each with a success \
         command that fails until it is fixed. The review that found them is in its folder, \
         and the code of {id} is already there: change only what the defects need."
    );
    let args = json!({"deliverable": id, "question": question});
    let count = |dir: &Path| -> Result<usize> {
        Ok(load_backlog(dir)?
            .iter()
            .filter(|t| t.deliverable == id)
            .count())
    };
    let before = count(dir)?;
    ask_agent(config, "dispatch_backlogger", &args, abort_signal).await?;
    let added = count(dir)?.saturating_sub(before);
    note(config, "corrective_tasks", &format!("{added} added"));
    run::clear_defects(dir, id)?;
    lead::tell(
        dir,
        id,
        &format!("The review asked for changes:\n\n{defects}"),
    );
    // Its summary is written again, with the corrective tasks.
    let summary = dir.join(execution_file(id));
    if summary.exists() {
        std::fs::remove_file(&summary)?;
    }
    Ok(true)
}

/// Its tasks, then its acceptance command, until it passes or the user decides. Returns
/// whether it is finished.
async fn build_deliverable(
    config: &AppContext,
    dir: &Path,
    id: &str,
    route: &mut Option<Route>,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    loop {
        if !run_tasks(config, abort_signal.clone(), route, Some(id)).await? {
            return Ok(false);
        }
        let deliverables = load_deliverables(dir)?;
        let Some(deliverable) = deliverables.into_iter().find(|d| d.id == id) else {
            bail!("Deliverable `{id}` is no longer in `backlog.yaml`");
        };
        let subject = lead::Subject::acceptance(&deliverable, &load_backlog(dir)?);
        if let Some(route) = route.take() {
            // The user stopped it, then told the lead how to go on.
            if attempts::failure_count(id) == 0 {
                attempts::record_failure(id, "The user stopped the work, then resumed it.");
            }
            let failures = attempts::failure_count(id);
            match settle_acceptance(config, dir, &subject, failures, Some(route), abort_signal)
                .await?
            {
                Acceptance::Again => continue,
                Acceptance::Finished => return Ok(true),
                Acceptance::Stopped => return Ok(false),
            }
        }
        let project = std::env::current_dir()?;
        let signal = Some(abort_signal.clone());
        about(id);
        let result = {
            let _worktree = crate::harness::board::lock::WORKTREE.lock().await;
            run_acceptance_command(&config.settings, &project, &deliverable, signal).await?
        };
        let command = deliverable.acceptance_command();
        let exit = result["exit_code"].to_string();
        note(
            config,
            "acceptance_run",
            &format!("`{command}` exit {exit}"),
        );
        if result["exit_code"] == 0 {
            summarize_deliverable(config, dir, &subject, false, abort_signal).await?;
            finish_deliverable(dir, id, false)?;
            note(
                config,
                "deliverable_built",
                &format!("head {}", head_commit()),
            );
            mascot::say(Eye::Happy, OK, &format!("deliverable {id} built."));
            return Ok(true);
        }
        let max_chars = config.settings.tools.read().max_tool_output_chars;
        let output = result["output"].as_str().unwrap_or_default();
        let output = truncate_tool_output_with(output.trim().to_string(), max_chars);
        let failure = format!("The acceptance command `{command}` fails:\n\n{output}");
        let failures = attempts::record_failure(id, &failure);
        note(config, "acceptance_failed", &format!("attempt {failures}"));
        lead::tell(dir, id, &failure);
        say!(
            Failed,
            "deliverable {id} failed its acceptance (attempt {failures})."
        );
        match settle_acceptance(config, dir, &subject, failures, None, abort_signal).await? {
            Acceptance::Again => continue,
            Acceptance::Finished => return Ok(true),
            Acceptance::Stopped => return Ok(false),
        }
    }
}

/// What comes after a failed acceptance.
enum Acceptance {
    /// Its new tasks, if any, then its acceptance command again.
    Again,
    Finished,
    Stopped,
}

/// The lead chooses who goes on, until it asks for a new try or the user decides. A
/// helper answers once per failure: the lead then chooses again, with what it found.
async fn settle_acceptance(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
    failures: usize,
    mut route: Option<Route>,
    abort_signal: &AbortSignal,
) -> Result<Acceptance> {
    let mut consulted = vec![];
    loop {
        let chosen = match route.take() {
            Some(route) => route,
            None => choose_route(config, subject, failures, abort_signal).await?,
        };
        let is_repeated = consulted.contains(&chosen.next);
        let next = match chosen.next {
            lead::Next::Explorer | lead::Next::Fixer if is_repeated => {
                note(config, "helper_repeated", chosen.next.as_str());
                say!(
                    Warning,
                    "{} already answered: the user decides.",
                    chosen.next.as_str()
                );
                Next::AskUser
            }
            helper @ (lead::Next::Explorer | lead::Next::Fixer) => {
                consulted.push(helper);
                follow_route(config, dir, subject, failures, chosen, abort_signal).await?;
                continue;
            }
            _ => follow_route(config, dir, subject, failures, chosen, abort_signal).await?,
        };
        match next {
            Next::Retry => return Ok(Acceptance::Again),
            Next::AskUser => match ask_user_acceptance(config, dir, subject).await? {
                Next::Retry => return Ok(Acceptance::Again),
                Next::Accept => {
                    summarize_deliverable(config, dir, subject, true, abort_signal).await?;
                    finish_deliverable(dir, &subject.id, true)?;
                    note(
                        config,
                        "deliverable_built",
                        "accepted by the user, without its check",
                    );
                    mascot::say(
                        Eye::Happy,
                        OK,
                        &format!("deliverable {} accepted.", subject.id),
                    );
                    return Ok(Acceptance::Finished);
                }
                Next::AskUser => continue,
                Next::Stop => return Ok(Acceptance::Stopped),
            },
            Next::Accept => unreachable!("only the user accepts"),
            Next::Stop => return Ok(Acceptance::Stopped),
        }
    }
}

/// Built, or accepted by the user: its review comes next.
fn finish_deliverable(dir: &Path, id: &str, accepted: bool) -> Result<()> {
    run::finish_deliverable(dir, id, accepted, &head_commit())?;
    attempts::forget_task(id);
    Ok(())
}

/// Returns whether all the tasks, of `deliverable` when given, are closed. `route` is what
/// the lead chose for the first one, which then goes there before it goes to the developer.
pub async fn run_tasks(
    config: &AppContext,
    abort_signal: AbortSignal,
    route: &mut Option<Route>,
    deliverable: Option<&str>,
) -> Result<bool> {
    crate::harness::set_dev_pilot(config, "_lead");
    let dir = project_harness_dir()?;
    let mut current_task: Option<String> = None;
    while let Some(task) = next_task_in(&dir, deliverable)? {
        if is_aborted(&abort_signal) {
            bail!("interrupted (CTRL+C)");
        }
        about(&format!("{}/{}", task.deliverable, task.id));
        say!(Next, "task {}: {}", task.id, task.title);
        attempts::use_limits(&config.settings.harness_limits());
        crate::harness::workspace::stamp::use_settings(&config.settings.harness.read());
        if current_task.as_deref() != Some(task.id.as_str()) {
            crate::harness::board::blackboard::clear_explorations(&dir);
            current_task = Some(task.id.clone());
        }
        let subject = lead::Subject::task(&task);
        if let Some(route) = route.take() {
            // Stopping forgot the attempts, and advice goes with one.
            if attempts::failure_count(&task.id) == 0 {
                attempts::record_failure(&task.id, "The user stopped the work, then resumed it.");
            }
            let failures = attempts::failure_count(&task.id);
            let next = follow_route(config, &dir, &subject, failures, route, &abort_signal).await?;
            if !settle(config, &dir, &task, next, &abort_signal).await? {
                return Ok(false);
            }
            continue;
        }
        let failures_before = attempts::failure_count(&task.id);
        let args = json!({"task_id": task.id});
        let reply = ask_agent(config, "dispatch_dev", &args, &abort_signal).await?;
        // With the outline it got meanwhile.
        let task = read_task(&dir, &task.id)?;
        if task.status() == TaskStatus::Done {
            // What was changed after the report.
            if !commit_task(config, &task, CommitType::Chore).await? {
                return Ok(false);
            }
            attempts::forget_task(&task.id);
            note(
                config,
                "task_done",
                &format!("{} attempt(s) failed before", failures_before),
            );
            mascot::say(Eye::Happy, OK, &format!("task {} done.", task.id));
            continue;
        }
        let is_new_failure = attempts::failure_count(&task.id) > failures_before;
        if !is_new_failure && let Some(gap) = attempts::scope_gap(&task.id) {
            note(config, "outline_gap", &gap);
            say!(Next, "the outline of {} misses something.", task.id);
            continue;
        }
        let unreported = format!("Nothing was reported with `report_task`. Last message:\n{reply}");
        if !is_new_failure {
            lead::tell(&dir, &task.id, &format!("_dev failed. {unreported}"));
        }
        let failures = attempts::close_attempt(&task.id, failures_before, &unreported);
        note(config, "task_failed", &format!("attempt {failures}"));
        say!(Failed, "task {} failed (attempt {failures}).", task.id);
        let subject = lead::Subject::task(&task);
        let route = choose_route(config, &subject, failures, &abort_signal).await?;
        let next = follow_route(config, &dir, &subject, failures, route, &abort_signal).await?;
        if !settle(config, &dir, &task, next, &abort_signal).await? {
            return Ok(false);
        }
    }
    let tasks = load_backlog(&dir)?;
    let mut in_scope = tasks
        .iter()
        .filter(|t| deliverable.is_none_or(|id| t.deliverable == id));
    if in_scope.all(|t| t.status().is_closed()) {
        return Ok(true);
    }
    say!(Warning, "No task can start:");
    for (task, waits) in waiting_tasks(&dir)? {
        show!("  {task} waits for {}", waits.join(", "));
    }
    Ok(false)
}

/// What to do with a task, or an acceptance, that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Retry,
    Accept,
    Stop,
    /// The lead chose the user: they decide in a menu.
    AskUser,
}

/// Returns whether to go on with the tasks.
#[async_recursion::async_recursion]
async fn settle(
    config: &AppContext,
    dir: &Path,
    task: &BacklogTask,
    next: Next,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    match next {
        Next::Retry => Ok(true),
        Next::AskUser => {
            let next = ask_user(config, dir, task, abort_signal).await?;
            settle(config, dir, task, next, abort_signal).await
        }
        Next::Accept => {
            if !commit_task(config, task, CommitType::Feat).await? {
                attempts::forget_task(&task.id);
                return Ok(false);
            }
            accept_task(dir, &task.id)?;
            attempts::forget_task(&task.id);
            note(config, "task_accepted", "by the user, without its check");
            mascot::say(Eye::Happy, OK, &format!("task {} accepted.", task.id));
            Ok(true)
        }
        Next::Stop => {
            note(config, "user_decision", "stop");
            crate::harness::flow::build::stopped_on(&task.id);
            let event = format!("The user stopped the work on {} for now.", task.id);
            lead::tell(dir, &task.id, &event);
            // `:resume` starts again from the first attempt.
            attempts::forget_task(&task.id);
            say!(
                Paused,
                "stopped on {} — `:answer` tells _lead how to go on, or `:resume` tries \
                 again",
                task.id
            );
            Ok(false)
        }
    }
}

/// The lead writes, for the review, what happened on the deliverable. It is still building:
/// `outcome` is how it ends.
async fn summarize_deliverable(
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
    let base = run::deliverable_run(dir, id)?.base;
    let commits = commits_since(&base);
    let max_chars = config.settings.tools.read().max_tool_output_chars;
    let request = lead::build_summary_request(dir, id, &commits, max_chars)?;
    say!(Next, "_lead sums up {id}");
    // Interrupted, it may still have written it.
    let signal = abort_signal.clone();
    run_pilot_turn(config, signal, "_lead", Some(subject), &request, false).await?;
    if dir.join(&file).exists() {
        note(config, "summary_written", &file);
        return Ok(());
    }
    note(config, "summary_plain", "the lead wrote none");
    say!(
        Warning,
        "_lead wrote no summary: `{file}` only has the facts."
    );
    let plain = lead::plain_summary(dir, id, accepted, &commits)?;
    crate::harness::agents::control::finish_execution(dir, &plain).map(|_| ())
}

/// The subjects of the commits after `base`, oldest first.
fn commits_since(base: &str) -> Vec<String> {
    if base.is_empty() {
        return vec![];
    }
    let range = format!("{base}..HEAD");
    match crate::utils::git(&["log", "--reverse", "--no-merges", "--format=%s", &range]) {
        Ok((true, out, _)) => out.lines().map(String::from).collect(),
        _ => vec![],
    }
}

/// Returns whether to go on: the user may want to check first.
async fn commit_task(
    config: &AppContext,
    task: &BacklogTask,
    commit_type: CommitType,
) -> Result<bool> {
    let ask_before = config.settings.harness.read().ask_before;
    let mode = config.settings.auto_mode();
    if ask_before != AskBefore::Merge && !mode.auto_approves_commits() {
        let dir = project_harness_dir()?;
        let scope = crate::harness::task_scope(&dir, task);
        let message = conventional_subject(commit_type, &scope, &task.title);
        let decision = ask_commit(&config.settings, &repo_root()?, &message, false).await?;
        if !matches!(decision, Decision::Commit { .. }) {
            say!(Paused, "{} is not committed — `:resume` goes on.", task.id);
            return Ok(false);
        }
        crate::harness::workspace::stamp::record_approval(&dir, &task.id, ask_before, &decision)?;
    }
    let _worktree = crate::harness::board::lock::WORKTREE.lock().await;
    if !is_git_dirty()? {
        return Ok(true);
    }
    if ask_before != AskBefore::Merge && mode.auto_approves_commits() {
        say!(Dim, "Auto-approved ({}): commit {}.", mode.badge(), task.id);
        note(
            config,
            "auto_approved",
            &format!("{}: commit {}", mode.name(), task.id),
        );
    }
    crate::harness::workspace::stamp::use_settings(&config.settings.harness.read());
    git_commit_task(
        &project_harness_dir()?,
        &task.id,
        commit_type,
        &task.title,
        "",
    )?;
    Ok(true)
}

async fn ask_agent(
    config: &AppContext,
    tool: &str,
    args: &Value,
    abort_signal: &AbortSignal,
) -> Result<String> {
    let output = eval_delegate_tool(config, tool, args, Some(abort_signal.clone())).await?;
    crate::utils::ui::start_line();
    let reply = output.as_ref().and_then(|v| v["response"].as_str());
    Ok(reply.unwrap_or_default().to_string())
}

/// The lead chooses who goes on with a task, or an acceptance, that failed, within the
/// limits of the harness.
async fn choose_route(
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
             corrective tasks to {id} with `dispatch_backlogger` (the user accepts them), then \
             choose `retry`: they are built, and the command runs again. The explorer and the \
             fixer answer you, and you choose again. {choice}"
        ),
    };
    let signal = abort_signal.clone();
    let Some(_) = run_pilot_turn(config, signal, "_lead", Some(subject), &message, false).await?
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
            say!(Warning, "_lead chose no one: `{}` goes on.", next.as_str());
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

/// The start of `text`, on one line, for the log.
fn preview_text(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

/// Gets advice for the next attempt, or leaves the decision to the user.
async fn follow_route(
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
                    say!(Next, "_dev tries again, with the advice of _lead")
                }
                lead::SubjectKind::Acceptance => say!(Next, "{id} is checked again"),
                lead::SubjectKind::Review => unreachable!("only the lead chooses who goes on"),
            }
            ("_lead", focus.to_string())
        }
        lead::Next::Explorer => {
            say!(Next, "_explorer looks for the cause");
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
                crate::harness::board::blackboard::snapshot_pinned_explorations(dir);
            let reply = ask_agent(config, "ask_explorer", &args, abort_signal).await?;
            // The reply is only a summary: include ephemeral files plus any pinned file just written.
            let files =
                crate::harness::board::blackboard::read_explorations_for_reply(dir, &pinned_before);
            ("_explorer", with_document(reply, files))
        }
        lead::Next::Fixer => {
            say!(Next, "_fixer looks for a fix");
            let path = dir.join(fix_file(dir));
            let before = std::fs::read_to_string(&path).unwrap_or_default();
            let reply = dispatch_fixer(config, subject, focus, abort_signal).await?;
            let is_new = std::fs::read_to_string(&path).is_ok_and(|v| v != before);
            let file = match is_new {
                true => eval_blackboard_tool("read_fix", &json!({}), None),
                false => Ok(None),
            };
            ("_fixer", with_document(reply, file))
        }
        lead::Next::User => {
            if !focus.is_empty() {
                say!(Next, "_lead: {focus}");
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
async fn ask_user_acceptance(
    config: &AppContext,
    dir: &Path,
    subject: &lead::Subject,
) -> Result<Next> {
    let id = &subject.id;
    let Some(_turn) =
        crate::harness::flow::build::turn_async(&format!("{id} failed its acceptance")).await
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
        format!("{COMMENT} Tell _lead how to go on"),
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
        match spawn_blocking(move || select_menu(&title, options)).await? {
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
            let question = format!("How should _lead go on with {id}?");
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
            update_deliverable(dir, id, change)?;
            let event = format!("The user changed the acceptance command to `{command}`.");
            lead::tell(dir, id, &event);
            Ok(Next::Retry)
        }
        Some(2) => Ok(Next::Accept),
        _ => {
            let event = format!("The user stopped the work on {id} for now.");
            lead::tell(dir, id, &event);
            attempts::forget_task(id);
            crate::harness::flow::build::stopped_on(id);
            say!(
                Paused,
                "stopped on {id} — `:answer` tells _lead how to go on, or `:resume` tries \
                 again"
            );
            Ok(Next::Stop)
        }
    }
}

/// The user has the last word on a task.
async fn ask_user(
    config: &AppContext,
    dir: &Path,
    task: &BacklogTask,
    abort_signal: &AbortSignal,
) -> Result<Next> {
    let Some(_turn) = crate::harness::flow::build::turn_async(&format!("{} failed", task.id)).await
    else {
        return Ok(Next::Stop);
    };
    show!("{}", attempts::describe_failures(&task.id));
    let title = format!("{} failed. What do you want to do?", task.id);
    let options = vec![
        format!("{COMMENT} Give advice to _dev and try again"),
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
        match spawn_blocking(move || select_menu(&title, options)).await? {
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
            let question = format!("How should _dev go on with {}?", task.id);
            let Some(advice) = spawn_blocking(move || edit_text(&question, "")).await? else {
                return Ok(Next::Stop);
            };
            attempts::advise(&task.id, "the user", &advice);
            let event = format!("The user advised _dev:\n\n{advice}");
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
            if command.is_empty() || !change_success_command(dir, &task.id, command)? {
                return Ok(Next::Stop);
            }
            let event = format!("The user changed the success command to `{command}`.");
            lead::tell(dir, &task.id, &event);
            let task = read_task(dir, &task.id)?;
            let project = std::env::current_dir()?;
            let signal = Some(abort_signal.clone());
            let result = {
                let _worktree = crate::harness::board::lock::WORKTREE.lock().await;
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
        let reply = ask_agent(config, "dispatch_fixer", &args, abort_signal).await?;
        let Some(question) = caller.take_question() else {
            return Ok(reply);
        };
        say!(Next, "_lead answers: {question}");
        let message = format!(
            "The fixer works on {id} and asks:\n\n{question}\n\nFind the answer in what \
             happened on it, on the blackboard, with `ask_explorer`, or from the user with \
             `escalate_user`. Your reply is passed on to the fixer as is, so write only the \
             answer, self-contained, and do not call `route_task`: the harness then goes on \
             by itself. If a success or acceptance command is itself wrong, have it corrected \
             with `dispatch_backlogger` first."
        );
        let signal = abort_signal.clone();
        let Some(answer) =
            run_pilot_turn(config, signal, "_lead", Some(subject), &message, false).await?
        else {
            bail!("interrupted (CTRL+C)");
        };
        args["answer"] = answer.into();
    }
    // Nobody listens anymore: further questions go to the user.
    ask_agent(config, "dispatch_fixer", &args, abort_signal).await
}

/// Agents that cannot read the document get it with the reply.
fn with_document(reply: String, document: Result<Option<Value>>) -> String {
    let document = document.ok().flatten();
    match document.as_ref().and_then(|v| v["content"].as_str()) {
        Some(content) if !content.trim().is_empty() => format!("{reply}\n\n{content}"),
        _ => reply,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Closing {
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
fn collect_review_text(dir: &Path, global_review_ran: bool) -> Option<(String, String)> {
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

/// With `merge_after: deliverable`, each deliverable is already merged: the feature is
/// closed, or the work goes on without merging what is left. `left` says whether commits
/// are not merged yet.
fn closing_choices_merged(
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
        format!("{COMMENT} Continue without merging"),
    ));
    choices
}

/// The end-of-work menu. `has_review` enables `Read the review` when either a global review
/// or deliverable review(s) ran. `global_verdict` is the global review verdict when one ran.
/// Pressing Esc defers (`Closing::Later`).
fn closing_choices(
    has_review: bool,
    global_verdict: Option<Verdict>,
    parent: &str,
    merge_and_continue: bool,
) -> Vec<(Closing, String)> {
    let mut choices = Vec::new();
    if has_review {
        choices.push((Closing::ReadReview, format!("{READ} Read the review")));
    }
    let changes_requested = global_verdict.is_some_and(|v| v != Verdict::Approved);
    if changes_requested {
        choices.push((Closing::ShowDiff, format!("{DIFF} Show diff")));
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
    choices.push((
        Closing::Continue,
        format!("{COMMENT} Continue without merging"),
    ));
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
    choices.push((Closing::Quit, format!("{DELETE} Discard and quit")));
    choices
}

/// The end-of-work menu, once the build (and any configured review) is done: read the review
/// when there was one, merge into the user's branch, inspect the diff, continue working
/// without merging, or discard everything and quit.
pub async fn close_pipeline_menu(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    let dir = project_harness_dir()?;
    let global_verdict = current_review_verdict(&dir).unwrap_or(Verdict::Pending);
    let global_review_ran = global_verdict != Verdict::Pending;
    let ready_without_global = !effective_review_global(config) && all_deliverables_finished(&dir)?;
    if !global_review_ran && !ready_without_global {
        bail!("The review has no verdict yet");
    }
    let history = config.settings.harness.read().history;
    let Some(_turn) = crate::harness::flow::build::turn_async("What to do with the feature").await
    else {
        bail!("interrupted (CTRL+C)");
    };
    let _global_prompts = crate::harness::flow::lane::global_prompts_guard();
    loop {
        // Again each time, as the user may have committed something meanwhile.
        let feature = Feature::read(&dir)?;
        let parent = feature.parent.as_str();
        let merges_each = merges_each(config);
        let review_doc = collect_review_text(&dir, global_review_ran);
        let has_review = review_doc.is_some();
        let heading = match (merges_each, global_review_ran, has_review) {
            (true, _, true) => "Each deliverable is reviewed and merged".to_string(),
            (true, _, false) => "Each deliverable is built and merged".to_string(),
            (false, true, _) => format!("Review finished: {}", global_verdict.as_str()),
            (false, false, true) => "Deliverables built and reviewed".to_string(),
            (false, false, false) => "The work is finished — no review configured".to_string(),
        };
        crate::utils::ui::heading(&heading);
        show!(
            "{} {NEXT} {parent}: {}",
            workbench_branch(parent),
            count_commits(feature.commits.len())
        );
        for commit in &feature.commits {
            show!("  {}", printable(commit));
        }
        show!();
        print_files(&feature.before, &feature.after)?;
        let dirty = is_git_dirty()?;
        if dirty {
            say!(Warning, "Some changes are not committed.");
        }
        let merge_and_continue =
            crate::harness::flow::plan::is_running() && !feature.commits.is_empty();
        let choices = match merges_each {
            true => closing_choices_merged(
                has_review,
                parent,
                !feature.commits.is_empty(),
                merge_and_continue,
            ),
            false => closing_choices(
                has_review,
                global_review_ran.then_some(global_verdict),
                parent,
                merge_and_continue,
            ),
        };
        let labels = choices.iter().map(|(_, label)| label.clone()).collect();
        let dirty_note = if dirty { " · uncommitted changes" } else { "" };
        let title = if merges_each && feature.commits.is_empty() {
            format!("{heading}{dirty_note} · Esc: decide later")
        } else {
            format!(
                "{heading} ({} {NEXT} {parent}, {}{dirty_note}) · Esc: decide later",
                workbench_branch(parent),
                count_commits(feature.commits.len()),
            )
        };
        let picked = spawn_blocking(move || select_menu(&title, labels)).await?;
        let closing = picked.map_or(Closing::Later, |v| choices[v].0);
        if !matches!(closing, Closing::ShowDiff | Closing::ReadReview) {
            note(config, "user_decision", &format!("closing: {closing:?}"));
        }
        if closing == Closing::MergeAndContinue {
            let question = format!(
                "The review asks for changes. Merge the finished work into `{parent}` anyway and keep working?"
            );
            if global_review_ran && global_verdict != Verdict::Approved && !is_sure(question).await
            {
                continue;
            }
            crate::harness::workspace::stamp::use_settings(&config.settings.harness.read());
            let final_review = global_review_ran.then_some(global_verdict == Verdict::Approved);
            let integrated = {
                let _worktree = crate::harness::board::lock::WORKTREE.lock().await;
                crate::harness::flow::close::integrate(&dir, history, true, true, final_review)
            };
            match integrated {
                Ok(merged) => {
                    crate::harness::record_repo_state();
                    let merged = if merged.is_empty() {
                        "finished work".to_string()
                    } else {
                        merged.join(", ")
                    };
                    note(
                        config,
                        "merged",
                        &format!("{merged} into {parent}; session kept open"),
                    );
                    mascot::say(
                        Eye::Happy,
                        OK,
                        &format!("{merged} merged into `{parent}`. The session stays open."),
                    );
                    say!(
                        Next,
                        "Plan and Design were left running. Use `:finish` to close the feature later."
                    );
                    return Ok(());
                }
                Err(err) => {
                    note(config, "merge_failed", &format!("{err:#}"));
                    say!(Warning, "{err:#}");
                    continue;
                }
            }
        }
        let quit = closing == Closing::Quit;
        let action = match closing {
            Closing::ReadReview => {
                if let Some((doc_title, text)) = review_doc {
                    let lines: Vec<String> =
                        text.trim_end().lines().map(|v| v.to_string()).collect();
                    let for_ui = lines.clone();
                    let handled =
                        spawn_blocking(move || crate::utils::ui::show_window(&doc_title, &for_ui))
                            .await
                            .unwrap_or(false);
                    if !handled {
                        for line in &lines {
                            show!("{line}");
                        }
                    }
                }
                continue;
            }
            Closing::ShowDiff => {
                let diff = feature.before.diff(&feature.after)?;
                let diff_for_ui = diff.clone();
                let handled = spawn_blocking(move || {
                    crate::utils::ui::show_diff("Feature diff", &diff_for_ui)
                })
                .await
                .unwrap_or(false);
                if !handled {
                    print_diff(&diff, usize::MAX);
                }
                continue;
            }
            Closing::Later => {
                say!(Paused, "Nothing was changed — `:finish` to decide.");
                return Ok(());
            }
            Closing::Continue => {
                let worktree = crate::harness::board::lock::WORKTREE.lock().await;
                let handoff = handoff_lock();
                crate::harness::flow::plan::stop();
                let outcome = apply_close_action(&dir, CloseAction::BackToSpecs, history, None);
                if outcome.is_ok() {
                    reset_deferred_work();
                }
                drop(handoff);
                drop(worktree);
                outcome?;
                say!(
                    Done,
                    "Nothing was merged — back to the specs, no questions asked."
                );
                crate::utils::ui::select_design();
                return back_to_specs(config, &dir);
            }
            Closing::Merge => {
                let question =
                    format!("The review asks for changes. Merge into `{parent}` anyway?");
                if global_review_ran
                    && global_verdict != Verdict::Approved
                    && !is_sure(question).await
                {
                    continue;
                }
                CloseAction::Merge
            }
            Closing::MergeAndContinue => unreachable!("handled above"),
            Closing::Quit => {
                let count = count_commits(feature.commits.len());
                let workbench = workbench_branch(parent);
                let question = format!("Delete `{workbench}` and quit PenPen? You lose {count}.");
                if !is_sure(question).await {
                    continue;
                }
                CloseAction::Abandon
            }
        };
        let worktree = crate::harness::board::lock::WORKTREE.lock().await;
        let handoff = handoff_lock();
        crate::harness::flow::plan::stop();
        crate::harness::workspace::stamp::use_settings(&config.settings.harness.read());
        // Only record a global review verdict on commits when a global review actually ran.
        let final_review = global_review_ran.then_some(global_verdict == Verdict::Approved);
        let outcome = apply_close_action(&dir, action, history, final_review);
        if outcome.is_ok() {
            reset_deferred_work();
        }
        drop(handoff);
        drop(worktree);
        match outcome {
            Ok(CloseOutcome::NewFeature { archive }) => {
                if crate::harness::logs::activity::activity_log_enabled(&config.settings.harness)
                    && crate::harness::logs::activity::take_logged_this_run()
                {
                    crate::harness::logs::activity::set_last_log_dir(archive.clone());
                    if let Err(err) = crate::harness::logs::activity::write_summary(&archive) {
                        say!(Warning, "Could not summarize logs: {err:#}");
                    }
                } else {
                    let _ = crate::harness::logs::activity::take_last_log_dir();
                }
                match action {
                    CloseAction::Merge if merges_each => {
                        mascot::say(Eye::Happy, OK, "The feature is closed.")
                    }
                    CloseAction::Merge => {
                        mascot::say(Eye::Happy, OK, &format!("Merged into `{parent}`."))
                    }
                    _ => say!(Done, "Discarded. `{parent}` is as it was."),
                }
                say!(Done, "Its documents are in `{}`.", archive.display());
                if quit {
                    say!(Done, "Quitting PenPen.");
                    crate::utils::ui::request_quit();
                    return Ok(());
                }
                return start_new_feature(config, abort_signal).await;
            }
            Ok(CloseOutcome::BackToPhase1) => return Ok(()),
            Err(err) => say!(Warning, "{err:#}"),
        }
    }
}

fn count_commits(count: usize) -> String {
    match count {
        1 => "1 commit".to_string(),
        _ => format!("{count} commits"),
    }
}

async fn is_sure(question: String) -> bool {
    let answer = spawn_blocking(move || confirm(&question, false)).await;
    matches!(answer, Ok(Some(true)))
}

/// Applies a pending feature close signaled by the build lane so the design lane and REPL
/// status bar reset immediately (pilot, sessions, usage) instead of waiting for the next message.
pub fn sync_new_feature(config: &AppContext) -> Result<bool> {
    if !crate::harness::flow::build::take_new_feature() {
        return Ok(false);
    }
    reset_deferred_work();
    crate::harness::flow::routing::purge_ram(config)?;
    crate::harness::flow::routing::set_next_prompted(false);
    crate::harness::start_afresh(config);
    crate::harness::set_dev_pilot(config, "_specifier");
    Ok(true)
}

/// With an empty blackboard: nothing is left of the previous one.
async fn start_new_feature(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    crate::utils::ui::select_design();
    if crate::harness::flow::lane::current() == crate::harness::flow::lane::Lane::Build {
        crate::harness::flow::build::request_new_feature();
        say!(
            Next,
            "The feature is closed: a new one starts with your next message."
        );
        return Ok(());
    }
    crate::harness::flow::routing::purge_ram(config)?;
    crate::harness::flow::routing::set_next_prompted(false);
    crate::harness::start_afresh(config);
    let start = crate::harness::flow::phases::start_phase_pilot("specs")?;
    crate::harness::set_dev_pilot(config, start.pilot);
    say!(Next, "A new feature — `:chat` to leave CODE mode.");
    start_pilot_session(config, abort_signal, start.pilot, start.kickoff).await
}

/// What is missing to finish the current phase, if anything.
#[cfg(test)]
pub fn phase_completion_blocker(dir: &Path) -> Result<Option<String>> {
    phase_completion_blocker_with_pilot(dir, None)
}

/// A pilot of an earlier phase holds the phase back to its own.
#[cfg(test)]
pub fn phase_completion_blocker_with_pilot(
    dir: &Path,
    dev_pilot: Option<&str>,
) -> Result<Option<String>> {
    use crate::harness::board::state::{
        Gate, Status, Verdict, audit_state, current_phase_with_pilot, simple_state, spec_state,
    };
    let phase = current_phase_with_pilot(dir, dev_pilot)?;
    match phase {
        Phase::EndOfPipeline => Ok(None),
        Phase::Phase1Spec => {
            let s = spec_state(dir)?.status.unwrap_or(Status::Draft);
            if s == Status::Locked {
                Ok(None)
            } else {
                Ok(Some(
                    "Phase 1 not finished: `specs.yaml` must be LOCKED (current status: DRAFT)"
                        .to_string(),
                ))
            }
        }
        Phase::Phase2Audit => {
            // The verdict is only indicative: the gate is the lock.
            let a = audit_state(dir)?;
            let g = a.gate.unwrap_or(Gate::Pending);
            if g.is_passed() {
                Ok(None)
            } else {
                Ok(Some(format!(
                    "Phase 2 not finished: `audit.md` must be gate APPROVED (current: gate {})",
                    g.as_str()
                )))
            }
        }
        Phase::Phase3Plan => {
            // `audit: APPROVED` is not enough: the gate is the lock.
            let s = simple_state(dir, "backlog.yaml")?
                .status
                .unwrap_or(Status::Draft);
            let arch = crate::harness::agents::control::architecture_approved(dir).unwrap_or(false);
            let has_tasks = dir.join("backlog.yaml").exists()
                && !crate::harness::board::backlog::load_backlog(dir)
                    .map(|t| t.is_empty())
                    .unwrap_or(true);
            let spec_locked = spec_state(dir)?.status == Some(Status::Locked);
            let gate_ok = audit_state(dir)?.gate.is_some_and(Gate::is_passed);
            if s == Status::Approved && arch && has_tasks && spec_locked && gate_ok {
                Ok(None)
            } else {
                let mut missing = Vec::new();
                if s != Status::Approved {
                    missing.push(format!("`backlog.yaml` APPROVED (current: {})", s.as_str()));
                }
                if !arch {
                    missing.push("`architecture: APPROVED` (finish_architecture)".to_string());
                }
                if !has_tasks {
                    missing.push("non-empty backlog (add_task)".to_string());
                }
                if !spec_locked {
                    missing.push("`specs: LOCKED`".to_string());
                }
                if !gate_ok {
                    missing.push("`gate: APPROVED` (never `audit: APPROVED`)".to_string());
                }
                Ok(Some(format!(
                    "Phase 3 not finished: {}",
                    missing.join(", ")
                )))
            }
        }
        Phase::Phase4Exec => {
            if !crate::harness::board::backlog::all_tasks_done(dir)? {
                Ok(Some(
                    "Phase 4 not finished: all tasks in `backlog.yaml` must be `done`".to_string(),
                ))
            } else if !crate::harness::agents::control::execution_approved(dir)? {
                Ok(Some(
                    "Phase 4 not finished: each deliverable must be built or accepted, with the \
                     summary of _lead — `:resume` goes on"
                        .to_string(),
                ))
            } else {
                Ok(None)
            }
        }
        Phase::Phase5Review => {
            let v = simple_state(dir, "review.md")?
                .verdict
                .unwrap_or(Verdict::Pending);
            if v != Verdict::Pending {
                Ok(None)
            } else {
                Ok(Some("Phase 5 not finished: `review.md` must have a verdict (APPROVED or CHANGES_REQUESTED)".to_string()))
            }
        }
    }
}

/// The locks already say Phase 1: hands over to `_specifier`, without asking anything —
/// the user's next message goes straight to `_specifier`.
fn back_to_specs(config: &AppContext, dir: &Path) -> Result<()> {
    // The next review must not resume this one.
    let _ = crate::harness::agents::pilot_session::delete_pilot_session(dir, "review");
    let _ =
        crate::harness::agents::pilot_session::delete_subagent_sessions_for_phase(dir, "review");
    crate::harness::apply_phase_command("specs")?;
    crate::harness::flow::routing::purge_ram(config)?;
    crate::harness::flow::routing::set_next_prompted(false);
    let start = crate::harness::flow::phases::start_phase_pilot("specs")?;
    crate::harness::set_dev_pilot(config, start.pilot);
    Ok(())
}

/// The verdict of an audit that only waits for the user: its gate is their decision.
#[cfg(test)]
fn audit_to_approve(dir: &Path, dev_pilot: Option<&str>) -> Result<Option<Verdict>> {
    use crate::harness::board::state::{Gate, audit_state, current_phase_with_pilot};
    if current_phase_with_pilot(dir, dev_pilot)? != Phase::Phase2Audit {
        return Ok(None);
    }
    let audit = audit_state(dir)?;
    let is_open = !audit.gate.is_some_and(Gate::is_passed);
    Ok(audit.verdict.filter(|v| is_open && *v != Verdict::Pending))
}

/// Returns what is missing to leave the phase, if anything: nothing is then locked.
#[cfg(test)]
fn lock_phase(dir: &Path, phase: Phase, dev_pilot: Option<&str>) -> Result<Option<String>> {
    use crate::harness::board::state::update_state_typed;
    let blocker = || phase_completion_blocker_with_pilot(dir, dev_pilot);
    let Some(missing) = blocker()? else {
        return Ok(None);
    };
    let (file, key, locked, open) = match phase {
        Phase::Phase1Spec if read_specs(dir)?.is_empty() => {
            return Ok(Some("`specs.yaml` has no objective yet".to_string()));
        }
        Phase::Phase1Spec => ("specs.yaml", "status", "LOCKED", "DRAFT"),
        Phase::Phase2Audit => ("audit.md", "gate", "APPROVED", "PENDING"),
        Phase::Phase3Plan => ("backlog.yaml", "status", "APPROVED", "DRAFT"),
        _ => return Ok(Some(missing)),
    };
    update_state_typed(dir, file, &[(key, locked)])?;
    if let Some(missing) = blocker()? {
        update_state_typed(dir, file, &[(key, open)])?;
        return Ok(Some(missing));
    }
    say!(Done, "{file} locked.");
    Ok(None)
}

/// The phase of a fresh increment, including the audit choice made in the Design menu.
fn fresh_start_phase(config: &AppContext, dir: &Path, answer: Answer) -> Result<&'static str> {
    match answer {
        Answer::SkipAudit => {
            crate::harness::board::state::update_state_typed(
                dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )?;
            say!(Done, "Audit skipped.");
            Ok("plan")
        }
        _ if audit_mode(config) == AuditMode::Never => {
            crate::harness::board::state::update_state_typed(
                dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )?;
            say!(Done, "Audit skipped (`code.audit: never`).");
            Ok("plan")
        }
        _ => Ok("audit"),
    }
}

/// Locks current draft specs and sends them to the background Plan lane (`:plan` / `:plan skip-audit`).
pub async fn plan_specs(
    config: &AppContext,
    abort_signal: AbortSignal,
    skip_audit: bool,
) -> Result<()> {
    let answer = if skip_audit {
        Answer::SkipAudit
    } else {
        Answer::GoOn
    };
    request_plan(config, abort_signal, answer).await
}

/// Locks the current phase if needed, then moves to the next one. Does not ask: the user just
/// said so.
pub async fn next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    request_plan(config, abort_signal, Answer::GoOn).await
}

fn launch_plan_from_specs(config: &AppContext, dir: &Path, answer: Answer) -> Result<()> {
    use crate::harness::board::state::{Gate, Status, audit_state, spec_state};

    // Check if an unplanned increment is paused in the Plan lane with unchanged live specs:
    // `:next` / `:plan` advances or resumes it cleanly instead of discarding its progress.
    let live = crate::harness::board::specs::load_specs_yaml(dir)?;
    let same_unplanned = if spec_state(dir)?.status == Some(Status::Locked)
        && let Some(inc) = crate::harness::board::increments::current(dir)?
        && !inc.planned
    {
        crate::harness::board::increments::specs_of(dir, &inc.id)
            .map(|s| s.objectives == live.objectives)
            .unwrap_or(false)
    } else {
        false
    };

    if same_unplanned {
        if answer == Answer::SkipAudit {
            crate::harness::board::state::update_state_typed(
                dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )?;
            say!(Done, "Audit skipped.");
            crate::harness::prepare_plan_phase(dir, "plan")?;
            start_plan(config, "plan", false)?;
            return Ok(());
        }
        let audit = audit_state(dir)?;
        let gate_passed = audit.gate.is_some_and(Gate::is_passed);
        let has_verdict = audit.verdict.is_some_and(|v| v != Verdict::Pending);
        if !gate_passed && has_verdict {
            crate::harness::board::state::update_state_typed(
                dir,
                "audit.md",
                &[("gate", "APPROVED")],
            )?;
            crate::harness::prepare_plan_phase(dir, "plan")?;
            start_plan(config, "plan", false)?;
            return Ok(());
        }
        let target = if gate_passed || audit_mode(config) == AuditMode::Never {
            if !gate_passed {
                crate::harness::board::state::update_state_typed(
                    dir,
                    "audit.md",
                    &[("gate", "SKIPPED")],
                )?;
                say!(Done, "Audit skipped (`code.audit: never`).");
                crate::harness::prepare_plan_phase(dir, "plan")?;
            }
            "plan"
        } else {
            "audit"
        };
        start_plan(config, target, false)?;
        return Ok(());
    }

    let start_phase = fresh_start_phase(config, dir, answer)?;
    start_plan(config, start_phase, true)?;
    Ok(())
}

#[async_recursion::async_recursion]
async fn go_on(config: &AppContext, abort_signal: AbortSignal, answer: Answer) -> Result<()> {
    use crate::harness::board::state::current_phase;
    let dir = project_harness_dir()?;
    crate::harness::check_blackboard(&dir)?;
    if crate::harness::flow::plan::is_running() {
        let inc = crate::harness::flow::plan::active_increment().unwrap_or_default();
        let on = match inc.is_empty() {
            true => String::new(),
            false => format!(" on {inc}"),
        };
        say!(
            Paused,
            "The plan lane is running{on} — wait for it to finish, answer its questions \
             (`Alt+A` / `:answer`), or `:stop plan` to stop it."
        );
        return Ok(());
    }
    let deduced = current_phase(&dir)?;
    if matches!(deduced, Phase::Phase5Review | Phase::EndOfPipeline)
        && !crate::harness::flow::build::is_running()
    {
        close_pipeline_menu(config, abort_signal).await?;
        return Ok(());
    }
    if read_specs(&dir)?.is_empty() {
        say!(
            Failed,
            "`:plan` blocked — `specs.yaml` has no objective yet"
        );
        return Ok(());
    }
    launch_plan_from_specs(config, &dir, answer)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlanTiming {
    Now,
    WaitForPlan,
    WaitForExec,
    WaitForBoth,
}

fn plan_timing_options(plan_busy: bool, exec_busy: bool) -> Vec<(PlanTiming, String)> {
    let mut options = Vec::new();
    if !plan_busy {
        options.push((PlanTiming::Now, "Send to the Plan lane now".to_string()));
    }
    if plan_busy {
        options.push((
            PlanTiming::WaitForPlan,
            "Queue for the next Plan slot".to_string(),
        ));
    }
    if exec_busy && !plan_busy {
        options.push((
            PlanTiming::WaitForExec,
            "Wait until Exec finishes, then send to the Plan lane".to_string(),
        ));
    }
    if plan_busy && exec_busy {
        options.push((
            PlanTiming::WaitForBoth,
            "Wait until Plan and Exec finish, then send to the Plan lane".to_string(),
        ));
    }
    options
}

async fn ask_plan_timing(plan_busy: bool, exec_busy: bool) -> Result<Option<PlanTiming>> {
    let options = plan_timing_options(plan_busy, exec_busy);
    let labels = options.iter().map(|(_, label)| label.clone()).collect();
    let title = match (plan_busy, exec_busy) {
        (true, true) => {
            "Plan and Exec are still working. When should the specs go to the Plan lane?"
        }
        (true, false) => {
            "The Plan lane is still working. When should the specs go to the Plan lane?"
        }
        (false, true) => {
            "Exec is still working on the repository. When should the specs go to the Plan lane?"
        }
        (false, false) => "When should the specs go to the Plan lane?",
    }
    .to_string();
    let picked = spawn_blocking(move || select_menu(&title, labels)).await?;
    Ok(picked.map(|index| options[index].0))
}

/// The single entry point for automatic phase prompts and explicit `:plan` commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlanGateChoice {
    OpenSpecs,
    Send(Answer, Option<WaitFor>),
    NotYet,
}

fn plan_gate_choices(
    plan_busy: bool,
    exec_busy: bool,
    audit: AuditMode,
) -> Vec<(PlanGateChoice, String)> {
    let mut out = vec![(
        PlanGateChoice::OpenSpecs,
        format!("{READ} {}", read_label("specs.yaml")),
    )];
    let push_audit =
        |out: &mut Vec<(PlanGateChoice, String)>, verb: &str, wait: Option<WaitFor>| match audit {
            AuditMode::Ask => {
                out.push((
                    PlanGateChoice::Send(Answer::GoOn, wait),
                    format!("{ACCEPT} {verb}, audit them"),
                ));
                out.push((
                    PlanGateChoice::Send(Answer::SkipAudit, wait),
                    format!("{NEXT} {verb}, skip audit"),
                ));
            }
            AuditMode::Always => {
                out.push((
                    PlanGateChoice::Send(Answer::GoOn, wait),
                    format!("{ACCEPT} {verb}, audit them"),
                ));
            }
            AuditMode::Never => {
                out.push((
                    PlanGateChoice::Send(Answer::SkipAudit, wait),
                    format!("{NEXT} {verb}, proceed to plan"),
                ));
            }
        };
    match (plan_busy, exec_busy) {
        (false, false) => match audit {
            AuditMode::Ask => {
                out.push((
                    PlanGateChoice::Send(Answer::GoOn, None),
                    format!("{ACCEPT} Yes, audit them"),
                ));
                out.push((
                    PlanGateChoice::Send(Answer::SkipAudit, None),
                    format!("{NEXT} Skip audit and proceed to plan"),
                ));
            }
            AuditMode::Always => {
                out.push((
                    PlanGateChoice::Send(Answer::GoOn, None),
                    format!("{ACCEPT} Yes, audit them"),
                ));
            }
            AuditMode::Never => {
                out.push((
                    PlanGateChoice::Send(Answer::SkipAudit, None),
                    format!("{NEXT} Yes, proceed to plan"),
                ));
            }
        },
        (true, false) => {
            push_audit(&mut out, "Queue behind Plan", Some(WaitFor::Plan));
        }
        (false, true) => {
            push_audit(&mut out, "Send to Plan now", None);
            push_audit(&mut out, "Wait until Exec finishes", Some(WaitFor::Exec));
        }
        (true, true) => {
            push_audit(&mut out, "Queue behind Plan", Some(WaitFor::Plan));
            push_audit(
                &mut out,
                "Wait until Plan & Exec finish",
                Some(WaitFor::Both),
            );
        }
    }
    out.push((PlanGateChoice::NotYet, format!("{PAUSED} Not yet")));
    out
}

fn plan_gate_title(plan_busy: bool, exec_busy: bool, plan_increment: &str) -> String {
    let on = if plan_increment.is_empty() {
        String::new()
    } else {
        format!(" ({plan_increment})")
    };
    match (plan_busy, exec_busy) {
        (false, false) => {
            "The specs are finished. Lock them and send to the Plan lane?".to_string()
        }
        (true, false) => format!(
            "The specs are finished. Plan{on} is still working — queue for the next Plan slot?"
        ),
        (false, true) => {
            "The specs are finished. Exec is running — send to Plan now or wait for Exec?"
                .to_string()
        }
        (true, true) => format!(
            "The specs are finished. Plan{on} and Exec are running — when should the specs go to Plan?"
        ),
    }
}

async fn ask_plan_gate(
    settings: &crate::config::settings::Settings,
    dir: &Path,
    plan_busy: bool,
    exec_busy: bool,
) -> Result<(Answer, Option<WaitFor>)> {
    let audit = settings.harness.read().audit;
    let plan_inc = crate::harness::flow::plan::active_increment().unwrap_or_default();
    loop {
        let choices = plan_gate_choices(plan_busy, exec_busy, audit);
        let labels: Vec<String> = choices.iter().map(|(_, label)| label.clone()).collect();
        let title = plan_gate_title(plan_busy, exec_busy, &plan_inc);
        let picked = spawn_blocking(move || select_menu(&title, labels)).await?;
        let Some(index) = picked else {
            return Ok((Answer::NotYet, None));
        };
        match choices[index].0 {
            PlanGateChoice::OpenSpecs => {
                open_document(settings, dir, "specs.yaml").await;
                if let Err(err) = check_document(dir, "specs.yaml") {
                    say!(Warning, "{err:#}");
                }
            }
            PlanGateChoice::Send(answer, wait) => return Ok((answer, wait)),
            PlanGateChoice::NotYet => return Ok((Answer::NotYet, None)),
        }
    }
}

/// The single entry point for explicit `:plan` commands.
async fn request_plan(
    config: &AppContext,
    abort_signal: AbortSignal,
    answer: Answer,
) -> Result<()> {
    let plan_busy = crate::harness::flow::plan::is_running();
    let exec_busy = crate::harness::flow::build::is_running();
    let plan_gen = crate::harness::flow::plan::generation();
    let exec_gen = crate::harness::flow::build::generation();
    if !plan_busy && !exec_busy {
        clear_deferred_plan();
        return go_on(config, abort_signal, answer).await;
    }
    let Some(timing) = ask_plan_timing(plan_busy, exec_busy).await? else {
        say!(Paused, "No Plan request was made.");
        return Ok(());
    };
    match timing {
        PlanTiming::Now => {
            clear_deferred_plan();
            go_on(config, abort_signal, answer).await
        }
        PlanTiming::WaitForPlan => defer_plan(
            config,
            abort_signal,
            answer,
            WaitFor::Plan,
            plan_gen,
            exec_gen,
        ),
        PlanTiming::WaitForExec => defer_plan(
            config,
            abort_signal,
            answer,
            WaitFor::Exec,
            plan_gen,
            exec_gen,
        ),
        PlanTiming::WaitForBoth => defer_plan(
            config,
            abort_signal,
            answer,
            WaitFor::Both,
            plan_gen,
            exec_gen,
        ),
    }
}

/// Asks only once in the Design lane when `_specifier` signals `finish_specs`.
#[async_recursion::async_recursion]
pub async fn maybe_prompt_next_phase(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    use crate::harness::flow::routing::{
        next_prompted, set_next_prompted, set_specs_finished, specs_finished,
    };
    if crate::harness::flow::lane::current() != crate::harness::flow::lane::Lane::Design {
        return Ok(());
    }
    if next_prompted() {
        return Ok(());
    }
    let dir = project_harness_dir()?;
    if !specs_finished() {
        let phase = crate::harness::board::state::current_phase(&dir)?;
        if matches!(phase, Phase::Phase5Review | Phase::EndOfPipeline)
            && !crate::harness::flow::build::is_running()
        {
            set_next_prompted(true);
            return next_phase(config, abort_signal).await;
        }
        return Ok(());
    }
    set_next_prompted(true);
    set_specs_finished(false);
    let plan_busy = crate::harness::flow::plan::is_running();
    let exec_busy = crate::harness::flow::build::is_running();
    let plan_gen = crate::harness::flow::plan::generation();
    let exec_gen = crate::harness::flow::build::generation();
    let (answer, wait) = ask_plan_gate(&config.settings, &dir, plan_busy, exec_busy).await?;
    match (answer, wait) {
        (Answer::NotYet, _) => {
            clear_deferred_plan();
            say!(Paused, "Say what should change, or `:plan` to go on.");
            Ok(())
        }
        (answer, None) => {
            clear_deferred_plan();
            go_on(config, abort_signal, answer).await
        }
        (answer, Some(wait)) => defer_plan(config, abort_signal, answer, wait, plan_gen, exec_gen),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Closing, DeferredPlan, Phase, PlanGateChoice, PlanTiming, Readiness, Verdict, WaitFor,
        audit_to_approve, closing_choices, closing_choices_merged, exec_readiness_at, lock_phase,
        phase_completion_blocker, phase_completion_blocker_with_pilot, plan_gate_choices,
        plan_timing_options, validate_deferred_plan,
    };

    fn tmp_bb(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-repl-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes `state.yaml` as given.
    fn seed_state(dir: &std::path::Path, yaml: &str) {
        std::fs::write(dir.join("state.yaml"), yaml).unwrap();
    }

    #[test]
    fn next_locks_the_phase_unless_something_is_missing() {
        use crate::harness::board::state::{
            audit_state, simple_state, spec_state, update_state_typed,
        };
        let dir = tmp_bb("lock");
        seed_state(&dir, "specs:\n  status: DRAFT\n  base_branch: main\n");
        let lock = |phase, pilot| lock_phase(&dir, phase, Some(pilot)).unwrap();
        let missing = lock(Phase::Phase1Spec, "_specifier").unwrap();
        assert!(missing.contains("no objective"), "{missing}");
        assert!(crate::harness::agents::control::finish_specs(&dir).is_err());
        crate::harness::board::specs::add_spec(&dir, "t", "g", "w", "t", &[], &[]).unwrap();
        assert_eq!(lock(Phase::Phase1Spec, "_specifier"), None);
        let specs = spec_state(&dir).unwrap().status;
        assert_eq!(specs, Some(crate::harness::board::state::Status::Locked));

        assert_eq!(lock(Phase::Phase2Audit, "_auditor"), None);
        let gate = audit_state(&dir).unwrap().gate;
        assert_eq!(gate, Some(crate::harness::board::state::Gate::Approved));

        // There is nothing to do yet: it stays open.
        update_state_typed(&dir, "backlog.yaml", &[("status", "DRAFT")]).unwrap();
        let missing = lock(Phase::Phase3Plan, "_planner").unwrap();
        assert!(missing.contains("non-empty backlog"), "{missing}");
        let backlog = simple_state(&dir, "backlog.yaml").unwrap().status;
        assert_eq!(backlog, Some(crate::harness::board::state::Status::Draft));

        // Used to panic.
        let missing = lock(Phase::Phase5Review, "_reviewer");
        assert!(missing.is_some());
        let _ = std::fs::remove_dir_all(&dir);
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
        assert!(choices[3].1.contains("Continue without merging"));
        assert!(choices[4].1.contains("Discard and quit"));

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
    fn exec_menu_offers_immediate_or_deferred_plan_and_nonclosing_merge() {
        let timing = plan_timing_options(false, true);
        assert_eq!(
            timing.iter().map(|(choice, _)| *choice).collect::<Vec<_>>(),
            [PlanTiming::Now, PlanTiming::WaitForExec]
        );
        assert_eq!(timing[0].1, "Send to the Plan lane now");
        assert_eq!(
            timing[1].1,
            "Wait until Exec finishes, then send to the Plan lane"
        );

        let plan_only = plan_timing_options(true, false);
        assert_eq!(
            plan_only
                .iter()
                .map(|(choice, _)| *choice)
                .collect::<Vec<_>>(),
            [PlanTiming::WaitForPlan]
        );
        assert_eq!(plan_only[0].1, "Queue for the next Plan slot");

        let both = plan_timing_options(true, true);
        assert_eq!(
            both.iter().map(|(choice, _)| *choice).collect::<Vec<_>>(),
            [PlanTiming::WaitForPlan, PlanTiming::WaitForBoth]
        );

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
    fn unified_plan_gate_merges_audit_and_queue_choices() {
        use crate::config::settings::AuditMode;
        use crate::harness::flow::gate::Answer;

        // Free -> single menu with audit / skip audit / not yet.
        let free = plan_gate_choices(false, false, AuditMode::Ask);
        assert_eq!(
            free.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::Send(Answer::GoOn, None),
                PlanGateChoice::Send(Answer::SkipAudit, None),
                PlanGateChoice::NotYet,
            ]
        );

        // Plan busy alone -> queue behind Plan with audit / skip audit.
        let plan_busy = plan_gate_choices(true, false, AuditMode::Ask);
        assert_eq!(
            plan_busy.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::Send(Answer::GoOn, Some(WaitFor::Plan)),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Plan)),
                PlanGateChoice::NotYet,
            ]
        );

        // Exec busy alone -> now or wait for Exec, with audit / skip audit variants.
        let exec_busy = plan_gate_choices(false, true, AuditMode::Ask);
        assert_eq!(
            exec_busy.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::Send(Answer::GoOn, None),
                PlanGateChoice::Send(Answer::SkipAudit, None),
                PlanGateChoice::Send(Answer::GoOn, Some(WaitFor::Exec)),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Exec)),
                PlanGateChoice::NotYet,
            ]
        );

        // Both busy -> queue behind Plan or wait until Plan & Exec finish.
        let both_busy = plan_gate_choices(true, true, AuditMode::Ask);
        assert_eq!(
            both_busy.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::Send(Answer::GoOn, Some(WaitFor::Plan)),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Plan)),
                PlanGateChoice::Send(Answer::GoOn, Some(WaitFor::Both)),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Both)),
                PlanGateChoice::NotYet,
            ]
        );

        // AuditMode::Never omits audit choices.
        let never = plan_gate_choices(false, true, AuditMode::Never);
        assert_eq!(
            never.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::Send(Answer::SkipAudit, None),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Exec)),
                PlanGateChoice::NotYet,
            ]
        );
    }

    #[test]
    fn exec_generations_distinguish_ready_pending_and_stale_requests() {
        assert_eq!(exec_readiness_at(7, 7, 7, true), Readiness::Ready);
        assert_eq!(
            exec_readiness_at(7, 8, 7, true),
            Readiness::Ready,
            "the closing menu is still the generation that finished"
        );
        assert_eq!(exec_readiness_at(7, 7, 0, false), Readiness::NotReady);
        assert_eq!(
            exec_readiness_at(7, 8, 0, false),
            Readiness::Stale,
            "a newer lane invalidates the old request"
        );
        assert_eq!(exec_readiness_at(7, 9, 8, true), Readiness::Stale);
    }

    #[test]
    fn deferred_plan_refuses_another_project_or_changed_specs() {
        use crate::chat::AppContext;
        use crate::harness::board::specs::SpecsYaml;
        use crate::harness::flow::gate::Answer;
        use crate::utils::create_abort_signal;
        use std::path::PathBuf;

        let dir = PathBuf::from("/tmp/penpen-deferred/.penpen/harness");
        let plan = DeferredPlan {
            config: AppContext::default(),
            abort_signal: create_abort_signal(),
            answer: Answer::GoOn,
            dir: dir.clone(),
            specs: SpecsYaml::default(),
            wait: WaitFor::Exec,
            plan_generation: 0,
            exec_generation: 0,
        };
        validate_deferred_plan(&plan, &dir, &SpecsYaml::default()).unwrap();

        let other = PathBuf::from("/tmp/other/.penpen/harness");
        let err = validate_deferred_plan(&plan, &other, &SpecsYaml::default()).unwrap_err();
        assert!(err.to_string().contains("project changed"), "{err}");

        let changed = SpecsYaml {
            next_id: 2,
            ..SpecsYaml::default()
        };
        let err = validate_deferred_plan(&plan, &dir, &changed).unwrap_err();
        assert!(err.to_string().contains("specs changed"), "{err}");
    }

    #[test]
    fn single_deliverable_skips_deliverable_review_when_global_review_runs() {
        use super::should_review_deliverable;
        use crate::chat::AppContext;
        use crate::config::settings::MergeAfter;
        use crate::harness::board::backlog::{Deliverable, save_deliverables};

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

    #[test]
    fn collect_review_text_falls_back_to_deliverable_reviews() {
        use super::collect_review_text;
        use crate::harness::board::backlog::{Deliverable, save_deliverables};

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

    #[test]
    fn blocker_phase1_requires_specs_locked() {
        let dir = tmp_bb("p1");
        seed_state(&dir, "specs:\n  status: DRAFT\n  base_branch: main\n");
        assert_eq!(
            crate::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase1Spec
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::board::state::update_state_typed(
            &dir,
            "specs.yaml",
            &[("status", "LOCKED")],
        )
        .unwrap();
        let s = crate::harness::board::state::spec_state(&dir)
            .unwrap()
            .status;
        assert_eq!(s, Some(crate::harness::board::state::Status::Locked));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocker_phase2_requires_gate_approved_only() {
        let dir = tmp_bb("p2");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: PENDING\n  gate: PENDING\n",
        );
        assert_eq!(
            crate::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase2Audit
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::board::state::update_state_typed(&dir, "audit.md", &[("gate", "APPROVED")])
            .unwrap();
        assert_eq!(
            crate::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        let a = crate::harness::board::state::audit_state(&dir).unwrap();
        assert_eq!(
            a.verdict,
            Some(crate::harness::board::state::Verdict::Pending)
        );
        assert_eq!(a.gate, Some(crate::harness::board::state::Gate::Approved));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_audit_waits_for_the_user_once_it_has_a_verdict() {
        let dir = tmp_bb("audit-prompt");
        seed_state(&dir, "specs:\n  status: LOCKED\n");
        let set = |updates: &[(&str, &str)]| {
            crate::harness::board::state::update_state_typed(&dir, "audit.md", updates).unwrap();
        };
        let waiting = || audit_to_approve(&dir, Some("_auditor")).unwrap();
        assert_eq!(waiting(), None);
        set(&[("verdict", "GO")]);
        assert_eq!(waiting(), Some(Verdict::Go));
        set(&[("verdict", "BLOCKED")]);
        assert_eq!(waiting(), Some(Verdict::Blocked));
        set(&[("gate", "APPROVED")]);
        assert_eq!(waiting(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocker_phase3_requires_backlog_approved() {
        let dir = tmp_bb("p3");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: DRAFT\n",
        );
        assert_eq!(
            crate::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::board::state::update_state_typed(
            &dir,
            "backlog.yaml",
            &[("status", "APPROVED")],
        )
        .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocker_phase4_requires_all_tasks_done() {
        let dir = tmp_bb("p4");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
        );
        crate::harness::board::backlog::save_tasks(
            &dir,
            &[crate::harness::board::backlog::PlannedTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                validation_only: false,
            }],
        )
        .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::board::backlog::mark_task_done(&dir, "T-1").unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::board::state::write_blackboard_file(
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Archi\n",
        )
        .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        crate::harness::board::state::set_active_phase(&dir, "exec").unwrap();
        let summary = phase_completion_blocker(&dir).unwrap().unwrap();
        assert!(summary.contains("each deliverable"), "{summary}");
        crate::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
        crate::harness::agents::control::finish_execution(&dir, "# Execution").unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_some());
        crate::harness::board::run::build_and_approve(&dir, "D-1").unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocker_phase5_and_end_of_pipeline() {
        let dir = tmp_bb("p5");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\nreview:\n  verdict: PENDING\n",
        );
        crate::harness::board::state::set_active_phase(&dir, "exec").unwrap();
        crate::harness::board::backlog::seed_backlog(
            &dir,
            &[(
                crate::harness::board::backlog::planned("T-1", "t", &[]),
                crate::harness::board::run::TaskStatus::Done,
            )],
        )
        .unwrap();
        crate::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
        crate::harness::agents::control::finish_execution(&dir, "# Execution").unwrap();
        crate::harness::board::run::build_and_approve(&dir, "D-1").unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        crate::harness::board::state::update_state_typed(
            &dir,
            "review.md",
            &[("verdict", "APPROVED")],
        )
        .unwrap();
        assert!(phase_completion_blocker(&dir).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase3_stays_phase3_after_finish_backlog_until_exec_launched() {
        let dir = tmp_bb("p3manual");
        seed_state(
            &dir,
            "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
        );
        assert_eq!(
            crate::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase3Plan
        );
        assert_eq!(
            crate::harness::board::state::current_phase_with_pilot(&dir, Some("_planner")).unwrap(),
            Phase::Phase3Plan
        );
        crate::harness::board::state::write_blackboard_file(
            &dir,
            "architecture.md",
            "status: APPROVED",
            "# Archi\n",
        )
        .unwrap();
        crate::harness::board::backlog::save_tasks(
            &dir,
            &[crate::harness::board::backlog::PlannedTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                validation_only: false,
            }],
        )
        .unwrap();
        assert!(
            phase_completion_blocker_with_pilot(&dir, Some("_planner"))
                .unwrap()
                .is_none()
        );
        crate::harness::board::state::set_active_phase(&dir, "exec").unwrap();
        assert_eq!(
            crate::harness::board::state::current_phase(&dir).unwrap(),
            Phase::Phase4Exec
        );
        assert_eq!(
            crate::harness::board::state::current_phase_with_pilot(&dir, Some("_lead")).unwrap(),
            Phase::Phase4Exec
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_kickoff_message_prioritizes_stale_deliverables() {
        let dir = tmp_bb("plan-kickoff-stale");
        let base = crate::harness::phase_kickoff("plan");
        assert_eq!(super::plan_kickoff_message(&dir, false), base);
        assert_eq!(
            super::plan_kickoff_message(&dir, true),
            "Continue planning from where you were."
        );

        let d = crate::harness::board::backlog::Deliverable {
            title: "d".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        };
        let d_id = crate::harness::board::backlog::add_deliverable(&dir, d).unwrap();
        // Drafting deliverables also transition to stale when marked.
        crate::harness::board::run::mark_stale(&dir, &d_id).unwrap();

        let fresh = super::plan_kickoff_message(&dir, false);
        assert!(fresh.starts_with(base), "{fresh}");
        assert!(fresh.contains("Priority:"), "{fresh}");
        assert!(fresh.contains(&d_id), "{fresh}");

        let resumed = super::plan_kickoff_message(&dir, true);
        assert!(
            resumed.starts_with("Continue planning from where you were."),
            "{resumed}"
        );
        assert!(resumed.contains("Priority:"), "{resumed}");
        assert!(resumed.contains(&d_id), "{resumed}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
