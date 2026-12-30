//! The tools that read and write the blackboard. They only write Markdown bodies:
//! the locks live in `state.json`, which belongs to the harness.

mod args;
mod dispatch;
mod docs;
mod explorations;
mod mutations;
mod shelves;
#[cfg(test)]
mod tests;

pub(crate) use self::args::{
    ensure_lead_deliverable_scope, is_blackboard_tool, parse_update_task_args,
};
pub use self::dispatch::eval_blackboard_tool;
pub use self::explorations::{
    describe_deliverable_explorations, read_explorations_for_reply, snapshot_explorations,
};
