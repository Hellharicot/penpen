//! The tools pilots use to drive the phases, and those that ask the user a question.
//! None of them moves to the next phase: that is done with `:next`.

mod check_corrections;
mod dispatch;
mod phases;
mod review;
mod tasks;
#[cfg(test)]
mod tests;
mod types;

pub use self::check_corrections::{add_check_corrections, check_corrections_request};
pub use self::dispatch::eval_control_tool_in;
#[cfg(test)]
pub use self::phases::{
    add_task, execution_approved, finish_architecture, finish_audit, finish_backlog, finish_review,
};
pub use self::phases::{
    architecture_approved, architecture_approved_for_deliverable, architecture_approved_for_task,
    finish_execution,
};
pub use self::review::settle_final_defects;
#[cfg(test)]
pub use self::tasks::report_task;
pub use self::types::{is_control_tool, parse_reported_tests};
