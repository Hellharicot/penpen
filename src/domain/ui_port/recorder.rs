//! For tests: what the code of this thread shows, and the answers it gets.

use super::types::{Message, Pick, Ui};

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

    fn secret(&self, _prompt: &str, _help: &str) -> Option<String> {
        self.next()
    }

    fn choose_many(
        &self,
        _title: &str,
        options: &[String],
        _chosen: &[usize],
        _help: &str,
    ) -> Option<Vec<usize>> {
        let answer = self.next()?;
        let wanted: Vec<&str> = answer.split(',').map(str::trim).collect();
        let found = options
            .iter()
            .enumerate()
            .filter(|(_, v)| wanted.iter().any(|w| v.contains(w)));
        Some(found.map(|v| v.0).collect())
    }

    fn pick(&self, pick: &Pick) -> Option<usize> {
        let answer = self.next()?;
        pick.names.iter().position(|v| *v == answer)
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

pub fn is_active() -> bool {
    RECORDER.with(|v| v.borrow().is_some())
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
