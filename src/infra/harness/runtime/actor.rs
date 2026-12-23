//! Who is calling the blackboard, from the lane of the thread and the state of the Plan lane.
use crate::infra::harness::lane::{Actor, current};
use crate::infra::harness::runtime::plan::active_increment;

/// The calling thread, as the blackboard sees it.
pub fn capture() -> Actor {
    Actor {
        lane: current(),
        planning: active_increment(),
    }
}
