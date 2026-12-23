//! Thread-local execution slot for tools so concurrent lanes keep isolated resources
//! (such as language servers and Ctrl-C handling) without depending on the harness.
use std::cell::Cell;

pub const SLOT_COUNT: usize = 3;

thread_local! {
    static SLOT: Cell<usize> = const { Cell::new(0) };
}

/// The active slot index (`0..SLOT_COUNT`). Defaults to `0` (foreground).
pub fn current_slot() -> usize {
    SLOT.with(Cell::get).min(SLOT_COUNT - 1)
}

/// Sets the active slot index for the calling thread.
pub fn set_slot(slot: usize) {
    assert!(
        slot < SLOT_COUNT,
        "slot {slot} out of range 0..{SLOT_COUNT}"
    );
    SLOT.with(|v| v.set(slot));
}
