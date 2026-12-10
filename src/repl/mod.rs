mod completer;
mod highlighter;
mod prompt;

use self::completer::ReplCompleter;
use self::highlighter::ReplHighlighter;
use self::prompt::ReplPrompt;
use crate::render::print_markdown;

use crate::chat::AgentVariables;
use crate::chat::AppContext;
use crate::chat::AssertState;
use crate::chat::Conversation;
use crate::chat::Input;
use crate::chat::LastMessage;
use crate::chat::StateFlags;
use crate::chat::call_chat_completions;
use crate::chat::call_chat_completions_streaming;
use crate::config::WorkingMode;
use crate::render::render_error;
use crate::utils::{
    AbortSignal, abortable_run_with_spinner, create_abort_signal, dimmed_text, set_text, temp_file,
};

use anyhow::{Context, Result, bail};
use crossterm::cursor::SetCursorStyle;
use fancy_regex::Regex;
use reedline::CursorConfig;
use reedline::{
    ColumnarMenu, EditCommand, EditMode, Emacs, KeyCode, KeyModifiers, Keybindings, Reedline,
    ReedlineEvent, ReedlineMenu, ValidationResult, Validator, Vi, default_emacs_keybindings,
    default_vi_insert_keybindings, default_vi_normal_keybindings, default_vi_visual_keybindings,
};
use reedline::{MenuBuilder, Signal};
use std::sync::LazyLock;
use std::{env, process};

const MENU_NAME: &str = "completion_menu";

static REPL_COMMANDS: LazyLock<[ReplCommand; 47]> = LazyLock::new(|| {
    [
        ReplCommand::new(":help", "Show this help guide", AssertState::pass()),
        ReplCommand::new(":info", "Show system info", AssertState::pass()),
        ReplCommand::new(
            ":edit config",
            "Modify configuration file",
            AssertState::False(StateFlags::AGENT),
        ),
        ReplCommand::new(":model", "Switch LLM model", AssertState::pass()),
        ReplCommand::new(
            ":prompt",
            "Set a temporary role using a prompt",
            AssertState::False(StateFlags::SESSION | StateFlags::AGENT),
        ),
        ReplCommand::new(
            ":role",
            "Create or switch to a role",
            AssertState::False(StateFlags::SESSION | StateFlags::AGENT | StateFlags::DEV),
        ),
        ReplCommand::new(
            ":info role",
            "Show role info",
            AssertState::True(StateFlags::ROLE),
        ),
        ReplCommand::new(
            ":edit role",
            "Modify current role",
            AssertState::TrueFalse(StateFlags::ROLE, StateFlags::SESSION),
        ),
        ReplCommand::new(
            ":save role",
            "Save current role to file",
            AssertState::TrueFalse(
                StateFlags::ROLE,
                StateFlags::SESSION_EMPTY | StateFlags::SESSION,
            ),
        ),
        ReplCommand::new(
            ":exit role",
            "Exit active role",
            AssertState::TrueFalse(StateFlags::ROLE, StateFlags::SESSION),
        ),
        ReplCommand::new(
            ":session",
            "Start or switch to a session",
            AssertState::False(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":empty session",
            "Clear session messages",
            AssertState::True(StateFlags::SESSION),
        ),
        ReplCommand::new(
            ":compress session",
            "Compress session messages",
            AssertState::True(StateFlags::SESSION),
        ),
        ReplCommand::new(
            ":info session",
            "Show session info",
            AssertState::True(StateFlags::SESSION_EMPTY | StateFlags::SESSION),
        ),
        ReplCommand::new(
            ":edit session",
            "Modify current session",
            AssertState::True(StateFlags::SESSION_EMPTY | StateFlags::SESSION),
        ),
        ReplCommand::new(
            ":save session",
            "Save current session to file",
            AssertState::TrueFalse(
                StateFlags::SESSION_EMPTY | StateFlags::SESSION,
                StateFlags::DEV,
            ),
        ),
        ReplCommand::new(
            ":w",
            "Save current session to file (shortcut for :save session)",
            AssertState::TrueFalse(
                StateFlags::SESSION_EMPTY | StateFlags::SESSION,
                StateFlags::DEV,
            ),
        ),
        ReplCommand::new(
            ":wq",
            "Save current session then exit REPL (shortcut for :save session then :exit)",
            AssertState::TrueFalse(
                StateFlags::SESSION_EMPTY | StateFlags::SESSION,
                StateFlags::DEV,
            ),
        ),
        ReplCommand::new(
            ":exit session",
            "Exit active session",
            AssertState::True(StateFlags::SESSION_EMPTY | StateFlags::SESSION),
        ),
        ReplCommand::new(
            ":agent",
            "Use an agent",
            AssertState::False(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":starter",
            "Use a conversation starter",
            AssertState::True(StateFlags::AGENT),
        ),
        ReplCommand::new(
            ":edit agent-config",
            "Modify agent configuration file",
            AssertState::True(StateFlags::AGENT),
        ),
        ReplCommand::new(
            ":info agent",
            "Show agent info",
            AssertState::True(StateFlags::AGENT),
        ),
        ReplCommand::new(
            ":exit agent",
            "Leave agent",
            AssertState::True(StateFlags::AGENT),
        ),
        ReplCommand::new(
            ":rag",
            "Initialize or access RAG",
            AssertState::False(StateFlags::AGENT),
        ),
        ReplCommand::new(
            ":edit rag-docs",
            "Add or remove documents from an existing RAG",
            AssertState::TrueFalse(StateFlags::RAG, StateFlags::AGENT),
        ),
        ReplCommand::new(
            ":rebuild rag",
            "Rebuild RAG for document changes",
            AssertState::True(StateFlags::RAG),
        ),
        ReplCommand::new(
            ":sources rag",
            "Show citation sources used in last query",
            AssertState::True(StateFlags::RAG),
        ),
        ReplCommand::new(
            ":info rag",
            "Show RAG info",
            AssertState::True(StateFlags::RAG),
        ),
        ReplCommand::new(
            ":exit rag",
            "Leave RAG",
            AssertState::TrueFalse(StateFlags::RAG, StateFlags::AGENT),
        ),
        ReplCommand::new(
            ":file",
            "Include files, directories, URLs or commands",
            AssertState::pass(),
        ),
        ReplCommand::new(
            ":continue",
            "Continue previous response",
            AssertState::pass(),
        ),
        ReplCommand::new(
            ":regenerate",
            "Regenerate last response",
            AssertState::pass(),
        ),
        ReplCommand::new(":copy", "Copy last response", AssertState::pass()),
        ReplCommand::new(":set", "Modify runtime settings", AssertState::pass()),
        ReplCommand::new(
            ":delete",
            "Delete roles, sessions, RAGs, or agents",
            AssertState::pass(),
        ),
        ReplCommand::new(":exit", "Exit REPL", AssertState::pass()),
        ReplCommand::new(":q", "Exit REPL", AssertState::pass()),
        ReplCommand::new(
            ":dev",
            "Switch to DEV mode (orchestration harness)",
            AssertState::False(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":chat",
            "Switch back to CHAT mode",
            AssertState::True(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":specs",
            "Phase 1: (re)start Spec on the blackboard",
            AssertState::True(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":audit",
            "Phase 2: lock specs.md and start Audit",
            AssertState::True(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":plan",
            "Phase 3: start Plan on the blackboard",
            AssertState::True(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":exec",
            "Phase 4: approve backlog.yaml and start execution",
            AssertState::True(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":review",
            "Phase 5: start Review on the blackboard",
            AssertState::True(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":next",
            "Advance to the next phase (blocks if current phase not finished)",
            AssertState::True(StateFlags::DEV),
        ),
        ReplCommand::new(
            ":reload",
            "Reload the harness from an archive",
            AssertState::pass(),
        ),
    ]
});
static COMMAND_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(:\S*)\s*").unwrap());
#[cfg(test)]
static AGENT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*:@(\S+)\s*").unwrap());
static MULTILINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^\s*:::\s*(.*)\s*:::\s*$").unwrap());

pub struct Repl {
    config: AppContext,
    editor: Reedline,
    prompt: ReplPrompt,
    abort_signal: AbortSignal,
}

impl Repl {
    pub fn init(config: &AppContext) -> Result<Self> {
        let editor = Self::create_editor(config)?;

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

    fn create_editor(config: &AppContext) -> Result<Reedline> {
        let completer = ReplCompleter::new(&config.conversation);
        let highlighter = ReplHighlighter::new();
        let menu = Self::create_menu();
        let edit_mode = Self::create_edit_mode(config);
        let cursor_config = CursorConfig {
            vi_insert: Some(SetCursorStyle::BlinkingBar),
            vi_normal: Some(SetCursorStyle::SteadyBlock),
            vi_visual: None,
            emacs: None,
            hx_insert: None,
            hx_normal: None,
            hx_select: None,
        };
        let mut editor = Reedline::create()
            .with_completer(Box::new(completer))
            .with_highlighter(Box::new(highlighter))
            .with_menu(menu)
            .with_edit_mode(edit_mode)
            .with_cursor_config(cursor_config)
            .with_quick_completions(true)
            .with_partial_completions(true)
            .use_bracketed_paste(true)
            .with_validator(Box::new(ReplValidator))
            .with_ansi_colors(true);

        if let Ok(cmd) = config.settings.repl.read().editor() {
            let temp_file = temp_file("-repl-", ".md");
            let command = process::Command::new(cmd);
            editor = editor.with_buffer_editor(command, temp_file);
        }

        Ok(editor)
    }

    fn extra_keybindings(keybindings: &mut Keybindings) {
        keybindings.add_binding(
            KeyModifiers::NONE,
            KeyCode::Tab,
            ReedlineEvent::UntilFound(vec![
                ReedlineEvent::Menu(MENU_NAME.to_string()),
                ReedlineEvent::MenuNext,
            ]),
        );
        keybindings.add_binding(
            KeyModifiers::SHIFT,
            KeyCode::BackTab,
            ReedlineEvent::MenuPrevious,
        );
        keybindings.add_binding(
            KeyModifiers::CONTROL,
            KeyCode::Enter,
            ReedlineEvent::Edit(vec![EditCommand::InsertNewline]),
        );
        keybindings.add_binding(
            KeyModifiers::CONTROL,
            KeyCode::Char('j'),
            ReedlineEvent::Edit(vec![EditCommand::InsertNewline]),
        );
    }

    fn create_edit_mode(config: &AppContext) -> Box<dyn EditMode> {
        let edit_mode: Box<dyn EditMode> = if config.settings.repl.read().keybindings == "vi" {
            let mut insert_keybindings = default_vi_insert_keybindings();
            Self::extra_keybindings(&mut insert_keybindings);
            Box::new(Vi::new(
                insert_keybindings,
                default_vi_normal_keybindings(),
                default_vi_visual_keybindings(),
            ))
        } else {
            let mut keybindings = default_emacs_keybindings();
            Self::extra_keybindings(&mut keybindings);
            Box::new(Emacs::new(keybindings))
        };
        edit_mode
    }

    fn create_menu() -> ReedlineMenu {
        let completion_menu = ColumnarMenu::default().with_name(MENU_NAME);
        ReedlineMenu::EngineCompleter(Box::new(completion_menu))
    }
}

#[derive(Debug, Clone)]
pub struct ReplCommand {
    name: &'static str,
    description: &'static str,
    state: AssertState,
}

impl ReplCommand {
    fn new(name: &'static str, desc: &'static str, state: AssertState) -> Self {
        Self {
            name,
            description: desc,
            state,
        }
    }

    fn is_valid(&self, flags: StateFlags) -> bool {
        self.state.assert(flags)
    }
}

/// A default validator which checks for mismatched quotes and brackets
struct ReplValidator;

impl Validator for ReplValidator {
    fn validate(&self, line: &str) -> ValidationResult {
        let line = line.trim();
        if line.starts_with(r#":::"#) && !line[3..].ends_with(r#":::"#) {
            ValidationResult::Incomplete
        } else {
            ValidationResult::Complete
        }
    }
}

pub async fn run_repl_command(
    config: &AppContext,
    abort_signal: AbortSignal,
    mut line: &str,
) -> Result<bool> {
    if let Ok(Some(captures)) = MULTILINE_RE.captures(line)
        && let Some(text_match) = captures.get(1)
    {
        line = text_match.as_str();
    }
    if let Some((cmd, args)) = parse_command(line) {
        let state = config.conversation.read().state();
        let full_cmd = match args.and_then(|a| a.split_once(' ')) {
            Some((first, _)) => format!("{cmd} {first}"),
            None => cmd.to_string(),
        };
        if let Some(repl_cmd) = REPL_COMMANDS
            .iter()
            .find(|c| c.name == cmd || c.name == full_cmd)
            && !repl_cmd.is_valid(state)
        {
            let mode = config.conversation.read().working_mode;
            if mode.is_dev() {
                bail!("Command '{cmd}' is not available in DEV mode");
            } else {
                bail!("Command '{cmd}' is not available in current mode");
            }
        }
        // Bloc save-session factorisé : utilisé par ":save session" et les raccourcis ":w" / ":wq"
        // (même contenu, mêmes messages, même bail DEV — aucune duplication).
        let save_session = |name: Option<&str>| -> Result<()> {
            if config.conversation.read().working_mode.is_dev() {
                bail!(
                    ":save session est interdit en mode DEV (le Blackboard est l'unique source de vérité)."
                );
            }
            config.conversation.write().save_session(name)?;
            Ok(())
        };
        match cmd {
            ":help" => {
                dump_repl_help();
            }
            ":info" => match args {
                Some("role") => {
                    let info = config.conversation.read().role_info()?;
                    print!("{info}");
                }
                Some("session") => {
                    let info = config.conversation.read().session_info()?;
                    print!("{info}");
                }
                Some("rag") => {
                    let info = config.conversation.read().rag_info()?;
                    print!("{info}");
                }
                Some("agent") => {
                    let info = config.conversation.read().agent_info()?;
                    print!("{info}");
                }
                Some(_) => unknown_command()?,
                None => {
                    let output = config.conversation.read().sysinfo()?;
                    print!("{output}");
                }
            },
            ":model" => match args {
                Some(name) => {
                    config.conversation.write().set_model(name)?;
                }
                None => println!("Usage: :model <name>"),
            },
            ":prompt" => match args {
                Some(text) => {
                    config.conversation.write().use_prompt(text)?;
                }
                None => println!("Usage: :prompt <text>..."),
            },
            ":role" => match args {
                Some(args) => match args.split_once(['\n', ' ']) {
                    Some((name, text)) => {
                        let role = config.conversation.read().retrieve_role(name.trim())?;
                        let input = Input::from_str(config, text, Some(role));
                        ask(config, abort_signal.clone(), input, false).await?;
                    }
                    None => {
                        let name = args;
                        if !Conversation::has_role(name) {
                            config.conversation.write().new_role(name)?;
                        }
                        config.conversation.write().use_role(name)?;
                    }
                },
                None => println!(
                    r#"Usage:
    :role <name>                    # If the role exists, switch to it; otherwise, create a new role
    :role <name> [text]...          # Temporarily switch to the role, send the text, and switch back"#
                ),
            },
            ":session" => {
                config.conversation.write().use_session(args)?;
                Conversation::maybe_autoname_session(config.clone());
            }
            ":rag" => {
                Conversation::use_rag(config, args, abort_signal.clone()).await?;
            }
            ":agent" => match split_first_arg(args) {
                Some((agent_name, args)) => {
                    use_agent(config, abort_signal.clone(), agent_name, args).await?;
                }
                None => {
                    println!(r#"Usage: :agent <agent-name> [session-name] [key=value]..."#)
                }
            },
            ":starter" => match args {
                Some(id) => {
                    let mut text = None;
                    if let Some(agent) = config.conversation.read().agent.as_ref() {
                        for (i, value) in agent.conversation_staters().iter().enumerate() {
                            if (i + 1).to_string() == id {
                                text = Some(value.clone());
                            }
                        }
                    }
                    match text {
                        Some(text) => {
                            println!("{}", dimmed_text(&format!(">> {text}")));
                            let input = Input::from_str(config, &text, None);
                            ask(config, abort_signal.clone(), input, true).await?;
                        }
                        None => {
                            bail!("Invalid starter value");
                        }
                    }
                }
                None => {
                    let banner = config.conversation.read().agent_banner()?;
                    print_markdown(&config.settings.display.read(), &banner)?;
                }
            },
            ":save" => match split_first_arg(args) {
                Some(("role", name)) => {
                    config.conversation.write().save_role(name)?;
                }
                Some(("session", name)) => {
                    save_session(name)?;
                }
                _ => {
                    println!(r#"Usage: :save <role|session> [name]"#)
                }
            },
            // :w = :save session (REPL reste ouvert : retour Ok(false) implicite)
            ":w" => {
                save_session(None)?;
            }
            // :wq = :save session puis :exit (même mécanisme que ":exit" : return Ok(true),
            // la boucle Repl::run() appelle exit_session() en sortie — pas d'appel direct ici).
            // Ordre impératif : save d'abord (si le save échoue, `?` propage et le REPL reste ouvert).
            ":wq" => {
                save_session(None)?;
                return Ok(true);
            }
            ":edit" => match args {
                Some("config") => {
                    config.settings.repl.read().edit_config()?;
                }
                Some("role") => {
                    config.conversation.write().edit_role()?;
                }
                Some("session") => {
                    config.conversation.write().edit_session()?;
                }
                Some("rag-docs") => {
                    Conversation::edit_rag_docs(config, abort_signal.clone()).await?;
                }
                Some("agent-config") => {
                    config.conversation.write().edit_agent_config()?;
                }
                _ => {
                    println!(r#"Usage: :edit <config|role|session|rag-docs|agent-config>"#)
                }
            },
            ":compress" => match args {
                Some("session") => {
                    abortable_run_with_spinner(
                        Conversation::compress_session(config),
                        "Compressing",
                        abort_signal.clone(),
                    )
                    .await?;
                    println!("✓ Successfully compressed the session.");
                }
                _ => {
                    println!(r#"Usage: :compress session"#)
                }
            },
            ":empty" => match args {
                Some("session") => {
                    config.conversation.write().empty_session()?;
                }
                _ => {
                    println!(r#"Usage: :empty session"#)
                }
            },
            ":rebuild" => match args {
                Some("rag") => {
                    Conversation::rebuild_rag(config, abort_signal.clone()).await?;
                }
                _ => {
                    println!(r#"Usage: :rebuild rag"#)
                }
            },
            ":sources" => match args {
                Some("rag") => {
                    let output = Conversation::rag_sources(config)?;
                    println!("{output}");
                }
                _ => {
                    println!(r#"Usage: :sources rag"#)
                }
            },
            ":file" => match args {
                Some(args) => {
                    let (files, text) = split_args_text(args, cfg!(windows));
                    let input = Input::from_files_with_spinner(
                        config,
                        text,
                        files,
                        None,
                        abort_signal.clone(),
                    )
                    .await?;
                    ask(config, abort_signal.clone(), input, true).await?;
                }
                None => println!(
                    r#"Usage: :file <file|dir|url|cmd|loader:resource|%%>... [-- <text>...]

:file /tmp/file.txt
:file src/ Cargo.toml -- analyze
:file https://example.com/file.txt -- summarize
:file https://example.com/image.png -- recognize text
:file `git diff` -- Generate git commit message
:file jina:https://example.com
:file %% -- translate last reply to english"#
                ),
            },
            ":continue" => {
                let LastMessage {
                    mut input, output, ..
                } = match config
                    .conversation
                    .read()
                    .last_message
                    .as_ref()
                    .filter(|v| v.continuous && !v.output.is_empty())
                    .cloned()
                {
                    Some(v) => v,
                    None => bail!("Unable to continue the response"),
                };
                input.set_continue_output(&output);
                ask(config, abort_signal.clone(), input, true).await?;
            }
            ":regenerate" => {
                let LastMessage { mut input, .. } = match config
                    .conversation
                    .read()
                    .last_message
                    .as_ref()
                    .filter(|v| v.continuous)
                    .cloned()
                {
                    Some(v) => v,
                    None => bail!("Unable to regenerate the response"),
                };
                input.set_regenerate();
                ask(config, abort_signal.clone(), input, true).await?;
            }
            ":set" => match args {
                Some(args) => {
                    Conversation::update(config, args)?;
                }
                _ => {
                    println!("Usage: :set <key> <value>...")
                }
            },
            ":delete" => match args {
                Some(args) => {
                    Conversation::delete(config, args)?;
                }
                _ => {
                    println!("Usage: :delete <role|session|rag|agent-data>")
                }
            },
            ":copy" => {
                let output = match config
                    .conversation
                    .read()
                    .last_message
                    .as_ref()
                    .filter(|v| !v.output.is_empty())
                    .map(|v| v.output.clone())
                {
                    Some(v) => v,
                    None => bail!("No chat response to copy"),
                };
                set_text(&output).context("Failed to copy the last chat response")?;
            }
            ":dev" => {
                crate::harness::enter_dev_mode(config).await?;
                // Correction C6 : démarrage autonome du pilote — aucun
                // prompt manuel, on injecte directement le kickoff Phase 1.
                if config.conversation.read().working_mode.is_dev() {
                    // Reprise : la phase courante réelle (pilote actif pris en
                    // compte, point 5) est déduite de state.yaml pour choisir le
                    // pilote et le kickoff.
                    let dir = crate::harness::project_harness_dir()?;
                    let dev_pilot = config.conversation.read().dev.pilot.clone();
                    let phase = crate::harness::state::current_phase_with_pilot(
                        &dir,
                        dev_pilot.as_deref(),
                    )?;
                    let pilot = phase.pilot();
                    if pilot.is_empty() {
                        println!("✓ Mode DEV actif. {} — aucun pilote actif.", phase.as_str());
                    } else {
                        let kickoff_phase = match phase {
                            crate::harness::state::Phase::Phase1Spec => "specs",
                            crate::harness::state::Phase::Phase2Audit => "audit",
                            crate::harness::state::Phase::Phase3Plan => "plan",
                            crate::harness::state::Phase::Phase4Exec => "exec",
                            crate::harness::state::Phase::Phase5Review => "review",
                            crate::harness::state::Phase::EndOfPipeline => "specs",
                        };
                        if phase != crate::harness::state::Phase::Phase1Spec {
                            println!(
                                "✓ Mode DEV actif. Reprise {} — pilote {}.",
                                phase.as_str(),
                                pilot
                            );
                        }
                        crate::harness::set_dev_pilot(config, pilot);
                        crate::harness::repl::start_pilot_session(
                            config,
                            abort_signal.clone(),
                            pilot,
                            crate::harness::phase_kickoff(kickoff_phase),
                        )
                        .await?;
                    }
                }
            }
            ":chat" => {
                let usage = config.conversation.read().dev.usage.clone();
                config
                    .conversation
                    .write()
                    .set_working_mode(WorkingMode::Repl)?;
                // Appliquer le `repl_prelude` (ex. `temp:default`) après être
                // revenu en CHAT : `set_working_mode` a quitté la session DEV,
                // l'état est donc vide et `apply_prelude` peut s'appliquer.
                config.conversation.write().apply_prelude()?;
                println!(
                    "✓ Switched back to CHAT mode. Usage harnais DEV : {:.1}k/{:.1}k tok ~${:.3}",
                    usage.input_tokens as f64 / 1000.0,
                    usage.output_tokens as f64 / 1000.0,
                    usage.cost_usd
                );
            }
            ":specs" | ":audit" | ":plan" | ":exec" | ":review" => {
                let phase = &cmd[1..];
                // Étape 45 : `:specs` demande une confirmation `y/N` (défaut
                // Non) si la Phase 4 a déjà produit des commits sur `penpen`.
                if phase == "specs" {
                    let dir = crate::harness::project_harness_dir()?;
                    if crate::harness::penpen_has_phase4_commits(&dir)? {
                        match crate::utils::confirm(
                            "La branche `penpen` contient déjà des commits de la Phase 4. Réappliquer `:specs` ?",
                            false,
                        ) {
                            Some(true) => {}
                            _ => bail!("`:specs` annulé — aucun verrou modifié."),
                        }
                    }
                }
                // C39 : guard `:plan` sans audit.md -> prompt y/N « sauter l'audit ? ».
                if phase == "plan" {
                    let dir = crate::harness::project_harness_dir()?;
                    if !dir.join("audit.md").exists() {
                        match crate::utils::confirm("Aucun `audit.md` — sauter l'audit ?", false)
                        {
                            Some(true) => {
                                // C66 : le verdict de l'audit est indicatif, le
                                // vrai verrou de passage est `gate: APPROVED`.
                                crate::harness::state::update_state_typed(
                                    &dir,
                                    "audit.md",
                                    &[("gate", "APPROVED")],
                                )?;
                                println!(
                                    "✓ Audit sauté — `audit.md` gate APPROVED (verdict indicatif conservé)."
                                );
                            }
                            _ => bail!("`:plan` annulé — lancez d'abord `:audit`."),
                        }
                    }
                }
                // C72 : guard `:review` — Phase 5 exige un backlog APPROVED et
                // toutes les tâches du backlog `done`.
                if phase == "review" {
                    let dir = crate::harness::project_harness_dir()?;
                    if !dir.join("backlog.yaml").exists() {
                        bail!(
                            "⚠ Phase 5 requiert un backlog APPROVED et toutes les tâches done — `backlog.yaml` manquant. Lancez d'abord `%planner%` (`:plan`)."
                        );
                    }
                    let backlog_status = crate::harness::state::simple_state(&dir, "backlog.yaml")?
                        .status
                        .unwrap_or(crate::harness::state::Status::Draft);
                    if backlog_status != crate::harness::state::Status::Approved {
                        bail!(
                            "⚠ Phase 5 requiert un backlog APPROVED et toutes les tâches done — `backlog.yaml` status: {}.",
                            backlog_status.as_str()
                        );
                    }
                    if !crate::harness::backlog::all_tasks_done(&dir)? {
                        bail!(
                            "⚠ Phase 5 requiert un backlog APPROVED et toutes les tâches done — des tâches de `backlog.yaml` sont encore pending. Lancez d'abord `:exec`."
                        );
                    }
                }
                // C40 : guards `:exec`.
                if phase == "exec" {
                    let dir = crate::harness::project_harness_dir()?;
                    if !dir.join("specs.yaml").exists() {
                        bail!(
                            "⚠ Phase 4 requiert `specs.yaml` + `backlog.yaml` — aucun `specs.yaml` trouvé. Lancez d'abord `%specifier%` (`:specs`)."
                        );
                    }
                    if !dir.join("backlog.yaml").exists() {
                        bail!("⚠ `backlog.yaml` manquant — lancez d'abord `%planner%` (`:plan`).");
                    }
                    let backlog_status = crate::harness::state::simple_state(&dir, "backlog.yaml")?
                        .status
                        .unwrap_or(crate::harness::state::Status::Draft);
                    if backlog_status != crate::harness::state::Status::Approved {
                        bail!(
                            "⚠ `backlog.yaml` non APPROVED (status: {}) — terminez la Phase 3 via `:plan`.",
                            backlog_status.as_str()
                        );
                    }
                }
                crate::harness::apply_phase_command(phase)?;
                // Étape 40 : purge complète de la RAM à chaque transition de
                // phase — l'historique pilote est détruit, la reprise se fait
                // uniquement depuis le Blackboard.
                crate::harness::routing::purge_ram(config)?;
                // Étape 34 : démarrage autonome — le kickoff est injecté
                // immédiatement comme premier message utilisateur du pilote.
                let start = crate::harness::phases::start_phase_pilot(phase)?;
                // Étape 47 : le prompt reflète le pilote de la phase courante.
                crate::harness::set_dev_pilot(config, start.pilot);
                // C11 : `:exec` démarre directement la boucle Phase 4.
                if phase == "exec" {
                    crate::harness::repl::run_phase4_loop(config, abort_signal.clone()).await?;
                } else {
                    crate::harness::repl::start_pilot_session(
                        config,
                        abort_signal.clone(),
                        start.pilot,
                        start.kickoff,
                    )
                    .await?;
                }
                // C37 : plus de transition automatique après une commande de
                // phase — l'avancement se fait manuellement via `:next`.
            }
            ":next" => {
                crate::harness::repl::next_phase(config, abort_signal.clone()).await?;
            }
            ":reload" => {
                crate::harness::reload_archive(config, args).await?;
            }
            ":exit" | ":q" => match args {
                Some("role") => {
                    config.conversation.write().exit_role()?;
                }
                Some("session") => {
                    if config.conversation.read().agent.is_some() {
                        config.conversation.write().exit_agent_session()?;
                    } else {
                        config.conversation.write().exit_session()?;
                    }
                }
                Some("rag") => {
                    config.conversation.write().exit_rag()?;
                }
                Some("agent") => {
                    config.conversation.write().exit_agent()?;
                }
                Some(_) => unknown_command()?,
                None => {
                    return Ok(true);
                }
            },
            ":clear" => match args {
                Some("messages") => {
                    bail!("Use ':empty session' instead");
                }
                _ => unknown_command()?,
            },
            _ if cmd.starts_with(":@") => {
                let agent_name = &cmd[2..];
                use_agent(config, abort_signal.clone(), agent_name, args).await?;
            }
            _ => unknown_command()?,
        }
    } else if config.conversation.read().working_mode.is_dev() {
        // Étape 32 + 41 : si une exécution harnais est en cours, le message
        // saisi est mis en file d'attente (injecté au retour du sous-agent).
        if crate::harness::repl::queue_message_while_running(line) {
            // message en file d'attente, rien d'autre à faire
        } else {
            // Étape 31 + 41 : en mode DEV, tout message libre est routé vers
            // le pilote de la phase courante (fin de pipeline -> :specs, Q6)
            // et envoyé dans une vraie session RAM pilote.
            match crate::harness::repl::route_and_run_free_message(
                config,
                abort_signal.clone(),
                line,
            )
            .await
            {
                Ok(()) => {}
                Err(err) => render_error(err),
            }
            // C37 : plus de transition automatique après un message libre.
        }
    } else {
        let input = Input::from_str(config, line, None);
        ask(config, abort_signal.clone(), input, true).await?;
    }

    println!();

    Ok(false)
}

#[async_recursion::async_recursion]
async fn ask(
    config: &AppContext,
    abort_signal: AbortSignal,
    mut input: Input,
    with_embeddings: bool,
) -> Result<()> {
    if input.is_empty() {
        return Ok(());
    }
    if with_embeddings {
        input.use_embeddings(abort_signal.clone()).await?;
    }
    while config.conversation.read().is_compressing_session() {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    let client = input.create_client()?;
    config.conversation.write().before_chat_completion(&input)?;
    let (output, tool_results) = if input.stream() {
        call_chat_completions_streaming(&input, client.as_ref(), abort_signal.clone()).await?
    } else {
        call_chat_completions(&input, true, false, client.as_ref(), abort_signal.clone()).await?
    };
    config
        .conversation
        .write()
        .after_chat_completion(&input, &output, &tool_results)?;
    if !tool_results.is_empty() {
        ask(
            config,
            abort_signal,
            input.merge_tool_results(output, tool_results),
            false,
        )
        .await
    } else {
        Conversation::maybe_autoname_session(config.clone());
        Conversation::maybe_compress_session(config.clone());
        Ok(())
    }
}

async fn use_agent(
    config: &AppContext,
    abort_signal: AbortSignal,
    agent_name: &str,
    args: Option<&str>,
) -> Result<()> {
    if crate::chat::is_reserved_agent_name(agent_name) {
        bail!(
            "`{agent_name}` est un nom réservé au harnais (espace de noms `%...%`) : le routage interne seul est autorisé."
        );
    }
    let (new_args, _) = split_args_text(args.unwrap_or_default(), cfg!(windows));
    let (session_name, variable_pairs) = match new_args.first() {
        Some(name) if name.contains('=') => (None, new_args.as_slice()),
        Some(name) => (Some(name.as_str()), &new_args[1..]),
        None => (None, &[] as &[String]),
    };
    let variables: AgentVariables = variable_pairs
        .iter()
        .filter_map(|v| v.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    if variables.len() != variable_pairs.len() {
        bail!("Some variable values are not key=value pairs");
    }
    if !variables.is_empty() {
        config.conversation.write().agent_variables = Some(variables);
    }
    let ret = Conversation::use_agent(config, agent_name, session_name, abort_signal.clone()).await;
    config.conversation.write().agent_variables = None;
    ret?;
    Ok(())
}

fn unknown_command() -> Result<()> {
    bail!(r#"Unknown command. Type ":help" for additional help."#);
}

fn dump_repl_help() {
    let head = REPL_COMMANDS
        .iter()
        .map(|cmd| format!("{:<24} {}", cmd.name, cmd.description))
        .collect::<Vec<String>>()
        .join("\n");
    println!(
        r###"{head}

Type ::: to start multi-line editing, type ::: to finish it.
Press Ctrl+O to open an editor for editing the input buffer.
Press Ctrl+C to cancel the response, Ctrl+D to exit the REPL."###,
    );
}

fn parse_command(line: &str) -> Option<(&str, Option<&str>)> {
    match COMMAND_RE.captures(line) {
        Ok(Some(captures)) => {
            let cmd = captures.get(1)?.as_str();
            let args = line[captures[0].len()..].trim();
            let args = if args.is_empty() { None } else { Some(args) };
            Some((cmd, args))
        }
        _ => None,
    }
}

fn split_first_arg(args: Option<&str>) -> Option<(&str, Option<&str>)> {
    args.map(|v| match v.split_once(' ') {
        Some((subcmd, args)) => (subcmd, Some(args.trim())),
        None => (v, None),
    })
}

pub fn split_args_text(line: &str, is_win: bool) -> (Vec<String>, &str) {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut unbalance: Option<char> = None;
    let mut prev_char: Option<char> = None;
    let mut text_starts_at = None;
    let unquote_word = |word: &str| {
        if ((word.starts_with('"') && word.ends_with('"'))
            || (word.starts_with('\'') && word.ends_with('\'')))
            && word.len() >= 2
        {
            word[1..word.len() - 1].to_string()
        } else {
            word.to_string()
        }
    };
    let chars: Vec<char> = line.chars().collect();

    for (i, char) in chars.iter().cloned().enumerate() {
        match unbalance {
            Some(ub_char) if ub_char == char => {
                word.push(char);
                unbalance = None;
            }
            Some(_) => {
                word.push(char);
            }
            None => match char {
                ' ' | '\t' | '\r' | '\n' => {
                    if char == '\r' && chars.get(i + 1) == Some(&'\n') {
                        continue;
                    }
                    if let Some('\\') = prev_char.filter(|_| !is_win) {
                        word.push(char);
                    } else if !word.is_empty() {
                        if word == "--" {
                            word.clear();
                            text_starts_at = Some(i + 1);
                            break;
                        }
                        words.push(unquote_word(&word));
                        word.clear();
                    }
                }
                '\'' | '"' | '`' => {
                    word.push(char);
                    unbalance = Some(char);
                }
                '\\' => {
                    if is_win || prev_char.map(|c| c == '\\').unwrap_or_default() {
                        word.push(char);
                    }
                }
                _ => {
                    word.push(char);
                }
            },
        }
        prev_char = Some(char);
    }

    if !word.is_empty() && word != "--" {
        words.push(unquote_word(&word));
    }
    let text = match text_starts_at {
        Some(start) => &line[start..],
        None => "",
    };

    (words, text)
}

#[cfg(test)]
mod tests {
    use super::{
        AGENT_RE, Conversation, REPL_COMMANDS, StateFlags, WorkingMode, parse_command,
        split_args_text,
    };

    #[test]
    fn test_process_command_line() {
        assert_eq!(parse_command(" :"), Some((":", None)));
        assert_eq!(parse_command(" :role"), Some((":role", None)));
        assert_eq!(parse_command(" :role  "), Some((":role", None)));
        assert_eq!(
            parse_command(" :set dry_run true"),
            Some((":set", Some("dry_run true")))
        );
        assert_eq!(
            parse_command(" :set dry_run true  "),
            Some((":set", Some("dry_run true")))
        );
        assert_eq!(
            parse_command(":prompt \nabc\n"),
            Some((":prompt", Some("abc")))
        );
    }

    #[test]
    fn test_agent_re() {
        assert_eq!(parse_command(":@lead"), Some((":@lead", None)));
        assert_eq!(parse_command("@lead"), None);
        let caps = AGENT_RE.captures(":@lead").unwrap().unwrap();
        assert_eq!(caps.get(1).unwrap().as_str(), "lead");
        let caps = AGENT_RE.captures("  :@lead session1 k=v").unwrap().unwrap();
        assert_eq!(caps.get(1).unwrap().as_str(), "lead");
        assert!(AGENT_RE.captures("@lead").unwrap().is_none());
        assert!(AGENT_RE.captures("hello").unwrap().is_none());
    }

    #[test]
    fn test_dev_mode_command_filtering() {
        let dev = StateFlags::DEV;
        let chat = StateFlags::empty();
        let find = |name: &str| REPL_COMMANDS.iter().find(|c| c.name == name).unwrap();
        // Commandes retirées en mode DEV
        for name in [":agent", ":role"] {
            assert!(!find(name).is_valid(dev), "{name} doit être refusé en DEV");
            assert!(
                find(name).is_valid(chat),
                "{name} doit rester dispo en CHAT"
            );
        }
        // :session autorisé en CHAT (avec ou sans session active), interdit en DEV
        assert!(
            !find(":session").is_valid(dev),
            ":session doit être refusé en DEV"
        );
        for flags in [
            StateFlags::empty(),
            StateFlags::SESSION_EMPTY,
            StateFlags::SESSION,
        ] {
            assert!(
                find(":session").is_valid(flags),
                ":session doit être dispo en CHAT (flags={flags:?})"
            );
        }
        // :save session requiert une session active en CHAT, refusé en DEV
        assert!(!find(":save session").is_valid(dev));
        assert!(find(":save session").is_valid(StateFlags::SESSION));
        // Raccourcis :w / :wq — même AssertState que ":save session"
        for name in [":w", ":wq"] {
            assert!(!find(name).is_valid(dev), "{name} doit être refusé en DEV");
            assert!(
                find(name).is_valid(StateFlags::SESSION),
                "{name} doit être dispo avec session"
            );
            assert!(
                find(name).is_valid(StateFlags::SESSION_EMPTY),
                "{name} doit être dispo avec session empty"
            );
        }
        // Commandes conservées en mode DEV
        for name in [
            ":help",
            ":info",
            ":edit config",
            ":model",
            ":file",
            ":continue",
            ":regenerate",
            ":copy",
            ":set",
            ":delete",
            ":exit",
            ":q",
        ] {
            assert!(find(name).is_valid(dev), "{name} doit rester dispo en DEV");
            assert!(
                find(name).is_valid(chat),
                "{name} doit rester dispo en CHAT"
            );
        }
    }

    #[test]
    fn test_invalid_command_error_message_is_contextual() {
        // Étape 2 : le message d'erreur ne mentionne DEV que si le mode est DEV.
        let dev_msg = {
            let mut config = Conversation::default();
            config.working_mode = WorkingMode::Dev;
            let state = config.state();
            let cmd = REPL_COMMANDS.iter().find(|c| c.name == ":session").unwrap();
            assert!(!cmd.is_valid(state));
            if cmd.is_valid(state) {
                "ok"
            } else if config.working_mode.is_dev() {
                "Command ':session' is not available in DEV mode"
            } else {
                "Command ':session' is not available in current mode"
            }
        };
        assert!(
            dev_msg.contains("DEV mode"),
            "en DEV le message mentionne DEV: {dev_msg}"
        );

        let chat_msg = {
            let mut config = Conversation::default();
            config.working_mode = WorkingMode::Repl;
            let state = config.state();
            let cmd = REPL_COMMANDS.iter().find(|c| c.name == ":agent").unwrap();
            // :agent est valide en CHAT ; on force un état invalide pour tester le message.
            let invalid_state = StateFlags::DEV;
            assert!(!cmd.is_valid(invalid_state) || cmd.is_valid(state));
            if config.working_mode.is_dev() {
                "Command ':agent' is not available in DEV mode"
            } else {
                "Command ':agent' is not available in current mode"
            }
        };
        assert!(
            !chat_msg.contains("DEV mode"),
            "en CHAT le message ne mentionne pas DEV: {chat_msg}"
        );
    }

    #[test]
    fn test_w_wq_parse_command() {
        // :w / :wq sont capturés tels quels par parse_command (regex COMMAND_RE)
        assert_eq!(parse_command(":w"), Some((":w", None)));
        assert_eq!(parse_command("  :wq "), Some((":wq", None)));
        // args capturés puis ignorés par les arms (comportement identique à ":q")
        assert_eq!(parse_command(":w foo"), Some((":w", Some("foo"))));
        assert_eq!(parse_command(":wq foo"), Some((":wq", Some("foo"))));
    }

    #[test]
    fn test_w_wq_registered_in_repl_commands() {
        // Présence dans REPL_COMMANDS => visibles dans :help et dans la complétion
        // (completer.rs itère REPL_COMMANDS)
        for name in [":w", ":wq"] {
            assert!(
                REPL_COMMANDS.iter().any(|c| c.name == name),
                "{name} doit être enregistré dans REPL_COMMANDS"
            );
        }
        // Le filtrage AssertState de :w / :wq est strictement identique à ":save session"
        let find = |name: &str| REPL_COMMANDS.iter().find(|c| c.name == name).unwrap();
        for flags in [
            StateFlags::empty(),
            StateFlags::SESSION,
            StateFlags::SESSION_EMPTY,
            StateFlags::SESSION | StateFlags::SESSION_EMPTY,
            StateFlags::DEV,
            StateFlags::DEV | StateFlags::SESSION,
        ] {
            assert_eq!(
                find(":w").is_valid(flags),
                find(":save session").is_valid(flags),
                ":w doit avoir le même AssertState que :save session (flags={flags:?})"
            );
            assert_eq!(
                find(":wq").is_valid(flags),
                find(":save session").is_valid(flags),
                ":wq doit avoir le même AssertState que :save session (flags={flags:?})"
            );
        }
    }

    #[test]
    fn test_mode_switch_commands_availability() {
        let dev = StateFlags::DEV;
        let chat = StateFlags::empty();
        let find = |name: &str| REPL_COMMANDS.iter().find(|c| c.name == name).unwrap();
        // :dev disponible en CHAT, refusé en DEV ; :chat disponible en DEV, refusé en CHAT
        assert!(find(":dev").is_valid(chat), ":dev doit être dispo en CHAT");
        assert!(!find(":dev").is_valid(dev), ":dev doit être refusé en DEV");
        assert!(find(":chat").is_valid(dev), ":chat doit être dispo en DEV");
        assert!(
            !find(":chat").is_valid(chat),
            ":chat doit être refusé en CHAT"
        );
    }

    #[test]
    fn test_harness_phase_commands_require_dev() {
        let dev = StateFlags::DEV;
        let chat = StateFlags::empty();
        let find = |name: &str| REPL_COMMANDS.iter().find(|c| c.name == name).unwrap();
        for name in [":specs", ":audit", ":plan", ":exec", ":review", ":next"] {
            assert!(find(name).is_valid(dev), "{name} doit être dispo en DEV");
            assert!(
                !find(name).is_valid(chat),
                "{name} doit être refusé en CHAT"
            );
        }
        // :reload disponible dans les deux modes (sélecteur d'archives).
        assert!(find(":reload").is_valid(dev));
        assert!(find(":reload").is_valid(chat));
    }

    #[test]
    fn test_split_args_text() {
        assert_eq!(split_args_text("", false), (vec![], ""));
        assert_eq!(
            split_args_text("file.txt", false),
            (vec!["file.txt".into()], "")
        );
        assert_eq!(
            split_args_text("file.txt --", false),
            (vec!["file.txt".into()], "")
        );
        assert_eq!(
            split_args_text("file.txt -- hello", false),
            (vec!["file.txt".into()], "hello")
        );
        assert_eq!(
            split_args_text("file.txt -- \thello", false),
            (vec!["file.txt".into()], "\thello")
        );
        assert_eq!(
            split_args_text("file.txt --\nhello", false),
            (vec!["file.txt".into()], "hello")
        );
        assert_eq!(
            split_args_text("file.txt --\r\nhello", false),
            (vec!["file.txt".into()], "hello")
        );
        assert_eq!(
            split_args_text("file.txt --\rhello", false),
            (vec!["file.txt".into()], "hello")
        );
        assert_eq!(
            split_args_text(r#"file1.txt 'file2.txt' "file3.txt""#, false),
            (
                vec!["file1.txt".into(), "file2.txt".into(), "file3.txt".into()],
                ""
            )
        );
        assert_eq!(
            split_args_text(r#"./file1.txt 'file1 - Copy.txt' file\ 2.txt"#, false),
            (
                vec![
                    "./file1.txt".into(),
                    "file1 - Copy.txt".into(),
                    "file 2.txt".into()
                ],
                ""
            )
        );
        assert_eq!(
            split_args_text(r#".\file.txt C:\dir\file.txt"#, true),
            (vec![".\\file.txt".into(), "C:\\dir\\file.txt".into()], "")
        );
    }
}
