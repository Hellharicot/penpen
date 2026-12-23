//! What the background lanes share: the terminal, which each takes for one whole question at a
//! time, how they show their steps, and how they are stopped. `build` and `plan` run them.
use crate::base::AbortSignal;
use crate::domain::ui_port::{Eye, Message, Pick, Ui};
use crate::infra::harness::lane;
use crate::infra::harness::lane::Lane;

use parking_lot::{Condvar, Mutex};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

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
        Lane::Build => crate::domain::ui_port::cancel_build_prompts(),
        Lane::Plan => crate::domain::ui_port::cancel_plan_prompts(),
        Lane::Design => {}
    }
    CHANGED.notify_all();
}

/// One line for the lane: in its circuit of the TUI, or as plain text outside it.
pub fn step(lane: Lane, text: &str) {
    let summary = text.lines().next().unwrap_or_default();
    if crate::domain::ui_port::step(summary) {
        return;
    }
    let name = match lane {
        Lane::Plan => "plan",
        _ => "build",
    };
    let line = Message::Text(format!("  {name} │ {summary}"));
    #[cfg(test)]
    if crate::domain::ui_port::recorder::is_active() {
        crate::domain::ui_port::show_message(line);
        return;
    }
    let inner = {
        let guard = INSTALLED.lock();
        guard
            .as_ref()
            .filter(|(g, _)| crate::domain::ui_port::ui_generation() == *g)
            .and_then(|(_, weak)| weak.upgrade())
    };
    if let Some(inner) = inner {
        inner.show(line);
    } else {
        crate::domain::ui_port::show_message(line);
    }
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
    if crate::domain::ui_port::is_tui() {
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
    if crate::domain::ui_port::is_tui() {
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

static INSTALLED: Mutex<Option<(u64, Weak<dyn Ui + Send + Sync>)>> = Mutex::new(None);

/// Wraps the active non-TUI UI in `LaneUi` (idempotently) so background lanes (`Plan`, `Build`)
/// show only their steps and serialize interactive prompts through [`turn`].
pub fn install_lane_ui() {
    let mut installed = INSTALLED.lock();
    let last_gen = installed.as_ref().map(|(g, _)| *g);
    let mut inner_weak = None;
    let new_gen = crate::domain::ui_port::wrap_ui_if(
        |generation, ui| !ui.is_tui() && ui.is_interactive() && last_gen != Some(generation),
        |inner| {
            inner_weak = Some(Arc::downgrade(&inner));
            Arc::new(LaneUi { inner })
        },
    );
    if let (Some(generation), Some(weak)) = (new_gen, inner_weak) {
        *installed = Some((generation, weak));
    }
}

/// Decorates the active non-TUI UI once background lanes can run: background lanes (`Plan`,
/// `Build`) show only their steps and ask only through [`turn`], while delegating actual I/O
/// to the wrapped UI adapter.
struct LaneUi {
    inner: Arc<dyn Ui + Send + Sync>,
}

impl Ui for LaneUi {
    /// Background lanes say one line per step: what happens next, what went well or wrong.
    /// Their details, lists and diffs stay in the log.
    fn show(&self, message: Message) {
        if !is_quiet() {
            return self.inner.show(message);
        }
        use crate::domain::ui_port::Kind;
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
        self.inner.choose(title, options)
    }

    fn choose_many(
        &self,
        title: &str,
        options: &[String],
        chosen: &[usize],
        help: &str,
    ) -> Option<Vec<usize>> {
        let _turn = turn(title)?;
        self.inner.choose_many(title, options, chosen, help)
    }

    fn secret(&self, prompt: &str, help: &str) -> Option<String> {
        let _turn = turn(prompt)?;
        self.inner.secret(prompt, help)
    }

    fn pick(&self, pick: &Pick) -> Option<usize> {
        let _turn = turn(&pick.title)?;
        self.inner.pick(pick)
    }

    fn confirm(&self, prompt: &str, default_yes: bool) -> Option<bool> {
        let _turn = turn(prompt)?;
        self.inner.confirm(prompt, default_yes)
    }

    fn edit_text(&self, prompt: &str, initial: &str) -> Option<String> {
        let _turn = turn(prompt)?;
        self.inner.edit_text(prompt, initial)
    }

    fn answer(&self, prompt: &str) -> Option<String> {
        let _turn = turn(prompt)?;
        self.inner.answer(prompt)
    }

    fn start_line(&self) {
        if !is_quiet() {
            self.inner.start_line();
        }
    }

    fn shows_streams(&self) -> bool {
        !is_quiet() && self.inner.shows_streams()
    }

    fn is_tui(&self) -> bool {
        self.inner.is_tui()
    }

    fn styled_lines(&self, lines: &[crate::base::style::Line]) -> bool {
        !is_quiet() && self.inner.styled_lines(lines)
    }

    fn stream_start(&self) {
        if !is_quiet() {
            self.inner.stream_start();
        }
    }

    fn stream_thinking(&self, text: &str) {
        if !is_quiet() {
            self.inner.stream_thinking(text);
        }
    }

    fn stream_text(&self, text: &str) {
        if !is_quiet() {
            self.inner.stream_text(text);
        }
    }

    fn stream_end(&self) {
        if !is_quiet() {
            self.inner.stream_end();
        }
    }

    fn error(&self, text: &str) -> bool {
        if is_quiet() {
            false
        } else {
            self.inner.error(text)
        }
    }

    fn spinner(&self, message: Option<&str>) -> bool {
        !is_quiet() && self.inner.spinner(message)
    }

    fn start_spinner(&self, message: &str, abort_signal: &AbortSignal) -> Option<Box<dyn Send>> {
        if is_quiet() {
            None
        } else {
            self.inner.start_spinner(message, abort_signal)
        }
    }

    fn step(&self, text: &str) -> bool {
        self.inner.step(text)
    }

    fn set_mood(&self, eye: Eye) {
        self.inner.set_mood(eye);
    }

    fn set_mascot(&self, is_on: bool) {
        self.inner.set_mascot(is_on);
    }

    fn mascot_head(&self) -> String {
        self.inner.mascot_head()
    }

    fn is_mascot_shown(&self) -> bool {
        self.inner.is_mascot_shown()
    }

    fn cancel_plan_prompts(&self) {
        self.inner.cancel_plan_prompts();
    }

    fn cancel_build_prompts(&self) {
        self.inner.cancel_build_prompts();
    }

    fn suspend_external(&self, work: &mut dyn FnMut()) {
        self.inner.suspend_external(work);
    }

    fn show_diff(&self, title: &str, lines: &[String]) -> bool {
        self.inner.show_diff(title, lines)
    }

    fn show_window(&self, title: &str, lines: &[String]) -> bool {
        self.inner.show_window(title, lines)
    }

    fn set_diff_preview(&self, preview: Option<(&str, &[String])>) {
        self.inner.set_diff_preview(preview);
    }

    fn tool_end(&self) {
        if !is_quiet() {
            self.inner.tool_end();
        }
    }

    fn select_design(&self) {
        self.inner.select_design();
    }

    fn clear_history(&self) {
        self.inner.clear_history();
    }
}

#[cfg(test)]
mod tests {
    use super::{answer, turn, waiting};
    use crate::infra::chat::AppContext;

    #[test]
    fn a_question_of_the_build_waits_for_answer() {
        assert!(!answer(), "nothing waits");
        // In the design, the terminal is there at once.
        drop(turn("not queued"));
        assert!(waiting().is_empty());
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = crate::infra::harness::runtime::lanes::spawn_build(
            &AppContext::default(),
            move |_| async move {
                let turn = turn("Commit T-3?\nwith its diff").unwrap();
                sender.send(super::is_quiet()).unwrap();
                drop(turn);
            },
        )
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
    fn lane_ui_delegates_to_wrapped_ui_adapter() {
        use crate::domain::ui_port::{Message, Pick, Ui};
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct CaptureUi {
            shown: Mutex<Vec<Message>>,
        }

        impl Ui for CaptureUi {
            fn show(&self, message: Message) {
                self.shown.lock().unwrap().push(message);
            }
            fn choose(&self, _title: &str, _options: &[String]) -> Option<usize> {
                Some(2)
            }
            fn choose_many(
                &self,
                _title: &str,
                _options: &[String],
                _chosen: &[usize],
                _help: &str,
            ) -> Option<Vec<usize>> {
                None
            }
            fn secret(&self, _prompt: &str, _help: &str) -> Option<String> {
                None
            }
            fn pick(&self, _pick: &Pick) -> Option<usize> {
                None
            }
            fn confirm(&self, _prompt: &str, _default_yes: bool) -> Option<bool> {
                None
            }
            fn edit_text(&self, _prompt: &str, _initial: &str) -> Option<String> {
                None
            }
            fn answer(&self, _prompt: &str) -> Option<String> {
                None
            }
            fn mascot_head(&self) -> String {
                "( ^ >".to_string()
            }
            fn is_mascot_shown(&self) -> bool {
                true
            }
            fn error(&self, _text: &str) -> bool {
                true
            }
        }

        let inner = Arc::new(CaptureUi::default());
        let lane_ui = super::LaneUi {
            inner: Arc::clone(&inner) as Arc<dyn Ui + Send + Sync>,
        };
        assert_eq!(lane_ui.mascot_head(), "( ^ >");
        assert!(lane_ui.is_mascot_shown());
        assert_eq!(lane_ui.choose("q", &[]), Some(2));
        assert!(lane_ui.error("boom"));
        lane_ui.show(Message::Text("hello".into()));
        assert_eq!(
            *inner.shown.lock().unwrap(),
            [Message::Text("hello".into())]
        );

        let lane_ui_bg = super::LaneUi {
            inner: Arc::clone(&inner) as Arc<dyn Ui + Send + Sync>,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = crate::infra::harness::runtime::lanes::spawn_build(
            &AppContext::default(),
            move |_| async move {
                tx.send(lane_ui_bg.error("boom")).unwrap();
            },
        )
        .unwrap();
        handle.join().unwrap();
        assert!(!rx.recv().unwrap(), "quiet background errors fall back");

        let recorded = crate::domain::ui_port::recorder::record(&[], || {
            super::step(crate::infra::harness::lane::Lane::Build, "step line");
        });
        assert_eq!(recorded, [Message::Text("  build │ step line".into())]);
    }
}
