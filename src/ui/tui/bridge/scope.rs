use super::super::event::ChatTabId;
use std::cell::Cell;

thread_local! {
    static CHAT_TAB: Cell<Option<ChatTabId>> = const { Cell::new(None) };
    static COMMAND_MODE: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn current_chat_tab() -> Option<ChatTabId> {
    CHAT_TAB.with(Cell::get)
}

pub fn is_command_mode() -> bool {
    COMMAND_MODE.with(Cell::get)
}

/// Runs `f` in UI command mode: prompts open globally on top of any tab, short `say!` /
/// error messages are routed to the TUI status notice instead of the chat buffer, and
/// `start_line` is a no-op so an actively streaming reply is never interrupted.
pub fn with_command_mode<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            COMMAND_MODE.with(|c| c.set(self.0));
        }
    }
    let prev = COMMAND_MODE.with(|c| c.replace(true));
    let _reset = Reset(prev);
    f()
}

/// Binds the calling thread (and any Tokio runtime threads initialized via `on_thread_start`)
/// to a specific CHAT tab so all `Ui` calls automatically route to `CircuitId::Chat(tab_id)`.
pub fn set_current_chat_tab(tab_id: Option<ChatTabId>) {
    CHAT_TAB.with(|v| v.set(tab_id));
}

/// Runs `f` with the calling thread temporarily bound to `tab_id`, restoring the previous
/// binding on return or panic.
pub fn with_chat_tab<R>(tab_id: ChatTabId, f: impl FnOnce() -> R) -> R {
    struct Reset(Option<ChatTabId>);
    impl Drop for Reset {
        fn drop(&mut self) {
            set_current_chat_tab(self.0);
        }
    }
    let prev = CHAT_TAB.with(Cell::get);
    set_current_chat_tab(Some(tab_id));
    let _guard = Reset(prev);
    f()
}
