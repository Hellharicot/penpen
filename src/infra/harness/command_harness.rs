use super::board::increments;
use super::flow::{entry, phases, pipeline};
use super::runtime::{build, dev_state, pilot, plan, turns};
use super::workspace::{archive, project, setup};
use crate::base::AbortSignal;
use crate::domain::conversation::usage::TokenUsage;
use crate::infra::chat::AppContext;
use crate::infra::commands::{ArchiveEntry, CommandHarness};

use anyhow::Result;
use futures_util::future::LocalBoxFuture;
use std::path::{Path, PathBuf};

/// Production [`CommandHarness`] adapter backed by `infra::harness`.
pub struct HarnessCommandAdapter;

impl CommandHarness for HarnessCommandAdapter {
    fn enter_dev_mode(&self, config: AppContext) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move { entry::enter_dev_mode(&config) })
    }

    fn set_dev_pilot(&self, config: &AppContext, pilot_name: &str) {
        pilot::set_dev_pilot(config, pilot_name);
    }

    fn resume_plan_if_needed(&self, config: &AppContext) -> Result<bool> {
        pipeline::resume_plan_if_needed(config)
    }

    fn resume_build_if_needed(&self, config: &AppContext) -> Result<()> {
        pipeline::resume_build_if_needed(config)
    }

    fn build_is_running(&self) -> bool {
        build::is_running()
    }

    fn plan_is_running(&self) -> bool {
        plan::is_running()
    }

    fn phase_kickoff(&self, phase: &str) -> String {
        phases::phase_kickoff(phase).to_string()
    }

    fn start_pilot_session(
        &self,
        config: AppContext,
        abort_signal: AbortSignal,
        pilot_name: String,
        kickoff: String,
    ) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move {
            pipeline::start_pilot_session(&config, abort_signal, &pilot_name, &kickoff).await
        })
    }

    fn dev_usage_snapshot(&self, config: &AppContext) -> TokenUsage {
        dev_state::dev_state(&config.conversation.read()).usage_snapshot()
    }

    fn record_repo_state(&self) {
        setup::record_repo_state();
    }

    fn plan_specs(
        &self,
        config: AppContext,
        abort_signal: AbortSignal,
        skip_audit: bool,
    ) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move { pipeline::plan_specs(&config, abort_signal, skip_audit).await })
    }

    fn close_pipeline_menu(
        &self,
        config: AppContext,
        abort_signal: AbortSignal,
    ) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move { pipeline::close_pipeline_menu(&config, abort_signal).await })
    }

    fn project_harness_dir(&self) -> Result<PathBuf> {
        project::project_harness_dir()
    }

    fn list_archives(&self) -> Result<Vec<ArchiveEntry>> {
        Ok(archive::list_archives()?
            .into_iter()
            .map(|a| {
                let description = a.description();
                ArchiveEntry {
                    name: a.name,
                    path: a.path,
                    description,
                }
            })
            .collect())
    }

    fn delete_archives(&self, archives: &[ArchiveEntry]) -> Result<()> {
        let owned: Vec<archive::Archive> = archives
            .iter()
            .map(|a| archive::Archive {
                name: a.name.clone(),
                path: a.path.clone(),
            })
            .collect();
        let refs: Vec<&_> = owned.iter().collect();
        archive::delete_archives(&refs)
    }

    fn route_and_run_free_message(
        &self,
        config: AppContext,
        abort_signal: AbortSignal,
        line: String,
    ) -> LocalBoxFuture<'static, Result<()>> {
        Box::pin(
            async move { pipeline::route_and_run_free_message(&config, abort_signal, &line).await },
        )
    }

    fn waiting_count(&self) -> usize {
        turns::waiting().len()
    }

    fn answer_waiting(&self) {
        turns::answer();
    }

    fn sync_new_feature(&self, config: &AppContext) -> Result<()> {
        pipeline::sync_new_feature(config).map(|_| ())
    }

    fn stop_plan(&self) -> bool {
        plan::stop()
    }

    fn stop_build(&self) -> bool {
        build::stop()
    }

    fn has_last_planned(&self, dir: &Path) -> Result<bool> {
        Ok(increments::last_planned(dir)?.is_some())
    }

    fn start_build(&self, config: &AppContext) -> Result<()> {
        pipeline::start_build(config, None)
    }
}
