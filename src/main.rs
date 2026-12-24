#![cfg_attr(
    test,
    expect(
        clippy::field_reassign_with_default,
        reason = "test fixtures commonly mutate fields after Default::default()"
    )
)]

mod base;
mod domain;
mod infra;
mod ui;

use crate::base::{
    CANNOT_ASK, CODE_NEEDS_TERMINAL, IS_STDIN_TERMINAL, IS_STDOUT_TERMINAL, create_abort_signal,
    ensure_parent_exists, get_env_name,
};
use crate::domain::client::SseEvent;
use crate::domain::config::WorkingMode;
use crate::domain::config::settings::{DisplaySettings, Shared};
use crate::domain::conversation::agents::is_internal_agent_name;
use crate::domain::ui_port::{self, Kind, render_error};
use crate::infra::chat::{AppContext, Conversation, ConversationPorts, Input, ReplyRenderer};
use crate::infra::client::{InfraClientRuntime, list_models, set_debug};
use crate::infra::harness::agents::tools::HarnessTools;
use crate::infra::storage::activity::GlobalChatActivityLog;
use crate::infra::storage::agents::{InfraAgentStore, list_agents};
use crate::infra::storage::session::InfraSessionStore;
use crate::infra::storage::tools::InfraToolStore;
use crate::infra::storage::ui_state::UiState;
use crate::infra::storage::watcher::{ConfigFiles, ConfigWatcher};
use crate::infra::storage::{InfraConfigStore, load_env_file, log_config, paths};
use crate::infra::sys::attachments::InfraAttachmentLoader;
use crate::infra::sys::{completion, first_run, model_picker};
use crate::ui::cli::{Cli, Command, Completers, set_completers};
use crate::ui::render::{print_markdown, render_stream};
use crate::ui::terminal::Terminal;
use crate::ui::tui::bridge::LaneProbe;
use crate::ui::tui::runner::{
    HarnessStatus, StoredUiPrefs, TabStatusFields, TuiContext, TuiFlow, TuiFuture, TuiHarness,
    TuiQuitPlan, TuiServices,
};

use anyhow::{Result, bail};
use clap::{CommandFactory, Parser};
use clap_complete::CompleteEnv;
use simplelog::{ConfigBuilder, LevelFilter, WriteLogger, format_description};
use std::env;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
struct TerminalRenderer;

#[async_trait::async_trait]
impl ReplyRenderer for TerminalRenderer {
    fn print_markdown(&self, settings: &DisplaySettings, text: &str) -> Result<()> {
        print_markdown(settings, text)
    }

    async fn render_stream(
        &self,
        rx: tokio::sync::mpsc::UnboundedReceiver<SseEvent>,
        display: &Shared<DisplaySettings>,
        abort_signal: crate::base::AbortSignal,
    ) -> Result<()> {
        render_stream(rx, display, abort_signal).await
    }
}

fn write_activity_summary(dir: &std::path::Path) {
    if let Err(err) = crate::infra::harness::logs::activity::write_summary(dir) {
        log::warn!("Could not write chat activity summary: {err:#}");
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    ui_port::set_ui(Box::new(Terminal));
    set_completers(Completers {
        models: completion::models,
        sessions: completion::sessions,
        agents: completion::agents,
    });
    // Conversations, keys and logs are personal data: no other user of the machine reads them.
    paths::make_own_folders_private()?;
    load_env_file()?;
    // Answers the shell and exits, when it is asking for completions.
    CompleteEnv::with_factory(Cli::command).complete();
    let cli = Cli::parse();
    if let Some(Command::Acp) = cli.command {
        setup_logger()?;
        let write_summary = Arc::new(write_activity_summary);
        let served =
            crate::infra::acp::serve(Arc::new(HarnessTools::default()), write_summary).await;
        // They would outlive PenPen.
        drop(crate::infra::tools::lsp::ServersGuard);
        return served;
    }
    let is_query = cli.is_query();
    if !is_query && !*IS_STDOUT_TERMINAL {
        bail!("PenPen answers in its TUI, which needs a terminal: its output cannot be redirected")
    }
    let first_message = match is_query {
        true => None,
        false => cli.first_message()?,
    };
    if !is_query && !*IS_STDIN_TERMINAL {
        if cli.code {
            bail!("{CODE_NEEDS_TERMINAL}");
        }
        ui_port::note(Kind::Warning, CANNOT_ASK);
    }
    setup_logger()?;
    if cli.sync_models {
        return model_picker::choose_models().await;
    }
    first_run::ensure_clients().await?;
    let working_mode = match cli.code {
        true => WorkingMode::Dev,
        false => WorkingMode::Repl,
    };
    let config = AppContext::new(Conversation::init(
        working_mode,
        is_query,
        ConversationPorts {
            client_runtime: Arc::new(InfraClientRuntime),
            agent_store: Arc::new(InfraAgentStore),
            session_store: Arc::new(InfraSessionStore),
            config_store: Arc::new(InfraConfigStore),
            tool_store: Arc::new(InfraToolStore),
            tool_runtime: Arc::new(crate::infra::tools::InfraToolRuntime),
            system_env: Arc::new(crate::infra::sys::InfraSystemEnv),
        },
    )?)
    .with_native_tools(Arc::new(HarnessTools::with_release_hook(
        crate::infra::harness::flow::pipeline::wake_build_on_release,
    )))
    .with_renderer(Arc::new(TerminalRenderer))
    .with_activity_log(Arc::new(GlobalChatActivityLog))
    .with_attachment_loader(Arc::new(InfraAttachmentLoader));
    if let Err(err) = run(config, cli, first_message).await {
        render_error(err);
        std::process::exit(1);
    }
    Ok(())
}

#[derive(Debug)]
struct MainTuiContext(AppContext);

struct MainTuiQuitPlan {
    context: AppContext,
    plan: crate::infra::chat::ConversationQuitPlan,
}

impl TuiQuitPlan for MainTuiQuitPlan {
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

fn to_tui_flow(flow: crate::infra::commands::Flow) -> TuiFlow {
    match flow {
        crate::infra::commands::Flow::Continue => TuiFlow::Continue,
        crate::infra::commands::Flow::Silent => TuiFlow::Silent,
        crate::infra::commands::Flow::Quit(kind) => TuiFlow::Quit(kind),
    }
}

impl TuiContext for MainTuiContext {
    fn settings(&self) -> &crate::domain::config::settings::Settings {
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
        let display_name = {
            let conv = self.0.conversation.read();
            conv.session
                .as_ref()
                .filter(|session| !session.is_empty())
                .map(|session| session.display_name().to_string())
        };
        let Some(name) = display_name else {
            return;
        };
        if announce {
            ui_port::say!(Done, "Session: {name}.");
        }
        let conv = self.0.conversation.read();
        if let Some(session) = &conv.session
            && !session.is_empty()
        {
            session.replay_history();
        }
    }

    fn is_dev(&self) -> bool {
        self.0.conversation.read().working_mode.is_dev()
    }

    fn set_working_mode_repl(&self) -> Result<()> {
        self.0.set_working_mode(WorkingMode::Repl)
    }

    fn dev_usage_snapshot(&self) -> crate::domain::conversation::usage::TokenUsage {
        crate::infra::harness::runtime::dev_state::dev_state(&self.0.conversation.read())
            .usage_snapshot()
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

    fn plan_quit(
        &self,
        kind: crate::domain::session::state::QuitKind,
    ) -> Result<Box<dyn TuiQuitPlan>> {
        let plan = self.0.conversation.read().plan_conversation_quit(kind)?;
        Ok(Box::new(MainTuiQuitPlan {
            context: self.0.clone(),
            plan,
        }))
    }

    fn take_chat_log_dir(&self) -> Option<std::path::PathBuf> {
        self.0.take_chat_log_dir()
    }

    fn manage_attachments(
        &self,
        abort_signal: crate::base::AbortSignal,
    ) -> TuiFuture<'_, Result<()>> {
        Box::pin(
            async move { crate::infra::commands::manage_attachments(&self.0, abort_signal).await },
        )
    }

    fn run_repl_command_flow(
        &self,
        abort_signal: crate::base::AbortSignal,
        line: &str,
    ) -> TuiFuture<'_, Result<TuiFlow>> {
        let line = line.to_string();
        Box::pin(async move {
            crate::infra::commands::run_repl_command_flow(
                &self.0,
                abort_signal,
                Arc::new(MainCommandHarness),
                &line,
            )
            .await
            .map(to_tui_flow)
        })
    }

    fn run_plain_command(
        &self,
        abort_signal: crate::base::AbortSignal,
        line: &str,
    ) -> Result<TuiFlow> {
        crate::infra::commands::run_plain_command(
            &self.0,
            abort_signal,
            Arc::new(MainCommandHarness),
            line,
        )
        .map(to_tui_flow)
    }

    fn send_message(
        &self,
        abort_signal: crate::base::AbortSignal,
        text: &str,
    ) -> TuiFuture<'_, Result<()>> {
        let text = text.to_string();
        Box::pin(async move {
            crate::infra::commands::send_message(&self.0, abort_signal, &MainCommandHarness, &text)
                .await
        })
    }

    fn complete_line(
        &self,
        line: &str,
        byte_pos: usize,
    ) -> Option<Vec<crate::domain::commands::completion::CompletionCandidate>> {
        let conv = self.0.conversation.try_read()?;
        Some(crate::infra::commands::complete_line(
            &conv,
            line,
            byte_pos,
            &|| crate::infra::harness::workspace::project::project_harness_dir().ok(),
        ))
    }

    fn enter_dev_mode(&self) -> TuiFuture<'_, Result<()>> {
        Box::pin(async move { crate::infra::harness::enter_dev_mode(&self.0).await })
    }

    fn set_dev_pilot(&self, pilot: &str) {
        crate::infra::harness::set_dev_pilot(&self.0, pilot);
    }

    fn resume_plan_if_needed(&self) -> Result<bool> {
        crate::infra::harness::flow::pipeline::resume_plan_if_needed(&self.0)
    }

    fn resume_build_if_needed(&self) -> Result<()> {
        crate::infra::harness::flow::pipeline::resume_build_if_needed(&self.0)
    }

    fn start_pilot_session(
        &self,
        abort_signal: crate::base::AbortSignal,
        pilot: &str,
        kickoff: String,
    ) -> TuiFuture<'_, Result<()>> {
        let pilot = pilot.to_string();
        Box::pin(async move {
            crate::infra::harness::flow::pipeline::start_pilot_session(
                &self.0,
                abort_signal,
                &pilot,
                &kickoff,
            )
            .await
        })
    }

    fn sync_new_feature(&self) -> Result<()> {
        crate::infra::harness::flow::pipeline::sync_new_feature(&self.0).map(|_| ())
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
    Arc::new(MainTuiContext(context))
}

struct MainCommandHarness;

impl crate::infra::commands::CommandHarness for MainCommandHarness {
    fn enter_dev_mode(
        &self,
        config: AppContext,
    ) -> futures_util::future::LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move { crate::infra::harness::enter_dev_mode(&config).await })
    }

    fn set_dev_pilot(&self, config: &AppContext, pilot: &str) {
        crate::infra::harness::set_dev_pilot(config, pilot);
    }

    fn resume_plan_if_needed(&self, config: &AppContext) -> Result<bool> {
        crate::infra::harness::flow::pipeline::resume_plan_if_needed(config)
    }

    fn resume_build_if_needed(&self, config: &AppContext) -> Result<()> {
        crate::infra::harness::flow::pipeline::resume_build_if_needed(config)
    }

    fn build_is_running(&self) -> bool {
        crate::infra::harness::runtime::build::is_running()
    }

    fn plan_is_running(&self) -> bool {
        crate::infra::harness::runtime::plan::is_running()
    }

    fn phase_kickoff(&self, phase: &str) -> String {
        crate::infra::harness::phase_kickoff(phase).to_string()
    }

    fn start_pilot_session(
        &self,
        config: AppContext,
        abort_signal: crate::base::AbortSignal,
        pilot: String,
        kickoff: String,
    ) -> futures_util::future::LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move {
            crate::infra::harness::flow::pipeline::start_pilot_session(
                &config,
                abort_signal,
                &pilot,
                &kickoff,
            )
            .await
        })
    }

    fn dev_usage_snapshot(
        &self,
        config: &AppContext,
    ) -> crate::domain::conversation::usage::TokenUsage {
        crate::infra::harness::runtime::dev_state::dev_state(&config.conversation.read())
            .usage_snapshot()
    }

    fn record_repo_state(&self) {
        crate::infra::harness::record_repo_state();
    }

    fn plan_specs(
        &self,
        config: AppContext,
        abort_signal: crate::base::AbortSignal,
        skip_audit: bool,
    ) -> futures_util::future::LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move {
            crate::infra::harness::flow::pipeline::plan_specs(&config, abort_signal, skip_audit)
                .await
        })
    }

    fn close_pipeline_menu(
        &self,
        config: AppContext,
        abort_signal: crate::base::AbortSignal,
    ) -> futures_util::future::LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move {
            crate::infra::harness::flow::pipeline::close_pipeline_menu(&config, abort_signal).await
        })
    }

    fn project_harness_dir(&self) -> Result<std::path::PathBuf> {
        crate::infra::harness::workspace::project::project_harness_dir()
    }

    fn list_archives(&self) -> Result<Vec<crate::infra::commands::ArchiveEntry>> {
        Ok(crate::infra::harness::workspace::archive::list_archives()?
            .into_iter()
            .map(|a| {
                let description = a.description();
                crate::infra::commands::ArchiveEntry {
                    name: a.name,
                    path: a.path,
                    description,
                }
            })
            .collect())
    }

    fn delete_archives(&self, archives: &[crate::infra::commands::ArchiveEntry]) -> Result<()> {
        let owned: Vec<crate::infra::harness::workspace::archive::Archive> = archives
            .iter()
            .map(|a| crate::infra::harness::workspace::archive::Archive {
                name: a.name.clone(),
                path: a.path.clone(),
            })
            .collect();
        let refs: Vec<&_> = owned.iter().collect();
        crate::infra::harness::workspace::archive::delete_archives(&refs)
    }

    fn route_and_run_free_message(
        &self,
        config: AppContext,
        abort_signal: crate::base::AbortSignal,
        line: String,
    ) -> futures_util::future::LocalBoxFuture<'static, Result<()>> {
        Box::pin(async move {
            crate::infra::harness::flow::pipeline::route_and_run_free_message(
                &config,
                abort_signal,
                &line,
            )
            .await
        })
    }

    fn waiting_count(&self) -> usize {
        crate::infra::harness::runtime::turns::waiting().len()
    }

    fn answer_waiting(&self) {
        crate::infra::harness::runtime::turns::answer();
    }

    fn sync_new_feature(&self, config: &AppContext) -> Result<()> {
        crate::infra::harness::flow::pipeline::sync_new_feature(config).map(|_| ())
    }

    fn stop_plan(&self) -> bool {
        crate::infra::harness::runtime::plan::stop()
    }

    fn stop_build(&self) -> bool {
        crate::infra::harness::runtime::build::stop()
    }

    fn has_last_planned(&self, dir: &std::path::Path) -> Result<bool> {
        Ok(crate::infra::harness::board::increments::last_planned(dir)?.is_some())
    }

    fn start_build(&self, config: &AppContext) -> Result<()> {
        crate::infra::harness::flow::pipeline::start_build(config, None)
    }
}

struct MainTuiHarness;

impl LaneProbe for MainTuiHarness {
    fn current_lane(&self) -> crate::domain::harness::lane::Lane {
        crate::infra::harness::lane::current()
    }

    fn build_in_review(&self) -> bool {
        crate::infra::harness::runtime::lanes::build_in_review()
    }

    fn global_prompts(&self) -> bool {
        crate::infra::harness::runtime::lanes::global_prompts()
    }
}

impl TuiHarness for MainTuiHarness {
    fn build_is_running(&self) -> bool {
        crate::infra::harness::runtime::build::is_running()
    }

    fn phase_kickoff(&self, phase: &str) -> &'static str {
        crate::infra::harness::phase_kickoff(phase)
    }

    fn record_repo_state(&self) {
        crate::infra::harness::record_repo_state();
    }

    fn stop_lanes(&self) {
        crate::infra::harness::runtime::plan::stop();
        crate::infra::harness::runtime::build::stop();
    }

    fn trigger_global_abort(&self, abort: &crate::base::AbortSignal) {
        crate::infra::harness::runtime::routing::trigger_global_abort(abort);
    }

    fn status_snapshot(&self, include_progress: bool) -> HarnessStatus {
        let build_active = crate::infra::harness::runtime::build::is_running();
        let in_review = build_active && crate::infra::harness::runtime::lanes::build_in_review();
        HarnessStatus {
            plan_running: crate::infra::harness::runtime::plan::is_running(),
            build_running: build_active && !in_review,
            review_running: in_review,
            progress: include_progress
                .then(crate::infra::harness::flow::progress::current_snapshot)
                .flatten(),
        }
    }

    fn print_exit_summaries(
        &self,
        settings: &crate::domain::config::settings::Settings,
        take_chat_log_dir: &dyn Fn() -> Option<std::path::PathBuf>,
    ) {
        let last_archive = crate::infra::harness::logs::activity::take_last_log_dir();
        let has_new_log = crate::infra::harness::logs::activity::take_logged_this_run();
        let code_enabled =
            crate::infra::harness::logs::activity::activity_log_enabled(&settings.harness);
        if let Some(dir) = crate::infra::harness::logs::activity::resolve_exit_log_dir(
            code_enabled,
            has_new_log,
            crate::infra::harness::workspace::project::project_harness_dir().ok(),
            last_archive,
        ) {
            crate::infra::harness::logs::activity::print_and_save_summary(&dir);
        }
        if let Some(chat_dir) = take_chat_log_dir() {
            crate::infra::harness::logs::activity::print_and_save_summary(&chat_dir);
        }
    }
}

fn tui_services() -> TuiServices {
    TuiServices {
        history_file: paths::history_file(),
        start_watcher: Arc::new(|settings| {
            let files = ConfigFiles {
                config: paths::config_file(),
                clients: paths::clients_file(),
            };
            Box::new(ConfigWatcher::start(files, settings.clone()))
        }),
        load_ui_prefs: Arc::new(|| {
            let s = UiState::load(&paths::ui_state_file());
            StoredUiPrefs {
                show_thinking: s.show_thinking,
                show_tools: s.show_tools,
                show_progress: s.show_progress,
                split: s.split,
                mouse: s.mouse,
            }
        }),
        save_ui_prefs: Arc::new(|patch| {
            UiState::update_file(&paths::ui_state_file(), |state| {
                if let Some(v) = patch.show_thinking {
                    state.show_thinking = Some(v);
                }
                if let Some(v) = patch.show_tools {
                    state.show_tools = Some(v);
                }
                if let Some(v) = patch.show_progress {
                    state.show_progress = Some(v);
                }
                if let Some(v) = patch.split {
                    state.split = Some(v);
                }
                if let Some(v) = patch.mouse {
                    state.mouse = Some(v);
                }
            })
            .map(|_| ())
        }),
        copy_text: Arc::new(crate::infra::sys::set_text),
        find_editor: Arc::new(crate::infra::sys::editor::editor),
        sync_models: Arc::new(|settings| {
            Box::pin(async move { model_picker::sync_on_startup(&settings).await })
        }),
        extract_at_mentions: Arc::new(crate::infra::sys::files::extract_at_mention_paths),
        complete_at_mention: Arc::new(crate::infra::commands::complete_at_mention),
        complete_inline_path: Arc::new(crate::infra::commands::complete_inline_path),
        harness: Arc::new(MainTuiHarness),
    }
}

async fn run(config: AppContext, cli: Cli, first_message: Option<String>) -> Result<()> {
    let abort_signal = create_abort_signal();

    if cli.list_models {
        let models = list_models(&config.settings.providers.read());
        for model in models.iter().filter(|v| v.is_active()) {
            println!("{}", model.id());
        }
        return Ok(());
    }
    if cli.list_agents {
        let agents = list_agents().join("\n");
        println!("{agents}");
        return Ok(());
    }

    set_debug(cli.debug);

    // `penpen -s` without a name is a no-op since CHAT always starts in a session.
    // A new/empty session takes `-a`/`--prompt`; one that has messages keeps its own.
    if let Some(Some(name)) = &cli.session
        && name != "temp"
    {
        config.use_session(Some(name))?;
    }
    let session_empty = config
        .conversation
        .read()
        .session
        .as_ref()
        .is_none_or(|s| s.is_empty());
    if session_empty {
        if let Some(prompt) = &cli.prompt {
            config.conversation.write().use_prompt(prompt)?;
        } else if let Some(name) = &cli.agent {
            if is_internal_agent_name(name) {
                bail!("`{name}` belongs to CODE mode: its agents only run there");
            }
            let loader = config.conversation.read().agent_loader();
            let agent = loader.load(name)?;
            config.conversation.write().use_agent_obj(agent)?;
        }
    }
    if cli.list_sessions {
        let sessions = config.conversation.read().list_sessions().join("\n");
        println!("{sessions}");
        return Ok(());
    }
    if let Some(model_id) = &cli.model {
        config.set_model(model_id)?;
    }
    if cli.no_stream {
        config.settings.run.write().stream = false;
    }
    if cli.info {
        let info = config.conversation.read().info()?;
        println!("{info}");
        return Ok(());
    }
    if !cli.file.is_empty() {
        crate::infra::chat::attach(&config, cli.file, abort_signal).await?;
        if first_message.is_none() {
            println!("They go with your next message.");
        }
    }
    config.apply_start()?;
    if *IS_STDIN_TERMINAL && *IS_STDOUT_TERMINAL {
        return crate::ui::tui::run(tui_context(config), cli.code, first_message, tui_services())
            .await;
    }
    if cli.code {
        bail!("{CODE_NEEDS_TERMINAL}");
    }
    if let Some(text) = first_message {
        let input = Input::from_str(&config, &text, None);
        ui_port::say!(Dim, ">> {}", input.summary());
        if let Err(err) = crate::infra::commands::send_message(
            &config,
            create_abort_signal(),
            &MainCommandHarness,
            &text,
        )
        .await
        {
            render_error(err);
        }
        ui_port::show!();
    }
    let exit_res = config.conversation.write().exit_session();
    if let Some(chat_dir) = config.take_chat_log_dir()
        && let Err(err) = crate::infra::harness::logs::activity::write_summary(&chat_dir)
    {
        log::warn!("Could not write chat activity summary: {err:#}");
    }
    exit_res?;
    Ok(())
}

fn setup_logger() -> Result<()> {
    let Some((log_level, log_path)) = log_config() else {
        return Ok(());
    };
    let crate_name = env!("CARGO_CRATE_NAME");
    let log_filter = env::var(get_env_name("log_filter")).unwrap_or_else(|_| crate_name.into());
    let config = ConfigBuilder::new()
        .add_filter_allow(log_filter)
        .set_time_format_custom(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .set_thread_level(LevelFilter::Off)
        .build();
    ensure_parent_exists(&log_path)?;
    let log_file = std::fs::File::create(log_path)?;
    WriteLogger::init(log_level, config, log_file)?;
    Ok(())
}
