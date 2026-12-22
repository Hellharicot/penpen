//! The build lane in the background, while the user talks to the design.
//!
//! - What it does shows as one line per step, above the line the user types.
//! - What it asks waits in a queue: `:answer` hands the terminal over to it for one whole
//!   question, such as a commit to approve with its diff, then takes it back.
//! - `:stop` stops it, and `:resume` starts it again from where it was.
//!
//! The rest of what it shows is dropped from the screen: it is in the log and in the
//! sessions of its agents.
use crate::chat::AppContext;
use crate::harness::flow::lanes;
use crate::harness::lane;
use crate::harness::lane::Lane;
use crate::utils::ui::{Message, Pick, Terminal, Ui};
use crate::utils::{AbortSignal, create_abort_signal};

use anyhow::Result;
use parking_lot::{Condvar, Mutex};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static RUNNING: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static FINAL_REVIEW_INCREMENT: Mutex<Option<String>> = Mutex::new(None);
static SIGNAL: Mutex<Option<AbortSignal>> = Mutex::new(None);
/// The task or deliverable whose work the user stopped: the lead asks how to go on.
static STOPPED_ON: Mutex<Option<String>> = Mutex::new(None);

pub fn set_final_review_increment(increment: Option<String>) {
    *FINAL_REVIEW_INCREMENT.lock() = increment;
}

pub fn final_review_increment() -> Option<String> {
    FINAL_REVIEW_INCREMENT.lock().clone()
}

/// One line in the Build circuit of the TUI, or plain text outside it.
pub fn step(text: &str) {
    let summary = text.lines().next().unwrap_or_default();
    if crate::utils::ui::step(summary) {
        return;
    }
    Terminal.show(Message::Text(format!("  build │ {summary}")));
}

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

/// Starts the build in the background with `work`, unless it runs already. Returns whether
/// it started. `on_exit` runs after `RUNNING` is false, so a queued lane can start without the
/// previous lane clearing its new `RUNNING` flag when it returns.
pub fn start<F, Fut>(config: &AppContext, work: F, on_exit: fn()) -> Result<bool>
where
    F: FnOnce(AppContext, AbortSignal) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(false);
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    if !crate::utils::ui::is_tui() {
        crate::utils::ui::set_ui(Box::new(LaneUi));
    }
    let signal = create_abort_signal();
    *SIGNAL.lock() = Some(signal.clone());
    let started = lanes::spawn_build(config, move |build| async move {
        work(build, signal).await;
        RUNNING.store(false, Ordering::SeqCst);
        GENERATION.fetch_add(1, Ordering::SeqCst);
        on_exit();
    });
    if let Err(err) = started {
        RUNNING.store(false, Ordering::SeqCst);
        return Err(err);
    }
    Ok(true)
}

/// As CTRL+C did when the build ran in front: it stops where it is. Returns whether it ran.
pub fn stop() -> bool {
    if !is_running() {
        return false;
    }
    if let Some(signal) = SIGNAL.lock().as_ref() {
        signal.set_ctrlc();
    }
    // Wake any question blocked waiting for `:answer` or in the TUI approval queue.
    crate::utils::ui::cancel_build_prompts();
    CHANGED.notify_all();
    true
}

fn is_stopped() -> bool {
    SIGNAL.lock().as_ref().is_some_and(|s| s.aborted_ctrlc())
}

fn is_current_lane_stopped() -> bool {
    match lane::current() {
        Lane::Plan => crate::harness::flow::plan::is_stopped(),
        Lane::Build => is_stopped(),
        Lane::Design => false,
    }
}

/// Wakes any background lane waiting for a non-TUI terminal turn.
pub fn notify_queue() {
    CHANGED.notify_all();
}

fn lane_step(text: &str) {
    match lane::current() {
        Lane::Plan => crate::harness::flow::plan::step(text),
        _ => step(text),
    }
}

/// The feature was closed by the build: the design starts a new one on the next message.
static NEW_FEATURE: AtomicBool = AtomicBool::new(false);

/// The feature is closed: the design starts a new one with the user's next message.
pub fn request_new_feature() {
    NEW_FEATURE.store(true, Ordering::SeqCst);
}

pub fn take_new_feature() -> bool {
    NEW_FEATURE.swap(false, Ordering::SeqCst)
}

/// The user stopped the work on `id`: the build asks them how the lead goes on.
pub fn stopped_on(id: &str) {
    *STOPPED_ON.lock() = Some(id.to_string());
}

pub fn take_stopped_on() -> Option<String> {
    STOPPED_ON.lock().take()
}

/// The questions of the build, and who has the terminal.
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
    if is_current_lane_stopped() {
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
        if is_current_lane_stopped() {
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
        return (!is_current_lane_stopped()).then_some(Turn { id: None });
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

    #[tokio::test]
    async fn a_reply_is_drained_until_done_while_its_sender_lives() {
        use crate::client::SseEvent;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(SseEvent::Text("hello".into())).unwrap();
        tx.send(SseEvent::Done).unwrap();
        let drained = crate::render::drain_stream(rx);
        let drained = tokio::time::timeout(std::time::Duration::from_secs(1), drained);
        assert!(drained.await.is_ok(), "it waited for the sender to go");
        drop(tx);
    }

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

    #[test]
    fn stop_wakes_a_waiting_question() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let signal = crate::utils::create_abort_signal();
        *super::SIGNAL.lock() = Some(signal.clone());
        super::RUNNING.store(true, std::sync::atomic::Ordering::SeqCst);
        let handle =
            crate::harness::flow::lanes::spawn_build(&AppContext::default(), move |_| async move {
                let got = super::turn_async("Run `cargo run`?").await;
                sender.send(got.is_some()).unwrap();
            })
            .unwrap();
        while waiting().is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(super::stop());
        handle.join().unwrap();
        super::RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        *super::SIGNAL.lock() = None;
        assert!(!receiver.recv().unwrap(), "aborted turn must return None");
        assert!(
            waiting().is_empty(),
            "aborted question must be removed from queue"
        );
    }
}
