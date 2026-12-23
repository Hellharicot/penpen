//! What PenPen shows and asks, through one interface: the logic says what happens and asks
//! its questions here, and never prints or prompts itself. Concrete adapters live in `ui/`
//! (`Terminal`, `TuiUi`) and `infra/acp/` (`NoTerminal`).
//!
//! The macros mirror `println!`: `say!(Done, "task {} done.", id)`, `show!("  {}", line)`.
use crate::base::AbortSignal;
use crate::base::common::pretty_error;
use crate::base::style::Line;

use std::sync::{Arc, LazyLock, RwLock};

/// What its eye says. The penguin is drawn in profile: one eye does all the acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eye {
    Open,
    Closed,
    Happy,
    Surprised,
    KnockedOut,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "reserved mascot eye expression")
    )]
    Money,
    PokerFace,
    Annoyed,
}

impl Eye {
    pub fn char(self) -> char {
        match self {
            Eye::Open => 'o',
            Eye::Closed => '-',
            Eye::Happy => '^',
            Eye::Surprised => '@',
            Eye::KnockedOut => 'x',
            Eye::Money => '$',
            Eye::PokerFace => '⋅',
            Eye::Annoyed => '=',
        }
    }
}

/// Standing penguin with its mug and optional lines placed beside it.
/// Pure text formatting so commit signatures and UI renderers share one definition.
pub fn mascot_still(eye: Eye, side: &[&str]) -> Vec<String> {
    const SIDE: usize = 9;
    let head = format!("( {} >", eye.char());
    let art = ["*;;,", head.as_str(), "/u  )]", r"\ _/_"];
    (0..art.len())
        .map(|i| {
            let text = side.get(i).copied().unwrap_or_default();
            if text.is_empty() {
                art[i].to_string()
            } else {
                format!("{:<SIDE$}{text}", art[i])
            }
        })
        .collect()
}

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
    /// How PenPen feels about what happened, with what to say. `fallback` stands for it
    /// when the mascot is off.
    Mood {
        eye: Eye,
        fallback: char,
        text: String,
    },
    /// When PenPen starts.
    Hello(Vec<String>),
    /// A tool invocation: tool name on the first line, command/parameters indented below.
    ToolCall {
        name: String,
        detail: String,
    },
    /// A replayed user message from session history (`compressed` marks compacted history).
    HistoryUser {
        text: String,
        compressed: bool,
    },
    /// A replayed assistant reply from session history.
    HistoryAssistant {
        thinking: String,
        answer: String,
        compressed: bool,
    },
    /// A replayed tool invocation from session history.
    HistoryToolCall {
        name: String,
        detail: String,
        compressed: bool,
    },
    /// The state summary produced by session compression (`<session_state>` body).
    HistoryCompressedSummary(String),
    /// Section divider separating compressed history from active context.
    HistoryDivider {
        label: String,
        compressed: bool,
    },
}

/// A long list to choose from, which the user filters by typing.
#[derive(Debug, Clone, Default)]
pub struct Pick {
    pub title: String,
    /// As shown, with their colors and descriptions.
    pub items: Vec<String>,
    /// What typing filters on, and what is shown once chosen: one per item.
    pub names: Vec<String>,
    /// A line above the items, aligned with them.
    pub header: Option<String>,
    pub help: String,
    /// Where the cursor starts.
    pub start: usize,
}

/// Everything PenPen shows and asks goes through it.
pub trait Ui {
    fn show(&self, message: Message);
    /// The index of the option chosen, or `None` when the user cancels.
    fn choose(&self, title: &str, options: &[String]) -> Option<usize>;
    /// The indexes of the options chosen, none or several, starting from `chosen`: `None`
    /// when the user cancels.
    fn choose_many(
        &self,
        title: &str,
        options: &[String],
        chosen: &[usize],
        help: &str,
    ) -> Option<Vec<usize>>;
    /// A secret, such as a key, which is not shown as it is typed: `None` when cancelled.
    fn secret(&self, prompt: &str, help: &str) -> Option<String>;
    /// The index of the item chosen in a long list: `None` when the user cancels.
    fn pick(&self, pick: &Pick) -> Option<usize>;
    /// `None` when the user cancels.
    fn confirm(&self, prompt: &str, default_yes: bool) -> Option<bool>;
    /// A text to change, starting from `initial`: `None` when cancelled or empty.
    fn edit_text(&self, prompt: &str, initial: &str) -> Option<String>;
    /// A free answer, which can be empty: `None` when it cannot be asked.
    fn answer(&self, prompt: &str) -> Option<String>;
    /// What follows starts on a line of its own, such as after a reply that streamed.
    fn start_line(&self) {}
    /// Whether a reply is shown as it streams: not for the build, which runs beside the
    /// design.
    fn shows_streams(&self) -> bool {
        true
    }
    /// Whether a full-screen TUI currently owns the terminal (stdin/stdout/alternate screen).
    fn is_tui(&self) -> bool {
        false
    }
    /// Whether this UI adapter can answer interactive prompts (`false` for headless adapters).
    fn is_interactive(&self) -> bool {
        true
    }
    /// Shows pre-styled lines (e.g. rendered Markdown). Returns `true` when handled by the UI.
    fn styled_lines(&self, _lines: &[Line]) -> bool {
        false
    }
    /// Streaming hooks used by full-screen UIs (keeps reasoning separate from answer text).
    fn stream_start(&self) {}
    fn stream_thinking(&self, _text: &str) {}
    fn stream_text(&self, _text: &str) {}
    fn stream_end(&self) {}
    /// Shows a formatted error. Returns `true` when handled by the UI.
    fn error(&self, _text: &str) -> bool {
        false
    }
    /// Updates or clears the activity indicator (`None` stops it). Returns `true` when handled.
    fn spinner(&self, _message: Option<&str>) -> bool {
        false
    }
    /// Starts an activity indicator and returns a guard whose drop stops it.
    /// Terminal adapters override this to draw a spinner and poll `abort_signal`.
    fn start_spinner(&self, message: &str, _abort_signal: &AbortSignal) -> Option<Box<dyn Send>> {
        self.spinner(Some(message))
            .then(|| Box::new(ClearSpinnerGuard) as Box<dyn Send>)
    }
    /// Records a concise build step. Returns `true` when handled by the UI.
    fn step(&self, _text: &str) -> bool {
        false
    }
    /// Updates the mascot's current eye mood.
    fn set_mood(&self, _eye: Eye) {}
    /// Enables or disables the mascot.
    fn set_mascot(&self, _is_on: bool) {}
    /// Current mascot head text for status bars (empty when hidden).
    fn mascot_head(&self) -> String {
        String::new()
    }
    /// Whether the mascot is currently shown.
    fn is_mascot_shown(&self) -> bool {
        false
    }
    /// Cancels any queued plan prompts (e.g. on `:stop plan`).
    fn cancel_plan_prompts(&self) {}
    /// Cancels any queued build prompts (e.g. on `:stop`).
    fn cancel_build_prompts(&self) {}
    /// Temporarily leaves full-screen mode around an external interactive command (editor).
    fn suspend_external(&self, work: &mut dyn FnMut()) {
        work();
    }
    /// Opens a scrollable diff viewer window (blocking until the user closes it).
    /// Returns `true` when handled by the UI; when `false`, the caller prints inline.
    fn show_diff(&self, _title: &str, _lines: &[String]) -> bool {
        false
    }
    /// Opens a scrollable text viewer window (blocking until the user closes it).
    /// Returns `true` when handled by the UI; when `false`, the caller prints inline.
    fn show_window(&self, _title: &str, _lines: &[String]) -> bool {
        false
    }
    /// Sets or clears a non-blocking diff preview window (e.g. beside an edit approval menu).
    fn set_diff_preview(&self, _preview: Option<(&str, &[String])>) {}
    /// Marks the most recent running tool call on the current circuit as finished.
    fn tool_end(&self) {}
    /// Switches the active TUI tab back to Design (e.g. after merging/closing a feature).
    fn select_design(&self) {}
    /// Clears the active conversation buffer (e.g. when switching or resuming a session).
    fn clear_history(&self) {}
}

struct NoUi;

impl Ui for NoUi {
    fn show(&self, _message: Message) {}

    fn choose(&self, _title: &str, _options: &[String]) -> Option<usize> {
        None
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

    fn is_interactive(&self) -> bool {
        false
    }
}

static UI: LazyLock<RwLock<(u64, Arc<dyn Ui + Send + Sync>)>> =
    LazyLock::new(|| RwLock::new((0, Arc::new(NoUi))));

/// Set when the harness asks to leave PenPen from anywhere (e.g. "Discard and quit").
static QUIT_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Asks the interactive loop to leave PenPen (the TUI loop turns it into `UserAction::Quit`).
pub fn request_quit() {
    QUIT_REQUESTED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether some part of the harness asked to leave PenPen.
pub fn quit_requested() -> bool {
    QUIT_REQUESTED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn reset_quit_request() {
    QUIT_REQUESTED.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Replaces the UI of the whole process, such as by the terminal or TUI backend.
pub fn set_ui(ui: Box<dyn Ui + Send + Sync>) {
    let mut slot = UI.write().unwrap_or_else(|v| v.into_inner());
    slot.0 = slot.0.wrapping_add(1);
    slot.1 = Arc::from(ui);
}

/// Current generation counter of the installed global UI (bumped on every swap).
pub fn ui_generation() -> u64 {
    UI.read().unwrap_or_else(|v| v.into_inner()).0
}

/// Atomically wraps the current global UI when `should_wrap(generation, current)` returns `true`.
/// Returns the new generation when wrapped, or `None` if left unchanged.
/// Callbacks must not re-enter `ui_port` functions while invoked.
pub fn wrap_ui_if(
    should_wrap: impl FnOnce(u64, &dyn Ui) -> bool,
    wrap: impl FnOnce(Arc<dyn Ui + Send + Sync>) -> Arc<dyn Ui + Send + Sync>,
) -> Option<u64> {
    let mut slot = UI.write().unwrap_or_else(|v| v.into_inner());
    if !should_wrap(slot.0, slot.1.as_ref()) {
        return None;
    }
    let next = wrap(Arc::clone(&slot.1));
    slot.0 = slot.0.wrapping_add(1);
    slot.1 = next;
    Some(slot.0)
}

fn with<T>(f: impl FnOnce(&dyn Ui) -> T) -> T {
    let mut f = Some(f);
    #[cfg(test)]
    if let Some(found) = recorder::with(|ui| f.take().map(|f| f(ui))).flatten() {
        return found;
    }
    // Clone the Arc and release the read lock before calling the adapter so nested
    // `ui_port` calls or `set_ui` inside an adapter can never deadlock.
    let ui = Arc::clone(&UI.read().unwrap_or_else(|v| v.into_inner()).1);
    let f = f.take().expect("not used yet");
    f(ui.as_ref())
}

pub fn set_mood(eye: Eye) {
    with(|ui| ui.set_mood(eye));
}

pub fn set_mascot(is_on: bool) {
    with(|ui| ui.set_mascot(is_on));
}

pub fn mascot_head() -> String {
    with(|ui| ui.mascot_head())
}

pub fn is_mascot_shown() -> bool {
    with(|ui| ui.is_mascot_shown())
}

/// Says `text` with the penguin, its eye showing `eye`. Without it, `fallback` comes first.
pub fn mascot_say(eye: Eye, fallback: char, text: &str) {
    set_mood(eye);
    let text = text.to_string();
    show_message(Message::Mood {
        eye,
        fallback,
        text,
    });
}

/// Before an error: knocked out, as the error follows.
pub fn mascot_knocked_out() {
    mascot_say(Eye::KnockedOut, ' ', "");
}

/// When PenPen starts: it says hello, and blinks once.
pub fn mascot_hello(side: &[&str]) {
    let lines = side.iter().map(|v| v.to_string()).collect();
    show_message(Message::Hello(lines));
}

pub fn show_message(message: Message) {
    with(|ui| ui.show(message));
}

pub fn note(kind: Kind, text: &str) {
    with(|ui| ui.show(Message::Note(kind, text.to_string())));
}

pub fn tool_call(name: &str, detail: &str) {
    with(|ui| {
        ui.show(Message::ToolCall {
            name: name.to_string(),
            detail: detail.to_string(),
        })
    });
}

pub fn tool_end() {
    with(|ui| ui.tool_end());
}

pub fn select_design() {
    with(|ui| ui.select_design());
}

pub fn clear_history() {
    with(|ui| ui.clear_history());
}

pub fn text(text: &str) {
    with(|ui| ui.show(Message::Text(text.to_string())));
}

pub fn start_line() {
    with(|ui| ui.start_line());
}

pub fn shows_streams() -> bool {
    with(|ui| ui.shows_streams())
}

pub fn is_tui() -> bool {
    with(|ui| ui.is_tui())
}

pub fn styled_lines(lines: &[Line]) -> bool {
    with(|ui| ui.styled_lines(lines))
}

pub fn stream_start() {
    with(|ui| ui.stream_start());
}

pub fn stream_thinking(text: &str) {
    with(|ui| ui.stream_thinking(text));
}

pub fn stream_text(text: &str) {
    with(|ui| ui.stream_text(text));
}

pub fn stream_end() {
    with(|ui| ui.stream_end());
}

pub fn error(text: &str) -> bool {
    with(|ui| ui.error(text))
}

/// The penguin is knocked out first, unless the user stopped what ran.
pub fn render_error(err: anyhow::Error) {
    let text = err.to_string().to_lowercase();
    if text.starts_with("aborted") || text.starts_with("interrupted") {
        set_mood(Eye::Annoyed);
    } else {
        mascot_knocked_out();
    }
    let formatted = pretty_error(&err);
    if !error(&formatted) {
        note(Kind::Failed, &formatted);
    }
}

struct ClearSpinnerGuard;

impl Drop for ClearSpinnerGuard {
    fn drop(&mut self) {
        spinner(None);
    }
}

pub fn spinner(message: Option<&str>) -> bool {
    with(|ui| ui.spinner(message))
}

/// Starts an activity indicator through the active `Ui`. Dropping the returned guard stops it.
pub fn start_spinner(message: &str, abort_signal: &AbortSignal) -> Option<Box<dyn Send>> {
    with(|ui| ui.start_spinner(message, abort_signal))
}

pub fn step(text: &str) -> bool {
    with(|ui| ui.step(text))
}

pub fn cancel_plan_prompts() {
    with(|ui| ui.cancel_plan_prompts());
}

pub fn cancel_build_prompts() {
    with(|ui| ui.cancel_build_prompts());
}

pub fn suspend_external<T>(work: impl FnOnce() -> T) -> T {
    let mut work = Some(work);
    let mut result = None;
    with(|ui| {
        let mut run = || {
            if let Some(f) = work.take() {
                result = Some(f());
            }
        };
        ui.suspend_external(&mut run);
    });
    result.expect("suspend_external must invoke work")
}

pub fn heading(title: &str) {
    with(|ui| ui.show(Message::Heading(title.to_string())));
}

pub fn choose(title: &str, options: &[String]) -> Option<usize> {
    with(|ui| ui.choose(title, options))
}

pub fn choose_many(title: &str, options: &[String]) -> Option<Vec<usize>> {
    with(|ui| ui.choose_many(title, options, &[], ""))
}

/// As `choose_many`, with the options already chosen, and a help line.
pub fn choose_many_from(
    title: &str,
    options: &[String],
    chosen: &[usize],
    help: &str,
) -> Option<Vec<usize>> {
    with(|ui| ui.choose_many(title, options, chosen, help))
}

pub fn secret(prompt: &str, help: &str) -> Option<String> {
    with(|ui| ui.secret(prompt, help))
}

pub fn pick(pick: &Pick) -> Option<usize> {
    with(|ui| ui.pick(pick))
}

pub fn confirm(prompt: &str, default_yes: bool) -> Option<bool> {
    with(|ui| ui.confirm(prompt, default_yes))
}

pub fn edit_text(prompt: &str, initial: &str) -> Option<String> {
    with(|ui| ui.edit_text(prompt, initial))
}

/// Asks again, with a warning, while `check` refuses the answer. `None` when cancelled.
pub fn ask_valid(prompt: &str, check: impl Fn(&str) -> Result<(), String>) -> Option<String> {
    loop {
        let answer = edit_text(prompt, "")?;
        match check(&answer) {
            Ok(()) => return Some(answer),
            Err(why) => note(Kind::Warning, &why),
        }
    }
}

pub fn answer(prompt: &str) -> Option<String> {
    with(|ui| ui.answer(prompt))
}

pub fn show_diff(title: &str, lines: &[String]) -> bool {
    with(|ui| ui.show_diff(title, lines))
}

pub fn show_window(title: &str, lines: &[String]) -> bool {
    with(|ui| ui.show_window(title, lines))
}

pub fn set_diff_preview(preview: Option<(&str, &[String])>) {
    with(|ui| ui.set_diff_preview(preview));
}

/// `say!(Done, "task {} done.", id)`: a note of that kind.
macro_rules! say {
    ($kind:ident, $($arg:tt)*) => {
        $crate::domain::ui_port::note($crate::domain::ui_port::Kind::$kind, &format!($($arg)*))
    };
}

/// `show!("  {}", line)`: a line as it is. `show!()` is an empty one.
macro_rules! show {
    () => {
        $crate::domain::ui_port::text("")
    };
    ($($arg:tt)*) => {
        $crate::domain::ui_port::text(&format!($($arg)*))
    };
}

pub(crate) use {say, show};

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

        fn pick(&self, pick: &super::Pick) -> Option<usize> {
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

    #[test]
    fn quit_request_is_set_and_reset() {
        assert!(!super::quit_requested());
        super::request_quit();
        assert!(super::quit_requested());
        super::reset_quit_request();
        assert!(!super::quit_requested());
    }

    #[test]
    fn render_error_falls_back_to_failed_note_when_ui_error_returns_false() {
        let shown = record(&[], || {
            super::render_error(anyhow::anyhow!("boom"));
        });
        assert!(
            shown
                .iter()
                .any(|m| matches!(m, Message::Note(Kind::Failed, text) if text.contains("boom"))),
            "expected Failed note fallback, got {shown:?}"
        );
    }
}
