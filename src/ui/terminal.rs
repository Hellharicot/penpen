//! Plain terminal implementation of `domain::ui_port::Ui`, plus terminal input helpers.
use super::mascot;
use crate::base::abort_signal::AbortSignal;
use crate::base::icons::{ARCHIVE, FAILED, NEXT, OK, PAUSED, TOOLS, WARNING};
use crate::base::style::{Role, error_text, paint};
use crate::base::terminal::newline_prefix_for_col;
use crate::base::text::fuzzy_filter;
use crate::domain::ui_port::{self, Eye, Kind, Message, Pick, Ui};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use inquire::{Confirm, InquireError, MultiSelect, Password, PasswordDisplayMode, Select, Text};

use std::time::Duration;

/// For what must start on its own line, such as a tool call after streamed text.
pub fn ensure_newline_if_needed() -> &'static str {
    match crossterm::cursor::position() {
        Ok((col, _)) => newline_prefix_for_col(col),
        Err(_) => "",
    }
}

pub fn poll_abort_signal(abort_signal: &AbortSignal) -> Result<bool> {
    // Under the TUI, the event loop owns stdin; polling crossterm here would steal keys.
    if ui_port::is_tui() {
        return Ok(abort_signal.aborted());
    }
    if crossterm::event::poll(Duration::from_millis(25))?
        && let Event::Key(key) = event::read()?
    {
        match key.code {
            KeyCode::Char('c') if key.modifiers == KeyModifiers::CONTROL => {
                abort_signal.set_ctrlc();
                return Ok(true);
            }
            KeyCode::Char('d') if key.modifiers == KeyModifiers::CONTROL => {
                abort_signal.set_ctrld();
                return Ok(true);
            }
            _ => {}
        }
    }
    Ok(false)
}

/// The terminal, as PenPen has always used it: lines printed, and inquire to ask.
pub struct Terminal;

fn print_tool_detail(detail: &str) {
    if detail.is_empty() {
        return;
    }
    for line in detail.split('\n') {
        println!("{}", paint(Role::Dim, &format!("  │ {line}")));
    }
}

impl Ui for Terminal {
    fn show(&self, message: Message) {
        match message {
            Message::Note(Kind::Dim, text) => println!("{}", paint(Role::Dim, &text)),
            Message::Note(kind, text) => {
                let icon = match kind {
                    Kind::Done => OK,
                    Kind::Next => NEXT,
                    Kind::Paused => PAUSED,
                    Kind::Warning => WARNING,
                    Kind::Failed | Kind::Dim => FAILED,
                };
                println!("{icon} {text}");
            }
            Message::Text(text) => println!("{text}"),
            Message::Heading(title) => println!("\n───── {title} ─────"),
            Message::Mood {
                eye,
                fallback,
                text,
            } => mascot::draw_mood(eye, fallback, &text),
            Message::Hello(lines) => mascot::draw_hello(&lines),
            Message::ToolCall { name, detail } | Message::HistoryToolCall { name, detail, .. } => {
                println!("{}", paint(Role::Dim, &format!("{TOOLS} {name}")));
                print_tool_detail(&detail);
            }
            Message::HistoryUser { text, compressed } => {
                let line = format!(">> {text}");
                if compressed {
                    println!("{}", paint(Role::Dim, &line));
                } else {
                    println!("{line}");
                }
            }
            Message::HistoryAssistant {
                answer, compressed, ..
            } => {
                if compressed {
                    println!("{}", paint(Role::Dim, &answer));
                } else {
                    println!("{answer}");
                }
            }
            Message::HistoryCompressedSummary(summary) => {
                println!(
                    "{}",
                    paint(Role::Dim, &format!("{ARCHIVE} Compressed summary"))
                );
                for line in summary.lines() {
                    println!("{}", paint(Role::Dim, &format!("  │ {line}")));
                }
            }
            Message::HistoryDivider { label, .. } => {
                println!("{}", paint(Role::Dim, &format!("───── {label} ─────")));
            }
        }
    }

    fn choose(&self, title: &str, options: &[String]) -> Option<usize> {
        if options.is_empty() {
            return None;
        }
        let hinted: Vec<String> = options
            .iter()
            .enumerate()
            .map(|(i, o)| match i < 9 {
                true => format!("[{}] {o}", i + 1),
                false => o.clone(),
            })
            .collect();
        let title = format!(
            "{title} (shortcuts 1-{}, ↑/↓ + Enter)",
            options.len().min(9)
        );
        match Select::new(&title, hinted.clone())
            .with_vim_mode(true)
            .prompt()
        {
            Ok(choice) => hinted.iter().position(|o| *o == choice),
            Err(InquireError::OperationCanceled) | Err(InquireError::OperationInterrupted) => None,
            Err(e) => {
                eprintln!("Menu error: {e}");
                None
            }
        }
    }

    fn choose_many(
        &self,
        title: &str,
        options: &[String],
        chosen: &[usize],
        help: &str,
    ) -> Option<Vec<usize>> {
        let items: Vec<PickItem> = (0..options.len())
            .map(|index| PickItem {
                index,
                texts: options,
            })
            .collect();
        let mut select = MultiSelect::new(title, items)
            .with_default(chosen)
            .with_page_size(15);
        if !help.is_empty() {
            select = select.with_help_message(help);
        }
        let picked = select.prompt_skippable().ok()??;
        Some(picked.into_iter().map(|v| v.index).collect())
    }

    fn secret(&self, prompt: &str, help: &str) -> Option<String> {
        let mut password = Password::new(prompt)
            .with_display_mode(PasswordDisplayMode::Masked)
            .without_confirmation();
        if !help.is_empty() {
            password = password.with_help_message(help);
        }
        password.prompt().ok()
    }

    fn pick(&self, pick: &Pick) -> Option<usize> {
        if let Some(header) = &pick.header {
            println!("{}", paint(Role::Dim, header));
        }
        let items: Vec<PickItem> = (0..pick.items.len())
            .map(|index| PickItem {
                index,
                texts: &pick.items,
            })
            .collect();
        // On the name alone, as the items have colors and descriptions. All alike, so they
        // stay in order.
        let matches = |typed: &str, item: &PickItem, _: &str, _: usize| {
            let name = pick.names[item.index].as_str();
            (!fuzzy_filter(vec![name], |v| v, typed).is_empty()).then_some(0)
        };
        let chosen = Select::new(&pick.title, items)
            .with_help_message(&pick.help)
            .with_page_size(15)
            .with_starting_cursor(pick.start)
            .with_scorer(&matches)
            .with_formatter(&|item| pick.names[item.value.index].clone())
            .prompt_skippable()
            .ok()??;
        Some(chosen.index)
    }

    fn confirm(&self, prompt: &str, default_yes: bool) -> Option<bool> {
        match Confirm::new(prompt).with_default(default_yes).prompt() {
            Ok(value) => Some(value),
            Err(InquireError::OperationCanceled) | Err(InquireError::OperationInterrupted) => None,
            Err(e) => {
                eprintln!("Confirm error: {e}");
                None
            }
        }
    }

    fn edit_text(&self, prompt: &str, initial: &str) -> Option<String> {
        let text = Text::new(prompt)
            .with_initial_value(initial)
            .prompt()
            .ok()?;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_string())
    }

    fn answer(&self, prompt: &str) -> Option<String> {
        Text::new(prompt).prompt().ok()
    }

    fn spinner(&self, _message: Option<&str>) -> bool {
        false
    }

    fn start_spinner(&self, message: &str, abort_signal: &AbortSignal) -> Option<Box<dyn Send>> {
        if !*crate::base::IS_STDOUT_TERMINAL {
            return None;
        }
        Some(super::spinner::start_terminal_spinner(
            message,
            abort_signal.clone(),
            poll_abort_signal,
        ))
    }

    fn error(&self, text: &str) -> bool {
        eprintln!("{}", error_text(text));
        true
    }

    fn set_mood(&self, eye: Eye) {
        mascot::set_mood(eye);
    }

    fn set_mascot(&self, is_on: bool) {
        mascot::set_mascot(is_on);
    }

    fn mascot_head(&self) -> String {
        mascot::head()
    }

    fn is_mascot_shown(&self) -> bool {
        mascot::is_shown()
    }

    fn start_line(&self) {
        print!("{}", ensure_newline_if_needed());
    }
}

/// An item of a list, as inquire shows it: it keeps its index.
struct PickItem<'a> {
    index: usize,
    texts: &'a [String],
}

impl std::fmt::Display for PickItem<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.texts[self.index])
    }
}
