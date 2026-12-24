//! Production [`TuiContext`] and [`TuiHarness`] adapters backed by `infra::chat`,
//! `infra::commands`, and `infra::harness`.

use super::command_harness::HarnessCommandAdapter;
use super::flow::{entry, phases, pipeline, progress};
use super::lane;
use super::logs::activity;
use super::runtime::{build, dev_state, lanes, pilot, plan, routing};
use super::workspace::{project, setup};
use crate::base::AbortSignal;
use crate::domain::commands::completion::CompletionCandidate;
use crate::domain::config::WorkingMode;
use crate::domain::config::settings::Settings;
use crate::domain::conversation::usage::TokenUsage;
use crate::domain::harness::lane::Lane;
use crate::domain::session::state::QuitKind;
use crate::domain::tui_host::{
    HarnessStatus, LaneProbe, TabStatusFields, TuiContext, TuiFlow, TuiFuture, TuiHarness,
    TuiQuitPlan,
};
use crate::infra::chat::{AppContext, ConversationQuitPlan, Input};
use crate::infra::commands::{self, Flow};

use anyhow::Result;

use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug)]
struct InfraTuiContext(AppContext);

struct InfraTuiQuitPlan {
    context: AppContext,
    plan: ConversationQuitPlan,
}

impl TuiQuitPlan for InfraTuiQuitPlan {
    fn is_cancelled(&self) -> bool {
        self.plan.is_cancelled()
    }

    fn commit(self: Box<Self>) -> Result<()> {
        self.context
            .conversation
            .write()
            .commit_conversation_quit(self.plan)
    }
}

fn to_tui_flow(flow: Flow) -> TuiFlow {
    match flow {
        Flow::Continue => TuiFlow::Continue,
        Flow::Silent => TuiFlow::Silent,
        Flow::Quit(kind) => TuiFlow::Quit(kind),
    }
}

impl TuiContext for InfraTuiContext {
    fn settings(&self) -> &Settings {
        &self.0.settings
    }

    fn tab_title(&self) -> String {
        self.0.conversation.read().tab_title()
    }

    fn try_tab_title(&self) -> Option<String> {
        self.0.conversation.try_read().map(|c| c.tab_title())
    }

    fn open_session_name(&self) -> Option<String> {
        self.0
            .conversation
            .read()
            .session
            .as_ref()
            .and_then(|s| s.name().map(str::to_string))
    }

    fn session_file_exists(&self, name: &str) -> bool {
        self.0.conversation.read().session_file(name).exists()
    }

    fn session_will_prompt_on_exit(&self) -> bool {
        let conv = self.0.conversation.read();
        let Some(session) = &conv.session else {
            return false;
        };
        !session.is_empty() && session.save_session().is_none()
    }

    fn replay_non_empty_session(&self, announce: bool) {
        self.0.replay_non_empty_session(announce);
    }

    fn is_dev(&self) -> bool {
        self.0.conversation.read().working_mode.is_dev()
    }

    fn set_working_mode_repl(&self) -> Result<()> {
        self.0.set_working_mode(WorkingMode::Repl)
    }

    fn dev_usage_snapshot(&self) -> TokenUsage {
        dev_state::dev_state(&self.0.conversation.read()).usage_snapshot()
    }

    fn input_summary(&self, text: &str) -> String {
        Input::from_str(&self.0, text, None).summary()
    }

    fn status_fields(&self) -> TabStatusFields {
        let conv = self.0.conversation.read();
        TabStatusFields {
            segments: conv.status_segments(),
            flags: conv.state(),
            attachment_sources: conv.attachment_sources().to_vec(),
        }
    }

    fn try_status_fields(&self) -> Option<TabStatusFields> {
        let conv = self.0.conversation.try_read()?;
        Some(TabStatusFields {
            segments: conv.status_segments(),
            flags: conv.state(),
            attachment_sources: conv.attachment_sources().to_vec(),
        })
    }

    fn fork_chat_tab(&self) -> Arc<dyn TuiContext> {
        tui_context(self.0.fork_chat_tab())
    }

    fn fork_code_context(&self) -> Arc<dyn TuiContext> {
        tui_context(self.0.fork_code_context())
    }

    fn use_session(&self, name: Option<&str>) -> Result<()> {
        self.0.use_session(name)
    }

    fn apply_start(&self) -> Result<()> {
        self.0.apply_start()
    }

    fn apply_start_agent(&self) -> Result<()> {
        self.0.apply_start_agent()
    }

    fn exit_session(&self) -> Result<()> {
        self.0.conversation.write().exit_session()
    }

    fn plan_quit(&self, kind: QuitKind) -> Result<Box<dyn TuiQuitPlan>> {
        let plan = self.0.conversation.read().plan_conversation_quit(kind)?;
        Ok(Box::new(InfraTuiQuitPlan {
            context: self.0.clone(),
            plan,
        }))
    }

    fn take_chat_log_dir(&self) -> Option<PathBuf> {
        self.0.take_chat_log_dir()
    }

    fn manage_attachments(&self, abort_signal: AbortSignal) -> TuiFuture<'_, Result<()>> {
        Box::pin(async move { commands::manage_attachments(&self.0, abort_signal).await })
    }

    fn run_repl_command_flow(
        &self,
        abort_signal: AbortSignal,
        line: &str,
    ) -> TuiFuture<'_, Result<TuiFlow>> {
        let line = line.to_string();
        Box::pin(async move {
            commands::run_repl_command_flow(
                &self.0,
                abort_signal,
                Arc::new(HarnessCommandAdapter),
                &line,
            )
            .await
            .map(to_tui_flow)
        })
    }

    fn run_plain_command(&self, abort_signal: AbortSignal, line: &str) -> Result<TuiFlow> {
        commands::run_plain_command(&self.0, abort_signal, Arc::new(HarnessCommandAdapter), line)
            .map(to_tui_flow)
    }

    fn send_message(&self, abort_signal: AbortSignal, text: &str) -> TuiFuture<'_, Result<()>> {
        let text = text.to_string();
        Box::pin(async move {
            commands::send_message(&self.0, abort_signal, &HarnessCommandAdapter, &text).await
        })
    }

    fn complete_line(&self, line: &str, byte_pos: usize) -> Option<Vec<CompletionCandidate>> {
        let conv = self.0.conversation.try_read()?;
        Some(commands::complete_line(&conv, line, byte_pos, &|| {
            project::project_harness_dir().ok()
        }))
    }

    fn enter_dev_mode(&self) -> TuiFuture<'_, Result<()>> {
        Box::pin(async move { entry::enter_dev_mode(&self.0) })
    }

    fn set_dev_pilot(&self, pilot_name: &str) {
        pilot::set_dev_pilot(&self.0, pilot_name);
    }

    fn resume_plan_if_needed(&self) -> Result<bool> {
        pipeline::resume_plan_if_needed(&self.0)
    }

    fn resume_build_if_needed(&self) -> Result<()> {
        pipeline::resume_build_if_needed(&self.0)
    }

    fn start_pilot_session(
        &self,
        abort_signal: AbortSignal,
        pilot_name: &str,
        kickoff: String,
    ) -> TuiFuture<'_, Result<()>> {
        let pilot_name = pilot_name.to_string();
        Box::pin(async move {
            pipeline::start_pilot_session(&self.0, abort_signal, &pilot_name, &kickoff).await
        })
    }

    fn sync_new_feature(&self) -> Result<()> {
        pipeline::sync_new_feature(&self.0).map(|_| ())
    }

    #[cfg(test)]
    fn agent_name_for_test(&self) -> Option<String> {
        self.0.conversation.read().agent_name().map(str::to_string)
    }

    #[cfg(test)]
    fn use_agent_for_test(&self, name: &str) -> Result<()> {
        let loader = self.0.conversation.read().agent_loader();
        let agent = loader.load(name)?;
        self.0.conversation.write().use_agent_obj(agent)
    }
}

pub(crate) fn tui_context(context: AppContext) -> Arc<dyn TuiContext> {
    Arc::new(InfraTuiContext(context))
}

/// Production [`TuiHarness`] adapter backed by `infra::harness`.
pub struct InfraTuiHarness;

impl LaneProbe for InfraTuiHarness {
    fn current_lane(&self) -> Lane {
        lane::current()
    }

    fn build_in_review(&self) -> bool {
        lanes::build_in_review()
    }

    fn global_prompts(&self) -> bool {
        lanes::global_prompts()
    }
}

impl TuiHarness for InfraTuiHarness {
    fn build_is_running(&self) -> bool {
        build::is_running()
    }

    fn phase_kickoff(&self, phase: &str) -> &'static str {
        phases::phase_kickoff(phase)
    }

    fn record_repo_state(&self) {
        setup::record_repo_state();
    }

    fn stop_lanes(&self) {
        plan::stop();
        build::stop();
    }

    fn trigger_global_abort(&self, abort: &AbortSignal) {
        routing::trigger_global_abort(abort);
    }

    fn status_snapshot(&self, include_progress: bool) -> HarnessStatus {
        let build_active = build::is_running();
        let in_review = build_active && lanes::build_in_review();
        HarnessStatus {
            plan_running: plan::is_running(),
            build_running: build_active && !in_review,
            review_running: in_review,
            progress: include_progress.then(progress::current_snapshot).flatten(),
        }
    }

    fn print_exit_summaries(
        &self,
        settings: &Settings,
        take_chat_log_dir: &dyn Fn() -> Option<PathBuf>,
    ) {
        let last_archive = activity::take_last_log_dir();
        let has_new_log = activity::take_logged_this_run();
        let code_enabled = activity::activity_log_enabled(&settings.harness);
        if let Some(dir) = activity::resolve_exit_log_dir(
            code_enabled,
            has_new_log,
            project::project_harness_dir().ok(),
            last_archive,
        ) {
            activity::print_and_save_summary(&dir);
        }
        if let Some(chat_dir) = take_chat_log_dir() {
            activity::print_and_save_summary(&chat_dir);
        }
    }
}
