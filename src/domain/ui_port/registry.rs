#[cfg(test)]
use super::recorder;
use super::types::{Eye, Kind, Message, Pick, Ui};
use crate::base::AbortSignal;
use crate::base::error::pretty_error;
use crate::base::style::Line;

use std::sync::{Arc, LazyLock, RwLock};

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

#[cfg(test)]
thread_local! {
    static TEST_UI: std::cell::RefCell<Option<Arc<dyn Ui + Send + Sync>>> =
        const { std::cell::RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&dyn Ui) -> T) -> T {
    let mut f = Some(f);
    #[cfg(test)]
    if let Some(found) = recorder::with(|ui| f.take().map(|f| f(ui))).flatten() {
        return found;
    }
    #[cfg(test)]
    if let Some(ui) = TEST_UI.with(|slot| slot.borrow().clone()) {
        let f = f.take().expect("not used yet");
        return f(ui.as_ref());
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

/// What a background thread tells the user, wherever they are. See [`Ui::announce`].
pub fn announce(kind: Kind, text: &str) {
    with(|ui| ui.announce(kind, text));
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
    with(|ui| {
        ui.start_spinner(message, abort_signal).or_else(|| {
            ui.spinner(Some(message))
                .then(|| Box::new(ClearSpinnerGuard) as Box<dyn Send>)
        })
    })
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

#[cfg(test)]
mod tests {
    use super::super::recorder::record;
    use super::super::types::{Kind, Message};
    use super::{choose, confirm};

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

    #[test]
    fn start_spinner_falls_back_to_spinner_and_clears_on_drop() {
        use std::sync::{Arc, Mutex};

        struct SpinnerOnlyUi {
            events: Arc<Mutex<Vec<Option<String>>>>,
        }

        impl super::Ui for SpinnerOnlyUi {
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
            fn pick(&self, _pick: &super::Pick) -> Option<usize> {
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
            fn spinner(&self, message: Option<&str>) -> bool {
                self.events
                    .lock()
                    .unwrap()
                    .push(message.map(str::to_string));
                true
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let ui: Arc<dyn super::Ui + Send + Sync> = Arc::new(SpinnerOnlyUi {
            events: Arc::clone(&events),
        });
        super::TEST_UI.with(|slot| *slot.borrow_mut() = Some(ui));
        let abort = crate::base::create_abort_signal();
        let guard = super::start_spinner("working", &abort);
        assert!(guard.is_some());
        drop(guard);
        super::TEST_UI.with(|slot| *slot.borrow_mut() = None);
        assert_eq!(
            *events.lock().unwrap(),
            vec![Some("working".to_string()), None]
        );
    }
}
