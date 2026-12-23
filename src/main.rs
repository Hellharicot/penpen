#![cfg_attr(
    test,
    expect(
        clippy::field_reassign_with_default,
        reason = "test fixtures commonly mutate fields after Default::default()"
    )
)]

mod base;
mod chat;
mod commands;
mod domain;
mod harness;
mod infra;
mod ui;

use crate::base::{
    CANNOT_ASK, CODE_NEEDS_TERMINAL, IS_STDIN_TERMINAL, IS_STDOUT_TERMINAL, create_abort_signal,
    ensure_parent_exists, get_env_name,
};
use crate::chat::{AppContext, Conversation, Input};
use crate::domain::config::WorkingMode;
use crate::domain::conversation::agents::is_internal_agent_name;
use crate::domain::ui_port::{self, Kind, render_error};
use crate::harness::agents::tools::HarnessTools;
use crate::infra::client::{InfraClientRuntime, list_models, set_debug};
use crate::infra::storage::activity::GlobalChatActivityLog;
use crate::infra::storage::agents::{InfraAgentStore, list_agents};
use crate::infra::storage::attachments::InfraAttachmentLoader;
use crate::infra::storage::session::InfraSessionStore;
use crate::infra::storage::tools::InfraToolStore;
use crate::infra::storage::ui_state::UiState;
use crate::infra::storage::watcher::{ConfigFiles, ConfigWatcher};
use crate::infra::storage::{InfraConfigStore, load_env_file, log_config, paths};
use crate::infra::sys::{completion, first_run, model_picker};
use crate::ui::cli::{Cli, Command, Completers, set_completers};
use crate::ui::render::TerminalRenderer;
use crate::ui::terminal::Terminal;
use crate::ui::tui::runner::{StoredUiPrefs, TuiServices};

use anyhow::{Result, bail};
use clap::{CommandFactory, Parser};
use clap_complete::CompleteEnv;
use simplelog::{ConfigBuilder, LevelFilter, WriteLogger, format_description};
use std::env;
use std::sync::Arc;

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
        let write_summary = Arc::new(|dir: &std::path::Path| {
            if let Err(err) = crate::harness::logs::activity::write_summary(dir) {
                log::warn!("Could not write chat activity summary: {err:#}");
            }
        });
        let served = crate::infra::acp::serve(Arc::new(HarnessTools), write_summary).await;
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
        Arc::new(InfraClientRuntime),
        Arc::new(InfraAgentStore),
        Arc::new(InfraSessionStore),
        Arc::new(InfraConfigStore),
        Arc::new(InfraToolStore),
        Arc::new(crate::infra::tools::InfraToolRuntime),
        Arc::new(crate::infra::sys::InfraSystemEnv),
    )?)
    .with_native_tools(Arc::new(HarnessTools))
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
        crate::chat::attach(&config, cli.file, abort_signal).await?;
        if first_message.is_none() {
            println!("They go with your next message.");
        }
    }
    config.apply_start()?;
    if *IS_STDIN_TERMINAL && *IS_STDOUT_TERMINAL {
        return crate::ui::tui::run(&config, cli.code, first_message, tui_services()).await;
    }
    if cli.code {
        bail!("{CODE_NEEDS_TERMINAL}");
    }
    if let Some(text) = first_message {
        let input = Input::from_str(&config, &text, None);
        ui_port::say!(Dim, ">> {}", input.summary());
        if let Err(err) = crate::commands::send_message(&config, create_abort_signal(), &text).await
        {
            render_error(err);
        }
        ui_port::show!();
    }
    let exit_res = config.conversation.write().exit_session();
    if let Some(chat_dir) = config.take_chat_log_dir()
        && let Err(err) = crate::harness::logs::activity::write_summary(&chat_dir)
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
