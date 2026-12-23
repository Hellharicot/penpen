//! Which lane of CODE mode a thread works for.
pub use crate::domain::harness::lane::{Actor, Lane};

use std::cell::Cell;

thread_local! {
    static LANE: Cell<Lane> = const { Cell::new(Lane::Design) };
}

/// The lane of the calling thread: `Design`, unless it belongs to `Plan` or `Build`.
pub fn current() -> Lane {
    LANE.with(Cell::get)
}

pub(in crate::infra::harness) fn mark(lane: Lane) {
    crate::infra::tools::slot::set_slot(lane.index());
    LANE.with(|v| v.set(lane));
}

#[cfg(test)]
pub fn set_current_for_test(lane: Lane) {
    mark(lane);
}
