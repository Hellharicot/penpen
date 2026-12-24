//! Host port traits bridging the TUI layer and the application/harness implementation.
//! Both `ui/` and `infra/` depend only on these pure types, keeping `main.rs` an entrypoint.

use crate::base::AbortSignal;
use crate::domain::commands::completion::CompletionCandidate;
use crate::domain::config::settings::{Settings, StatusSegment};
use crate::domain::conversation::state_flags::StateFlags;
use crate::domain::conversation::usage::TokenUsage;
use crate::domain::harness::lane::Lane;
use crate::domain::harness::progress::HarnessProgress;
use crate::domain::session::state::QuitKind;

use anyhow::Result;

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

/// Read-only view of the active CODE-mode lane state so `ui/tui/bridge` never imports
/// `crate::infra::harness`.
pub trait LaneProbe: Send + Sync {
    fn current_lane(&self) -> Lane;
    fn build_in_review(&self) -> bool;
    fn global_prompts(&self) -> bool;
}

/// Snapshot of background CODE-mode lane status shown in the TUI status bar and sidebar.
#[derive(Debug, Clone, Default)]
pub struct HarnessStatus {
    pub plan_running: bool,
    pub build_running: bool,
    pub review_running: bool,
    pub progress: Option<HarnessProgress>,
}

/// Host interface to the CODE-mode harness so `ui/tui/` never imports `crate::infra::harness`.
pub trait TuiHarness: LaneProbe {
    fn build_is_running(&self) -> bool;
    fn phase_kickoff(&self, phase: &str) -> &'static str;
    fn record_repo_state(&self);
    fn stop_lanes(&self);
    fn trigger_global_abort(&self, abort: &AbortSignal);
    fn status_snapshot(&self, include_progress: bool) -> HarnessStatus;
    fn print_exit_summaries(
        &self,
        settings: &Settings,
        take_chat_log_dir: &dyn Fn() -> Option<PathBuf>,
    );
}

pub type TuiFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiFlow {
    Continue,
    Silent,
    Quit(QuitKind),
}

pub struct TabStatusFields {
    pub segments: Vec<(String, StatusSegment)>,
    pub flags: StateFlags,
    pub attachment_sources: Vec<String>,
}

/// Prepared per-conversation quit plan owned by the host until commit.
pub trait TuiQuitPlan: Send {
    fn is_cancelled(&self) -> bool;
    fn commit(self: Box<Self>) -> Result<()>;
}

/// Opaque handle to a chat tab or CODE-mode conversation context, keeping `ui/` decoupled
/// from `infra/chat/`.
pub trait TuiContext: fmt::Debug + Send + Sync {
    fn settings(&self) -> &Settings;
    fn tab_title(&self) -> String;
    fn try_tab_title(&self) -> Option<String>;
    fn open_session_name(&self) -> Option<String>;
    fn session_file_exists(&self, name: &str) -> bool;
    fn session_will_prompt_on_exit(&self) -> bool;
    fn replay_non_empty_session(&self, announce: bool);
    fn is_dev(&self) -> bool;
    fn set_working_mode_repl(&self) -> Result<()>;
    fn dev_usage_snapshot(&self) -> TokenUsage;
    fn input_summary(&self, text: &str) -> String;
    fn status_fields(&self) -> TabStatusFields;
    fn try_status_fields(&self) -> Option<TabStatusFields>;
    fn fork_chat_tab(&self) -> Arc<dyn TuiContext>;
    fn fork_code_context(&self) -> Arc<dyn TuiContext>;
    fn use_session(&self, name: Option<&str>) -> Result<()>;
    fn apply_start(&self) -> Result<()>;
    fn apply_start_agent(&self) -> Result<()>;
    fn exit_session(&self) -> Result<()>;
    fn plan_quit(&self, kind: QuitKind) -> Result<Box<dyn TuiQuitPlan>>;
    fn take_chat_log_dir(&self) -> Option<PathBuf>;

    fn manage_attachments(&self, abort_signal: AbortSignal) -> TuiFuture<'_, Result<()>>;
    fn run_repl_command_flow(
        &self,
        abort_signal: AbortSignal,
        line: &str,
    ) -> TuiFuture<'_, Result<TuiFlow>>;
    fn run_plain_command(&self, abort_signal: AbortSignal, line: &str) -> Result<TuiFlow>;
    fn send_message(&self, abort_signal: AbortSignal, text: &str) -> TuiFuture<'_, Result<()>>;
    fn complete_line(&self, line: &str, byte_pos: usize) -> Option<Vec<CompletionCandidate>>;
    fn enter_dev_mode(&self) -> TuiFuture<'_, Result<()>>;
    fn set_dev_pilot(&self, pilot: &str);
    fn resume_plan_if_needed(&self) -> Result<bool>;
    fn resume_build_if_needed(&self) -> Result<()>;
    fn start_pilot_session(
        &self,
        abort_signal: AbortSignal,
        pilot: &str,
        kickoff: String,
    ) -> TuiFuture<'_, Result<()>>;
    fn sync_new_feature(&self) -> Result<()>;

    #[cfg(test)]
    fn agent_name_for_test(&self) -> Option<String>;
    #[cfg(test)]
    fn use_agent_for_test(&self, name: &str) -> Result<()>;
}
