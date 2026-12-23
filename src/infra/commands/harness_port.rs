//! Host port for CODE-mode harness operations invoked by `infra/commands/`, keeping
//! `infra/commands/` decoupled from `infra/harness/`.
use crate::base::AbortSignal;
use crate::domain::conversation::usage::TokenUsage;
use crate::infra::chat::AppContext;

use anyhow::Result;
use futures_util::future::LocalBoxFuture;

use std::path::{Path, PathBuf};

/// Summary of an archived CODE-mode run displayed by `:archive delete`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub name: String,
    pub path: PathBuf,
    pub description: String,
}

/// CODE-mode harness operations injected into REPL commands from the composition root.
pub trait CommandHarness: Send + Sync + 'static {
    fn enter_dev_mode(&self, config: AppContext) -> LocalBoxFuture<'static, Result<()>>;
    fn set_dev_pilot(&self, config: &AppContext, pilot: &str);
    fn resume_plan_if_needed(&self, config: &AppContext) -> Result<bool>;
    fn resume_build_if_needed(&self, config: &AppContext) -> Result<()>;
    fn build_is_running(&self) -> bool;
    fn plan_is_running(&self) -> bool;
    fn phase_kickoff(&self, phase: &str) -> String;
    fn start_pilot_session(
        &self,
        config: AppContext,
        abort_signal: AbortSignal,
        pilot: String,
        kickoff: String,
    ) -> LocalBoxFuture<'static, Result<()>>;
    fn dev_usage_snapshot(&self, config: &AppContext) -> TokenUsage;
    fn record_repo_state(&self);
    fn plan_specs(
        &self,
        config: AppContext,
        abort_signal: AbortSignal,
        skip_audit: bool,
    ) -> LocalBoxFuture<'static, Result<()>>;
    fn close_pipeline_menu(
        &self,
        config: AppContext,
        abort_signal: AbortSignal,
    ) -> LocalBoxFuture<'static, Result<()>>;
    fn project_harness_dir(&self) -> Result<PathBuf>;
    fn list_archives(&self) -> Result<Vec<ArchiveEntry>>;
    fn delete_archives(&self, archives: &[ArchiveEntry]) -> Result<()>;
    fn route_and_run_free_message(
        &self,
        config: AppContext,
        abort_signal: AbortSignal,
        line: String,
    ) -> LocalBoxFuture<'static, Result<()>>;
    fn waiting_count(&self) -> usize;
    fn answer_waiting(&self);
    fn sync_new_feature(&self, config: &AppContext) -> Result<()>;
    fn stop_plan(&self) -> bool;
    fn stop_build(&self) -> bool;
    fn has_last_planned(&self, dir: &Path) -> Result<bool>;
    fn start_build(&self, config: &AppContext) -> Result<()>;
}

/// No-op [`CommandHarness`] for unit tests that do not exercise CODE-mode commands.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct NoCommandHarness;

#[cfg(test)]
impl CommandHarness for NoCommandHarness {
    fn enter_dev_mode(&self, _config: AppContext) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn set_dev_pilot(&self, _config: &AppContext, _pilot: &str) {}

    fn resume_plan_if_needed(&self, _config: &AppContext) -> Result<bool> {
        Ok(false)
    }

    fn resume_build_if_needed(&self, _config: &AppContext) -> Result<()> {
        Ok(())
    }

    fn build_is_running(&self) -> bool {
        false
    }

    fn plan_is_running(&self) -> bool {
        false
    }

    fn phase_kickoff(&self, _phase: &str) -> String {
        String::new()
    }

    fn start_pilot_session(
        &self,
        _config: AppContext,
        _abort_signal: AbortSignal,
        _pilot: String,
        _kickoff: String,
    ) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn dev_usage_snapshot(&self, _config: &AppContext) -> TokenUsage {
        TokenUsage::default()
    }

    fn record_repo_state(&self) {}

    fn plan_specs(
        &self,
        _config: AppContext,
        _abort_signal: AbortSignal,
        _skip_audit: bool,
    ) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn close_pipeline_menu(
        &self,
        _config: AppContext,
        _abort_signal: AbortSignal,
    ) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn project_harness_dir(&self) -> Result<PathBuf> {
        anyhow::bail!("no command harness configured")
    }

    fn list_archives(&self) -> Result<Vec<ArchiveEntry>> {
        Ok(Vec::new())
    }

    fn delete_archives(&self, _archives: &[ArchiveEntry]) -> Result<()> {
        Ok(())
    }

    fn route_and_run_free_message(
        &self,
        _config: AppContext,
        _abort_signal: AbortSignal,
        _line: String,
    ) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn waiting_count(&self) -> usize {
        0
    }

    fn answer_waiting(&self) {}

    fn sync_new_feature(&self, _config: &AppContext) -> Result<()> {
        Ok(())
    }

    fn stop_plan(&self) -> bool {
        false
    }

    fn stop_build(&self) -> bool {
        false
    }

    fn has_last_planned(&self, _dir: &Path) -> Result<bool> {
        Ok(false)
    }

    fn start_build(&self, _config: &AppContext) -> Result<()> {
        Ok(())
    }
}
