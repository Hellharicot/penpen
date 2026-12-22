//! What the background lanes share: the terminal, which each takes for one whole question at a
//! time, how they show their steps, and how they are stopped. `build` and `plan` run them.
use crate::harness::lane;
use crate::harness::lane::Lane;
use crate::utils::AbortSignal;
use crate::utils::ui::{Message, Pick, Terminal, Ui};

use parking_lot::{Condvar, Mutex};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

static BUILD_SIGNAL: Mutex<Option<AbortSignal>> = Mutex::new(None);
static PLAN_SIGNAL: Mutex<Option<AbortSignal>> = Mutex::new(None);

/// `None` for the design, which runs in front: nothing stops it from here.
fn signal_of(lane: Lane) -> Option<&'static Mutex<Option<AbortSignal>>> {
    match lane {
        Lane::Build => Some(&BUILD_SIGNAL),
        Lane::Plan => Some(&PLAN_SIGNAL),
        Lane::Design => None,
    }
}

/// What stops the lane, from its start on.
pub fn set_signal(lane: Lane, signal: AbortSignal) {
    if let Some(slot) = signal_of(lane) {
        *slot.lock() = Some(signal);
    }
}

fn is_stopped(lane: Lane) -> bool {
    signal_of(lane).is_some_and(|v| v.lock().as_ref().is_some_and(|s| s.aborted_ctrlc()))
}

/// Stops the lane, and wakes its question blocked waiting for `:answer` or in the TUI
/// approval queue.
pub fn stop(lane: Lane) {
    if let Some(slot) = signal_of(lane)
        && let Some(signal) = slot.lock().as_ref()
    {
        signal.set_ctrlc();
    }
    match lane {
        Lane::Build => crate::utils::ui::cancel_build_prompts(),
        Lane::Plan => crate::utils::ui::cancel_plan_prompts(),
        Lane::Design => {}
    }
    CHANGED.notify_all();
}

/// One line for the lane: in its circuit of the TUI, or as plain text outside it.
pub fn step(lane: Lane, text: &str) {
    let summary = text.lines().next().unwrap_or_default();
    if crate::utils::ui::step(summary) {
        return;
    }
    let name = match lane {
        Lane::Plan => "plan",
        _ => "build",
    };
    Terminal.show(Message::Text(format!("  {name} │ {summary}")));
}

fn lane_step(text: &str) {
    step(lane::current(), text);
}

/// The questions of the background lanes, and who has the terminal.
#[derive(Default)]
struct Queue {
    waiting: VecDeque<(u64, String)>,
    /// The question whose turn it is: the user answers it.
    granted: Option<u64>,
    next: u64,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    waiting: VecDeque::new(),
    granted: None,
    next: 1,
});
static CHANGED: Condvar = Condvar::new();
/// The build has the terminal, for one whole question.
static HANDED: AtomicBool = AtomicBool::new(false);

/// The terminal, for one whole question of the build: released when dropped.
pub struct Turn {
    id: Option<u64>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let Some(id) = self.id else {
            return;
        };
        let mut queue = QUEUE.lock();
        if queue.granted == Some(id) {
            queue.granted = None;
            HANDED.store(false, Ordering::SeqCst);
        }
        queue.waiting.retain(|(v, _)| *v != id);
        CHANGED.notify_all();
    }
}

/// In a background lane (`Plan` or `Build`), waits until the user gives it the terminal
/// with `:answer`. In `Design`, or while a background lane already holds the terminal, it
/// returns at once. Returns `None` if the lane was stopped (`:stop`) before the turn was granted.
pub fn turn(title: &str) -> Option<Turn> {
    if !lane::current().is_background() || HANDED.load(Ordering::SeqCst) {
        return Some(Turn { id: None });
    }
    if is_stopped(lane::current()) {
        return None;
    }
    // Under the TUI, background lane output goes to its own circuit buffer and prompts queue in the TUI.
    if crate::utils::ui::is_tui() {
        return Some(Turn { id: None });
    }
    let mut queue = QUEUE.lock();
    let id = queue.next;
    queue.next += 1;
    queue.waiting.push_back((id, title.to_string()));
    drop(queue);
    lane_step(&format!("waits for you: {} — `:answer`", first_line(title)));
    let mut queue = QUEUE.lock();
    while queue.granted != Some(id) {
        if is_stopped(lane::current()) {
            queue.waiting.retain(|(v, _)| *v != id);
            return None;
        }
        CHANGED.wait(&mut queue);
    }
    Some(Turn { id: Some(id) })
}

/// Async version of [`turn`] that does not block the lane's Tokio runtime thread.
pub async fn turn_async(title: &str) -> Option<Turn> {
    if !lane::current().is_background() || HANDED.load(Ordering::SeqCst) {
        return Some(Turn { id: None });
    }
    if crate::utils::ui::is_tui() {
        return (!is_stopped(lane::current())).then_some(Turn { id: None });
    }
    let title = title.to_string();
    tokio::task::spawn_blocking(move || turn(&title))
        .await
        .ok()
        .flatten()
}

fn first_line(text: &str) -> &str {
    text.lines()
        .find(|v| !v.trim().is_empty())
        .unwrap_or_default()
        .trim()
}

/// What the build waits for, the first first.
pub fn waiting() -> Vec<String> {
    QUEUE
        .lock()
        .waiting
        .iter()
        .map(|(_, v)| first_line(v).to_string())
        .collect()
}

/// Gives the terminal to the first question of the build, and waits until it is answered.
/// Returns `false` when nothing waits.
pub fn answer() -> bool {
    let mut queue = QUEUE.lock();
    let Some((id, _)) = queue.waiting.front().cloned() else {
        return false;
    };
    queue.granted = Some(id);
    HANDED.store(true, Ordering::SeqCst);
    CHANGED.notify_all();
    while queue.granted == Some(id) {
        CHANGED.wait(&mut queue);
    }
    true
}

/// Background lanes show nothing but their steps, and ask only once they have the terminal.
fn is_quiet() -> bool {
    lane::current().is_background() && !HANDED.load(Ordering::SeqCst)
}

/// The UI of the whole process once background lanes can run: as the terminal, except for
/// background lanes (`Plan`, `Build`), which show only their steps and ask only through `turn`.
pub struct LaneUi;

impl Ui for LaneUi {
    /// Background lanes say one line per step: what happens next, what went well or wrong.
    /// Their details, lists and diffs stay in the log.
    fn show(&self, message: Message) {
        if !is_quiet() {
            return Terminal.show(message);
        }
        use crate::utils::ui::Kind;
        match message {
            Message::Note(Kind::Next | Kind::Paused | Kind::Warning | Kind::Failed, text) => {
                lane_step(&text)
            }
            Message::Mood { text, .. } => lane_step(&text),
            _ => {}
        }
    }

    fn choose(&self, title: &str, options: &[String]) -> Option<usize> {
        let _turn = turn(title)?;
        Terminal.choose(title, options)
    }

    fn choose_many(
        &self,
        title: &str,
        options: &[String],
        chosen: &[usize],
        help: &str,
    ) -> Option<Vec<usize>> {
        let _turn = turn(title)?;
        Terminal.choose_many(title, options, chosen, help)
    }

    fn secret(&self, prompt: &str, help: &str) -> Option<String> {
        let _turn = turn(prompt)?;
        Terminal.secret(prompt, help)
    }

    fn pick(&self, pick: &Pick) -> Option<usize> {
        let _turn = turn(&pick.title)?;
        Terminal.pick(pick)
    }

    fn confirm(&self, prompt: &str, default_yes: bool) -> Option<bool> {
        let _turn = turn(prompt)?;
        Terminal.confirm(prompt, default_yes)
    }

    fn edit_text(&self, prompt: &str, initial: &str) -> Option<String> {
        let _turn = turn(prompt)?;
        Terminal.edit_text(prompt, initial)
    }

    fn answer(&self, prompt: &str) -> Option<String> {
        let _turn = turn(prompt)?;
        Terminal.answer(prompt)
    }

    fn start_line(&self) {
        if !is_quiet() {
            Terminal.start_line();
        }
    }

    fn shows_streams(&self) -> bool {
        !is_quiet()
    }
}

#[cfg(test)]
mod tests {
    use super::{answer, turn, waiting};
    use crate::chat::AppContext;

    #[test]
    fn a_question_of_the_build_waits_for_answer() {
        assert!(!answer(), "nothing waits");
        // In the design, the terminal is there at once.
        drop(turn("not queued"));
        assert!(waiting().is_empty());
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle =
            crate::harness::flow::lanes::spawn_build(&AppContext::default(), move |_| async move {
                let turn = turn("Commit T-3?\nwith its diff").unwrap();
                sender.send(super::is_quiet()).unwrap();
                drop(turn);
            })
            .unwrap();
        while waiting().is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(waiting(), ["Commit T-3?"]);
        assert!(answer());
        handle.join().unwrap();
        assert!(!receiver.recv().unwrap(), "it has the terminal");
        assert!(waiting().is_empty());
    }
}
