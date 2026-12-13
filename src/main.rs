#![cfg_attr(test, allow(clippy::field_reassign_with_default))]

mod chat;
mod cli;
mod client;
mod config;
mod first_run;
mod function;
mod harness;
mod rag;
mod render;
mod repl;
mod serve;
mod utils;

use crate::chat::AppContext;
use crate::chat::Conversation;
use crate::chat::Input;
use crate::chat::TEMP_SESSION_NAME;
use crate::chat::call_chat_completions;
use crate::chat::call_chat_completions_streaming;
use crate::chat::list_agents;
use crate::cli::Cli;
use crate::client::ModelType;
use crate::client::list_models;
use crate::client::sync_models;
use crate::config::WorkingMode;
use crate::config::ensure_parent_exists;
use crate::config::load_env_file;
use crate::config::log_config;
use crate::render::print_markdown;
use crate::render::render_error;
use crate::repl::Repl;
use crate::utils::{
    AbortSignal, IS_STDOUT_TERMINAL, SHELL, Shell, abortable_run_with_spinner,
    append_to_shell_history, color_text, create_abort_signal, dimmed_text, get_env_name,
    read_single_key, run_command, set_text,
};
use log::debug;

use crate::harness::tools::HarnessTools;
use anyhow::{Result, bail};
use clap::Parser;
use inquire::Text;
use simplelog::{ConfigBuilder, LevelFilter, SimpleLogger, WriteLogger, format_description};
use std::sync::Arc;
use std::{env, process};

#[tokio::main]
async fn main() -> Result<()> {
    load_env_file()?;
    let cli = Cli::parse();
    let text = cli.text()?;
    let info_flag = cli.info
        || cli.sync_models
        || cli.list_models
        || cli.list_roles
        || cli.list_agents
        || cli.list_rags
        || cli.list_sessions;
    if cli.code_mode && (cli.serve.is_some() || text.is_some() || !cli.file.is_empty() || info_flag)
    {
        bail!(
            "--code-mode is only available when starting the REPL (no one-shot text, files, --serve or info flags)"
        );
    }
    let working_mode = if cli.serve.is_some() {
        WorkingMode::Serve
    } else if text.is_none() && cli.file.is_empty() {
        if cli.code_mode {
            WorkingMode::Dev
        } else {
            WorkingMode::Repl
        }
    } else {
        WorkingMode::Cmd
    };
    setup_logger(working_mode.is_serve())?;
    first_run::ensure_config_file().await?;
    let config = AppContext::new(Conversation::init(working_mode, info_flag)?)
        .with_native_tools(Arc::new(HarnessTools));
    if let Err(err) = run(config, cli, text).await {
        render_error(err);
        std::process::exit(1);
    }
    Ok(())
}

async fn run(config: AppContext, cli: Cli, text: Option<String>) -> Result<()> {
    let abort_signal = create_abort_signal();

    if cli.sync_models {
        let url = config.settings.providers.read().sync_models_url();
        let sync = sync_models(&url);
        let path = abortable_run_with_spinner(sync, "Fetching models.yaml", abort_signal).await?;
        println!("✓ Fetched '{url}'");
        println!("✓ Updated '{}'", path.display());
        return Ok(());
    }

    if cli.list_models {
        for model in list_models(&config.settings.providers.read(), ModelType::Chat) {
            println!("{}", model.id());
        }
        return Ok(());
    }
    if cli.list_roles {
        let roles = Conversation::list_roles(true).join("\n");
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

    if cli.dry_run {
        config.settings.run.write().dry_run = true;
    }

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
        } else if cli.execute {
            bail!("--execute requires a role: builtin roles have been removed");
        } else if cli.code {
            bail!("--code requires a role: builtin roles have been removed");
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
    if cli.empty_session {
        config.conversation.write().empty_session()?;
    }
    if cli.save_session {
        config.conversation.write().set_save_session_this_time()?;
    }
    if cli.info {
        let info = config.conversation.read().info()?;
        println!("{info}");
        return Ok(());
    }
    if let Some(addr) = cli.serve {
        return serve::run(config, addr).await;
    }
    let mode = config.conversation.read().working_mode;
    let is_repl = mode.is_repl() || mode.is_dev();
    if cli.rebuild_rag {
        Conversation::rebuild_rag(&config, abort_signal.clone()).await?;
        if is_repl {
            return Ok(());
        }
    }
    if cli.execute && !is_repl {
        let input = create_input(&config, text, &cli.file, abort_signal.clone()).await?;
        shell_execute(&config, &SHELL, input, abort_signal.clone()).await?;
        return Ok(());
    }
    config.conversation.write().apply_prelude()?;
    match is_repl {
        false => {
            let mut input = create_input(&config, text, &cli.file, abort_signal.clone()).await?;
            input.use_embeddings(abort_signal.clone()).await?;
            start_directive(&config, input, cli.code, abort_signal).await
        }
        true => {
            if !*IS_STDOUT_TERMINAL {
                bail!("No TTY for REPL")
            }
            start_interactive(&config).await
        }
    }
}

#[async_recursion::async_recursion]
async fn start_directive(
    config: &AppContext,
    input: Input,
    code_mode: bool,
    abort_signal: AbortSignal,
) -> Result<()> {
    let client = input.create_client()?;
    let extract_code = !*IS_STDOUT_TERMINAL && code_mode;
    config.conversation.write().before_chat_completion(&input)?;
    let (output, tool_results) = if !input.stream() || extract_code {
        call_chat_completions(
            &input,
            true,
            extract_code,
            client.as_ref(),
            abort_signal.clone(),
        )
        .await?
    } else {
        call_chat_completions_streaming(&input, client.as_ref(), abort_signal.clone()).await?
    };
    config
        .conversation
        .write()
        .after_chat_completion(&input, &output, &tool_results)?;

    if !tool_results.is_empty() {
        start_directive(
            config,
            input.merge_tool_results(output, tool_results),
            code_mode,
            abort_signal,
        )
        .await?;
    }

    config.conversation.write().exit_session()?;
    Ok(())
}

async fn start_interactive(config: &AppContext) -> Result<()> {
    if config.conversation.read().working_mode.is_dev() {
        crate::harness::enter_dev_mode(config).await?;
    }
    let mut repl: Repl = Repl::init(config)?;
    repl.run().await
}

#[async_recursion::async_recursion]
async fn shell_execute(
    config: &AppContext,
    shell: &Shell,
    mut input: Input,
    abort_signal: AbortSignal,
) -> Result<()> {
    let client = input.create_client()?;
    config.conversation.write().before_chat_completion(&input)?;
    let (eval_str, _) =
        call_chat_completions(&input, false, true, client.as_ref(), abort_signal.clone()).await?;

    config
        .conversation
        .write()
        .after_chat_completion(&input, &eval_str, &[])?;
    if eval_str.is_empty() {
        bail!("No command generated");
    }
    if config.settings.run.read().dry_run {
        print_markdown(&config.settings.display.read(), &eval_str)?;
        return Ok(());
    }
    if *IS_STDOUT_TERMINAL {
        let options = ["execute", "revise", "describe", "copy", "quit"];
        let command = color_text(
            eval_str.trim(),
            anstyle::Color::Rgb(anstyle::RgbColor(255, 165, 0)),
        );
        let first_letter_color = anstyle::Color::Ansi(anstyle::AnsiColor::Cyan);
        let prompt_text = options
            .iter()
            .map(|v| format!("{}{}", color_text(&v[0..1], first_letter_color), &v[1..]))
            .collect::<Vec<String>>()
            .join(&dimmed_text(" | "));
        #[allow(clippy::never_loop)]
        loop {
            println!("{command}");
            let answer_char =
                read_single_key(&['e', 'r', 'd', 'c', 'q'], 'e', &format!("{prompt_text}: "))?;

            match answer_char {
                'e' => {
                    debug!("{} {:?}", shell.cmd, [&shell.arg, &eval_str]);
                    let code = run_command(&shell.cmd, &[&shell.arg, &eval_str], None)?;
                    if code == 0 && config.settings.repl.read().save_shell_history {
                        let _ = append_to_shell_history(&shell.name, &eval_str, code);
                    }
                    process::exit(code);
                }
                'r' => {
                    let revision = Text::new("Enter your revision:").prompt()?;
                    let text = format!("{}\n{revision}", input.text());
                    input.set_text(text);
                    return shell_execute(config, shell, input, abort_signal.clone()).await;
                }
                'd' => {
                    bail!("Explain mode requires a role: builtin roles have been removed");
                }
                'c' => {
                    set_text(&eval_str)?;
                    println!("{}", dimmed_text("✓ Copied the command."));
                }
                _ => {}
            }
            break;
        }
    } else {
        println!("{eval_str}");
    }
    Ok(())
}

async fn create_input(
    config: &AppContext,
    text: Option<String>,
    file: &[String],
    abort_signal: AbortSignal,
) -> Result<Input> {
    let input = if file.is_empty() {
        Input::from_str(config, &text.unwrap_or_default(), None)
    } else {
        Input::from_files_with_spinner(
            config,
            &text.unwrap_or_default(),
            file.to_vec(),
            None,
            abort_signal,
        )
        .await?
    };
    if input.is_empty() {
        bail!("No input");
    }
    Ok(input)
}

fn setup_logger(is_serve: bool) -> Result<()> {
    let (log_level, log_path) = log_config(is_serve)?;
    if log_level == LevelFilter::Off {
        return Ok(());
    }
    let crate_name = env!("CARGO_CRATE_NAME");
    let log_filter = match std::env::var(get_env_name("log_filter")) {
        Ok(v) => v,
        Err(_) => match is_serve {
            true => format!("{crate_name}::serve"),
            false => crate_name.into(),
        },
    };
    let config = ConfigBuilder::new()
        .add_filter_allow(log_filter)
        .set_time_format_custom(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .set_thread_level(LevelFilter::Off)
        .build();
    match log_path {
        None => {
            SimpleLogger::init(log_level, config)?;
        }
        Some(log_path) => {
            ensure_parent_exists(&log_path)?;
            let log_file = std::fs::File::create(log_path)?;
            WriteLogger::init(log_level, config, log_file)?;
        }
    }
    Ok(())
}
