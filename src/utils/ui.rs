//! What PenPen shows and asks, through one interface: the logic says what happens and asks
//! its questions here, and never prints or prompts itself. The terminal answers today; the
//! terminal UI of ADR 0002 implements the same trait later.
//!
//! The macros mirror `println!`: `say!(Done, "task {} done.", id)`, `show!("  {}", line)`.
use super::icons::{FAILED, NEXT, OK, PAUSED, WARNING};
use super::style::{Role, paint};

use inquire::{Confirm, InquireError, Select, Text};

use std::sync::{LazyLock, RwLock};

/// What a note is about: it decides its icon, and its color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something was done.
    Done,
    /// What happens next.
    Next,
    /// Something waits, for the user or for later.
    Paused,
    Warning,
    Failed,
    /// A detail, which can be skipped.
    Dim,
}

/// What the logic shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Note(Kind, String),
    /// Already laid out, such as a list or a diff: shown as it is.
    Text(String),
    /// Starts a part, such as a review that is finished.
    Heading(String),
}

/// Everything PenPen shows and asks goes through it.
pub trait Ui {
    fn show(&self, message: Message);
    /// The index of the option chosen, or `None` when the user cancels.
    fn choose(&self, title: &str, options: &[String]) -> Option<usize>;
    /// `None` when the user cancels.
    fn confirm(&self, prompt: &str, default_yes: bool) -> Option<bool>;
    /// A text to change, starting from `initial`: `None` when cancelled or empty.
    fn edit_text(&self, prompt: &str, initial: &str) -> Option<String>;
    /// A free answer, which can be empty: `None` when it cannot be asked.
    fn answer(&self, prompt: &str) -> Option<String>;
    /// What follows starts on a line of its own, such as after a reply that streamed.
    fn start_line(&self) {}
}

static UI: LazyLock<RwLock<Box<dyn Ui + Send + Sync>>> =
    LazyLock::new(|| RwLock::new(Box::new(Terminal)));

/// Replaces the UI of the whole process, such as by the terminal UI.
#[allow(dead_code)]
pub fn set_ui(ui: Box<dyn Ui + Send + Sync>) {
    *UI.write().unwrap_or_else(|v| v.into_inner()) = ui;
}

fn with<T>(f: impl FnOnce(&dyn Ui) -> T) -> T {
    let mut f = Some(f);
    #[cfg(test)]
    if let Some(found) = recorder::with(|ui| f.take().map(|f| f(ui))).flatten() {
        return found;
    }
    let ui = UI.read().unwrap_or_else(|v| v.into_inner());
    let f = f.take().expect("not used yet");
    f(ui.as_ref())
}

pub fn note(kind: Kind, text: &str) {
    with(|ui| ui.show(Message::Note(kind, text.to_string())));
}

pub fn text(text: &str) {
    with(|ui| ui.show(Message::Text(text.to_string())));
}

pub fn start_line() {
    with(|ui| ui.start_line());
}

pub fn heading(title: &str) {
    with(|ui| ui.show(Message::Heading(title.to_string())));
}

pub fn choose(title: &str, options: &[String]) -> Option<usize> {
    with(|ui| ui.choose(title, options))
}

pub fn confirm(prompt: &str, default_yes: bool) -> Option<bool> {
    with(|ui| ui.confirm(prompt, default_yes))
}

pub fn edit_text(prompt: &str, initial: &str) -> Option<String> {
    with(|ui| ui.edit_text(prompt, initial))
}

pub fn answer(prompt: &str) -> Option<String> {
    with(|ui| ui.answer(prompt))
}

/// `say!(Done, "task {} done.", id)`: a note of that kind.
macro_rules! say {
    ($kind:ident, $($arg:tt)*) => {
        $crate::utils::ui::note($crate::utils::ui::Kind::$kind, &format!($($arg)*))
    };
}

/// `show!("  {}", line)`: a line as it is. `show!()` is an empty one.
macro_rules! show {
    () => {
        $crate::utils::ui::text("")
    };
    ($($arg:tt)*) => {
        $crate::utils::ui::text(&format!($($arg)*))
    };
}

pub(crate) use {say, show};

/// The terminal, as PenPen has always used it: lines printed, and inquire to ask.
pub struct Terminal;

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

    fn start_line(&self) {
        print!("{}", super::ensure_newline_if_needed());
    }
}

/// For tests: what the code of this thread shows, and the answers it gets.
#[cfg(test)]
pub mod recorder {
    use super::{Message, Ui};

    use std::cell::RefCell;
    use std::collections::VecDeque;

    #[derive(Default)]
    pub struct Recorder {
        pub shown: RefCell<Vec<Message>>,
        /// Given in order to the questions; `None` when there are no more.
        pub answers: RefCell<VecDeque<String>>,
    }

    impl Recorder {
        fn next(&self) -> Option<String> {
            self.answers.borrow_mut().pop_front()
        }
    }

    impl Ui for Recorder {
        fn show(&self, message: Message) {
            self.shown.borrow_mut().push(message);
        }

        fn choose(&self, _title: &str, options: &[String]) -> Option<usize> {
            let answer = self.next()?;
            options.iter().position(|v| v.contains(&answer))
        }

        fn confirm(&self, _prompt: &str, _default_yes: bool) -> Option<bool> {
            self.next().map(|v| v == "yes")
        }

        fn edit_text(&self, _prompt: &str, _initial: &str) -> Option<String> {
            self.next().filter(|v| !v.is_empty())
        }

        fn answer(&self, _prompt: &str) -> Option<String> {
            self.next()
        }
    }

    thread_local! {
        static RECORDER: RefCell<Option<Recorder>> = const { RefCell::new(None) };
    }

    pub(super) fn with<T>(f: impl FnOnce(&dyn Ui) -> T) -> Option<T> {
        RECORDER.with(|v| v.borrow().as_ref().map(|ui| f(ui)))
    }

    /// Runs `test` with this UI on this thread, then returns what it showed.
    pub fn record(answers: &[&str], test: impl FnOnce()) -> Vec<Message> {
        let recorder = Recorder {
            answers: RefCell::new(answers.iter().map(|v| v.to_string()).collect()),
            ..Default::default()
        };
        RECORDER.with(|v| *v.borrow_mut() = Some(recorder));
        test();
        let recorder = RECORDER.with(|v| v.borrow_mut().take()).unwrap_or_default();
        recorder.shown.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::recorder::record;
    use super::{Kind, Message, choose, confirm};

    #[test]
    fn what_the_logic_shows_and_asks_goes_through_the_ui() {
        let mut chosen = None;
        let mut confirmed = None;
        let shown = record(&["second", "yes"], || {
            super::say!(Done, "task {} done.", "T-1");
            super::show!("  a line");
            super::show!();
            chosen = choose("Which?", &["first".into(), "second".into()]);
            confirmed = confirm("Sure?", false);
        });
        assert_eq!(
            shown,
            [
                Message::Note(Kind::Done, "task T-1 done.".into()),
                Message::Text("  a line".into()),
                Message::Text(String::new()),
            ]
        );
        assert_eq!((chosen, confirmed), (Some(1), Some(true)));
    }
}
