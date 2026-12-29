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
};
use crate::domain::client::SseEvent;
use crate::domain::config::WorkingMode;
use crate::domain::config::settings::{DisplaySettings, Shared};
use crate::domain::conversation::agents::is_internal_agent_name;
use crate::domain::ui_port::{self, Kind, render_error};
use crate::infra::chat::{AppContext, Conversation, ConversationPorts, Input, ReplyRenderer};
use crate::infra::client::{InfraClientRuntime, list_models, set_debug};
use crate::infra::harness::agents::tools::HarnessTools;
use crate::infra::harness::command_harness::HarnessCommandAdapter;
use crate::infra::harness::logs::activity::write_summary_or_warn;
use crate::infra::harness::tui_host::{InfraTuiHarness, tui_context};
use crate::infra::storage::activity::GlobalChatActivityLog;
use crate::infra::storage::agents::{InfraAgentStore, list_agents};
use crate::infra::storage::session::InfraSessionStore;
use crate::infra::storage::tools::InfraToolStore;
use crate::infra::storage::ui_state::UiState;
use crate::infra::storage::watcher::{ConfigFiles, ConfigWatcher};
use crate::infra::storage::{InfraConfigStore, load_env_file, paths, setup_logger};
use crate::infra::sys::attachments::InfraAttachmentLoader;
use crate::infra::sys::{completion, first_run, model_picker};
use crate::ui::cli::{Cli, Command, Completers, set_completers};
use crate::ui::render::{print_markdown, render_stream};
use crate::ui::terminal::Terminal;
use crate::ui::tui::runner::{StoredUiPrefs, TuiServices};

use anyhow::{Result, bail};
use clap::{CommandFactory, Parser};
use clap_complete::CompleteEnv;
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
        let write_summary = Arc::new(write_summary_or_warn);
        let served =
            crate::infra::acp::serve(Arc::new(HarnessTools::default()), write_summary).await;
        // They would outlive PenPen.
        crate::infra::tools::lsp::ServersGuard::clear_lane();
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
        harness: Arc::new(InfraTuiHarness),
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
            &HarnessCommandAdapter,
            &text,
        )
        .await
        {
            render_error(err);
        }
        ui_port::show!();
    }
    let exit_res = config.conversation.write().exit_session();
    if let Some(chat_dir) = config.take_chat_log_dir() {
        write_summary_or_warn(&chat_dir);
    }
    exit_res?;
    Ok(())
}
