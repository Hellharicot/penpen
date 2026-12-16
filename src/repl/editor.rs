//! The line editor: completion, highlighting, keybindings and multi-line input.
use super::completer::ReplCompleter;
use super::completion_menu::CompletionMenu;
use super::highlighter::ReplHighlighter;
use crate::chat::AppContext;
use crate::utils::temp_file;

use anyhow::Result;
use crossterm::cursor::SetCursorStyle;
use reedline::{
    CursorConfig, EditCommand, EditMode, Emacs, KeyCode, KeyModifiers, Keybindings, Reedline,
    ReedlineEvent, ReedlineMenu, ValidationResult, Validator, Vi, default_emacs_keybindings,
    default_vi_insert_keybindings, default_vi_normal_keybindings, default_vi_visual_keybindings,
};

use std::process;

const MENU_NAME: &str = "completion_menu";

pub fn create_editor(config: &AppContext) -> Result<Reedline> {
    let completer = ReplCompleter::new(&config.conversation);
    let highlighter = ReplHighlighter::new();
    let menu = create_menu();
    let edit_mode = create_edit_mode(config);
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
    // What the build does in the background, printed above the line being typed.
    let printer = reedline::ExternalPrinter::<String>::new(200);
    crate::harness::build::set_printer(printer.sender());
    editor = editor.with_external_printer(printer);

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
        extra_keybindings(&mut insert_keybindings);
        Box::new(Vi::new(
            insert_keybindings,
            default_vi_normal_keybindings(),
            default_vi_visual_keybindings(),
        ))
    } else {
        let mut keybindings = default_emacs_keybindings();
        extra_keybindings(&mut keybindings);
        Box::new(Emacs::new(keybindings))
    };
    edit_mode
}

fn create_menu() -> ReedlineMenu {
    ReedlineMenu::EngineCompleter(Box::new(CompletionMenu::new(MENU_NAME)))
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
