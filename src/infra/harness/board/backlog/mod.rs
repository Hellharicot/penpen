//! `backlog.toml`: the plan, as atomic tasks `T-x`. The planner and the backlogger write it,
//! and every write also records its checksum in `state.json`, which `changed_files`
//! compares. What happens to each task is in `run.json`, which only the harness writes.

mod checks;
mod mutations_deliverable;
mod mutations_task;
mod store;
#[cfg(test)]
mod tests;
mod types;

#[cfg(test)]
pub use self::checks::check_plan;
pub use self::checks::{
    build_task_context, check_increment, check_plan_with_status, check_stories_plan,
    describe_deliverable, next_deliverable, next_pending_task, next_task_in, outdated_by,
    tasks_ahead, validate_dispatch_task, waiting_tasks,
};
pub use self::mutations_deliverable::{
    add_deliverable, add_followup_deliverable, release_deliverable, remove_deliverable,
    update_deliverable,
};
pub use self::mutations_task::{add_task, change_success_command, remove_task, update_task};
pub use self::store::{
    accept_task, all_deliverables_finished, ensure_backlog_file, has_pending_plan_deliverables,
    load_backlog, load_deliverables, mark_task_done, read_task, reopen_task,
};
#[cfg(test)]
pub use self::store::{all_tasks_done, planned, save_deliverables, save_tasks, seed_backlog};
pub(crate) use self::store::{deliverables_text, parse_deliverables};
pub(crate) use self::types::is_plain_exploration_name;
pub use self::types::{
    BACKLOG_FILE, BacklogTask, Deliverable, DeliverableChange, PlannedTask, TaskChange,
};
