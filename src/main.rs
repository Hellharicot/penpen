#![cfg_attr(test, allow(clippy::field_reassign_with_default))]

mod acp;
mod chat;
mod cli;
mod client;
mod completion;
mod config;
mod first_run;
mod function;
mod harness;
mod model_picker;
mod render;
mod repl;
mod tui;
mod utils;

use crate::chat::AppContext;
use crate::chat::Attachments;
use crate::chat::Conversation;
use crate::chat::Input;
use crate::chat::is_internal_agent_name;
use crate::chat::list_agents;
use crate::cli::{Cli, Command};
use crate::client::list_models;
use crate::client::set_debug;
use crate::config::WorkingMode;
use crate::config::ensure_parent_exists;
use crate::config::load_env_file;
use crate::config::log_config;
use crate::render::render_error;
use crate::utils::{
    CANNOT_ASK, CODE_NEEDS_TERMINAL, IS_STDIN_TERMINAL, IS_STDOUT_TERMINAL, create_abort_signal,
    get_env_name,
};

use crate::harness::tools::HarnessTools;
use anyhow::{Result, bail};
use clap::{CommandFactory, Parser};
use clap_complete::CompleteEnv;
use simplelog::{ConfigBuilder, LevelFilter, WriteLogger, format_description};
use std::env;
use std::sync::Arc;

#[tokio::main]
async fn main() -> Result<()> {
    // Conversations, keys and logs are personal data: no other user of the machine reads them.
    crate::config::paths::make_own_folders_private()?;
    load_env_file()?;
    // Answers the shell and exits, when it is asking for completions.
    CompleteEnv::with_factory(Cli::command).complete();
    let cli = Cli::parse();
    if let Some(Command::Acp) = cli.command {
        setup_logger()?;
        let write_summary = Arc::new(|dir: &std::path::Path| {
            if let Err(err) = crate::harness::activity::write_summary(dir) {
                log::warn!("Could not write chat activity summary: {err:#}");
            }
        });
        let served = crate::acp::serve(Arc::new(HarnessTools), write_summary).await;
        // They would outlive PenPen.
        drop(crate::harness::lsp::ServersGuard);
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
        crate::utils::ui::note(crate::utils::ui::Kind::Warning, CANNOT_ASK);
    }
    setup_logger()?;
    if cli.sync_models {
        return model_picker::choose_models().await;
    }
    first_run::ensure_clients().await?;
    let legacy = crate::chat::legacy_agent_files();
    if !legacy.is_empty() {
        let dir = crate::config::paths::config_dir();
        let title = format!(
            "PenPen no longer reads these legacy files of '{}' \
             (see docs/chat.md and docs/code-mode.md):",
            dir.display()
        );
        crate::utils::ui::note(crate::utils::ui::Kind::Warning, &title);
        for found in legacy {
            crate::utils::ui::text(&format!("  {found}"));
        }
    }
    let working_mode = match cli.code {
        true => WorkingMode::Dev,
        false => WorkingMode::Repl,
    };
    let config = AppContext::new(Conversation::init(working_mode, is_query)?)
        .with_native_tools(Arc::new(HarnessTools));
    if let Err(err) = run(config, cli, first_message).await {
        render_error(err);
        std::process::exit(1);
    }
    Ok(())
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
        config.conversation.write().use_session(Some(name))?;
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
            config.conversation.write().use_agent(name)?;
        }
    }
    if cli.list_sessions {
        let sessions = config.conversation.read().list_sessions().join("\n");
        println!("{sessions}");
        return Ok(());
    }
    if let Some(model_id) = &cli.model {
        config.conversation.write().set_model(model_id)?;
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
        Attachments::attach(&config, cli.file, abort_signal).await?;
        if first_message.is_none() {
            println!("They go with your next message.");
        }
    }
    config.conversation.write().apply_start()?;
    if *IS_STDIN_TERMINAL && *IS_STDOUT_TERMINAL {
        return crate::tui::run(&config, cli.code, first_message).await;
    }
    if cli.code {
        bail!("{CODE_NEEDS_TERMINAL}");
    }
    if let Some(text) = first_message {
        let input = Input::from_str(&config, &text, None);
        crate::utils::ui::say!(Dim, ">> {}", input.summary());
        if let Err(err) = crate::repl::send_message(&config, create_abort_signal(), &text).await {
            render_error(err);
        }
        crate::utils::ui::show!();
    }
    let exit_res = config.conversation.write().exit_session();
    if let Some(chat_dir) = crate::chat::take_chat_log_dir_if_enabled(&config.settings.chat)
        && let Err(err) = crate::harness::activity::write_summary(&chat_dir)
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
