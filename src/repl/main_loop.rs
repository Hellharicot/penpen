//! The REPL: reads a line, runs it, until the user leaves.
use super::commands::{run_repl_command, send_message};
use super::editor::create_editor;
use super::prompt::ReplPrompt;
use crate::chat::{AppContext, Input};
use crate::config::paths;
use crate::config::watcher::{ConfigFiles, ConfigWatcher};
use crate::render::render_error;
use crate::utils::ui::{say, show};
use crate::utils::{AbortSignal, create_abort_signal};

use anyhow::Result;
use reedline::{Reedline, Signal};

pub struct Repl {
    config: AppContext,
    editor: Reedline,
    prompt: ReplPrompt,
    abort_signal: AbortSignal,
    /// Reloads the config in the background. Taken when the REPL ends.
    config_watcher: Option<ConfigWatcher>,
}

impl Repl {
    pub fn init(config: &AppContext) -> Result<Self> {
        let editor = create_editor(config)?;

        let prompt = ReplPrompt::new(&config.conversation);
        let abort_signal = create_abort_signal();
        let files = ConfigFiles {
            config: paths::config_file(),
            clients: paths::clients_file(),
        };
        let config_watcher = Some(ConfigWatcher::start(files, config.settings.clone()));

        Ok(Self {
            config: config.clone(),
            editor,
            prompt,
            abort_signal,
            config_watcher,
        })
    }

    /// `first_message` is sent before the user types anything.
    pub async fn run(&mut self, first_message: Option<String>) -> Result<()> {
        let welcome = format!("Welcome to PenPen {}", env!("CARGO_PKG_VERSION"));
        crate::utils::mascot::hello(&["", &welcome, "Type \":help\" for help."]);

        if let Some(text) = first_message {
            let input = Input::from_str(&self.config, &text, None);
            say!(Dim, ">> {}", input.summary());
            if let Err(err) = send_message(&self.config, self.abort_signal.clone(), &text).await {
                render_error(err);
            }
            show!();
        }

        loop {
            if self.abort_signal.aborted_ctrld() {
                break;
            }
            if self.config.conversation.read().working_mode.is_dev() {
                let _ = crate::harness::repl::sync_new_feature(&self.config);
            }
            let sig = self.editor.read_line(&self.prompt);
            match sig {
                Ok(Signal::Success(line)) => {
                    self.abort_signal.reset();
                    // A new message: the penguin forgets how the last one went.
                    crate::utils::mascot::set_mood(crate::utils::mascot::Eye::Open);
                    match run_repl_command(&self.config, self.abort_signal.clone(), &line).await {
                        Ok(exit) => {
                            if exit {
                                break;
                            }
                        }
                        Err(err) => {
                            render_error(err);
                            show!()
                        }
                    }
                }
                Ok(Signal::CtrlC(_)) => {
                    // The signal is shared with the running call, tool or sub-agent.
                    if self.config.conversation.read().working_mode.is_dev() {
                        crate::harness::routing::trigger_global_abort(&self.abort_signal);
                        show!(
                            "(Interrupted — harness execution cancelled, REPL active. Ctrl+D to quit)\n"
                        );
                    } else {
                        self.abort_signal.set_ctrlc();
                        show!("(To exit, press Ctrl+D or enter \":exit\")\n");
                    }
                }
                Ok(Signal::CtrlD) => {
                    self.abort_signal.set_ctrld();
                    break;
                }
                _ => {}
            }
        }
        if self.config.conversation.read().working_mode.is_dev() {
            crate::harness::record_repo_state();
        }
        self.config.conversation.write().exit_session()?;
        // Stops the config file watcher before leaving.
        if let Some(watcher) = self.config_watcher.take() {
            watcher.stop();
        }
        Ok(())
    }
}
