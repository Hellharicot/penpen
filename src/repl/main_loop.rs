//! The REPL: reads a line, runs it, until the user leaves.
use super::commands::run_repl_command;
use super::editor::create_editor;
use super::prompt::ReplPrompt;
use crate::chat::{AppContext, AssertState, StateFlags};
use crate::render::render_error;
use crate::utils::{AbortSignal, create_abort_signal};

use anyhow::Result;
use reedline::{Reedline, Signal};

pub struct Repl {
    config: AppContext,
    editor: Reedline,
    prompt: ReplPrompt,
    abort_signal: AbortSignal,
}

impl Repl {
    pub fn init(config: &AppContext) -> Result<Self> {
        let editor = create_editor(config)?;

        let prompt = ReplPrompt::new(&config.conversation);
        let abort_signal = create_abort_signal();

        Ok(Self {
            config: config.clone(),
            editor,
            prompt,
            abort_signal,
        })
    }

    pub async fn run(&mut self) -> Result<()> {
        if AssertState::False(StateFlags::AGENT | StateFlags::RAG)
            .assert(self.config.conversation.read().state())
        {
            print!(
                r#"Welcome to {} {}
Type ":help" for additional help.
"#,
                env!("CARGO_CRATE_NAME"),
                env!("CARGO_PKG_VERSION"),
            )
        }

        loop {
            if self.abort_signal.aborted_ctrld() {
                break;
            }
            let sig = self.editor.read_line(&self.prompt);
            match sig {
                Ok(Signal::Success(line)) => {
                    self.abort_signal.reset();
                    match run_repl_command(&self.config, self.abort_signal.clone(), &line).await {
                        Ok(exit) => {
                            if exit {
                                break;
                            }
                        }
                        Err(err) => {
                            render_error(err);
                            println!()
                        }
                    }
                }
                Ok(Signal::CtrlC(_)) => {
                    // Étape 33 : CTRL+C global en mode DEV annule l'appel LLM /
                    // outil / sous-agent en cours via l'AbortSignal partagé et
                    // rend la main au REPL sans quitter.
                    if self.config.conversation.read().working_mode.is_dev() {
                        crate::harness::routing::trigger_global_abort(&self.abort_signal);
                        println!(
                            "(Interrompu — exécution harnais annulée, REPL actif. Ctrl+D pour quitter)\n"
                        );
                    } else {
                        self.abort_signal.set_ctrlc();
                        println!("(To exit, press Ctrl+D or enter \":exit\")\n");
                    }
                }
                Ok(Signal::CtrlD) => {
                    self.abort_signal.set_ctrld();
                    break;
                }
                _ => {}
            }
        }
        self.config.conversation.write().exit_session()?;
        Ok(())
    }
}
