//! Who is calling the blackboard, from the lane of the thread and the state of the Plan lane.
use crate::harness::flow::plan::active_increment;
use crate::harness::lane::{Actor, current};

/// The calling thread, as the blackboard sees it.
pub fn capture() -> Actor {
    Actor {
        lane: current(),
        planning: active_increment(),
    }
}
