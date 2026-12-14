#![cfg_attr(test, allow(clippy::field_reassign_with_default))]

mod chat;
mod cli;
mod client;
mod completion;
mod config;
mod first_run;
mod function;
mod harness;
mod rag;
mod render;
mod repl;
mod utils;

use crate::chat::AppContext;
use crate::chat::Attachments;
use crate::chat::Conversation;
use crate::chat::TEMP_SESSION_NAME;
use crate::chat::list_agents;
use crate::cli::Cli;
use crate::client::ModelType;
use crate::client::list_models;
use crate::client::set_debug;
use crate::client::sync_models;
use crate::config::WorkingMode;
use crate::config::ensure_parent_exists;
use crate::config::load_env_file;
use crate::config::log_config;
use crate::render::render_error;
use crate::repl::Repl;
use crate::utils::{
    AbortSignal, IS_STDOUT_TERMINAL, abortable_run_with_spinner, create_abort_signal, get_env_name,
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
    load_env_file()?;
    // Answers the shell and exits, when it is asking for completions.
    CompleteEnv::with_factory(Cli::command).complete();
    let cli = Cli::parse();
    let is_query = cli.is_query();
    if !is_query && !*IS_STDOUT_TERMINAL {
        bail!("PenPen answers in its REPL, which needs a terminal: its output cannot be redirected")
    }
    let first_message = match is_query {
        true => None,
        false => cli.first_message()?,
    };
    setup_logger()?;
    first_run::ensure_config_file().await?;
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

    if cli.sync_models {
        return sync_client_models(&config, abort_signal).await;
    }

    if cli.list_models {
        for model in list_models(&config.settings.providers.read(), ModelType::Chat) {
            println!("{}", model.id());
        }
        return Ok(());
    }
    if cli.list_roles {
        let roles = Conversation::list_roles().join("\n");
        println!("{roles}");
        return Ok(());
    }
    if cli.list_agents {
        let agents = list_agents().join("\n");
        println!("{agents}");
        return Ok(());
    }
    if cli.list_rags {
        let rags = Conversation::list_rags().join("\n");
        println!("{rags}");
        return Ok(());
    }

    set_debug(cli.debug);

    if let Some(agent) = &cli.agent {
        let session = cli.session.as_ref().map(|v| match v {
            Some(v) => v.as_str(),
            None => TEMP_SESSION_NAME,
        });
        if !cli.agent_variable.is_empty() {
            config.conversation.write().agent_variables = Some(
                cli.agent_variable
                    .chunks(2)
                    .map(|v| (v[0].to_string(), v[1].to_string()))
                    .collect(),
            );
        }

        let ret = Conversation::use_agent(&config, agent, session, abort_signal.clone()).await;
        config.conversation.write().agent_variables = None;
        ret?;
    } else {
        if let Some(prompt) = &cli.prompt {
            config.conversation.write().use_prompt(prompt)?;
        } else if let Some(name) = &cli.role {
            config.conversation.write().use_role(name)?;
        }
        if let Some(session) = &cli.session {
            config
                .conversation
                .write()
                .use_session(session.as_ref().map(|v| v.as_str()))?;
        }
        if let Some(rag) = &cli.rag {
            Conversation::use_rag(&config, Some(rag), abort_signal.clone()).await?;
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
    if cli.rebuild_rag {
        Conversation::rebuild_rag(&config, abort_signal.clone()).await?;
    }
    if !cli.file.is_empty() {
        let attachments = Attachments::load_with_spinner(&config, cli.file, abort_signal).await?;
        config.conversation.write().attachments = Some(attachments);
        if first_message.is_none() {
            println!("They go with your next message.");
        }
    }
    config.conversation.write().apply_prelude()?;
    if cli.code {
        harness::enter_dev_mode(&config).await?;
        if !config.conversation.read().working_mode.is_dev() && first_message.is_some() {
            bail!("CODE mode was not started, so your message was not sent");
        }
    }
    Repl::init(&config)?.run(first_message).await
}

async fn sync_client_models(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
    let settings = config.settings.providers.read().clone();
    let sync = sync_models(&settings);
    let (results, path) = abortable_run_with_spinner(sync, "Listing models", abort_signal).await?;
    for (client, result) in &results {
        match result {
            Ok(count) => println!("✓ {client}: {count} models"),
            Err(err) => println!("✗ {client}: {err:#}"),
        }
    }
    if results.iter().all(|(_, result)| result.is_err()) {
        bail!("No models were updated");
    }
    println!("Saved to '{}'", path.display());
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
