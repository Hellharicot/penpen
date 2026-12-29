//! `run.yaml`: what happened to each deliverable and task of the backlog. Only the harness
//! writes it, from the events it handles: an agent never sets a status. `backlog.yaml`
//! holds the plan.

mod deliverables;
mod tasks;
#[cfg(test)]
mod tests;
mod types;

pub use self::deliverables::{
    accept_after_review, allocate_deliverable_id, approve_deliverable, backup_integration,
    building_deliverable, clear_defects, deliverable_run, final_defects, final_rejections,
    finish_deliverable, finish_without_review, integrated, load_deliverable_runs, mark_merged,
    mark_stale, plan_check_corrections, plan_corrections, record_deliverable, refresh,
    release_deliverable, reopen_deliverable, restore_integration, reviewing_deliverable,
    set_changed_since_plan, set_deliverable_drafting, set_deliverable_tests, set_final_defects,
    set_integrated, start_review, supersede_deliverable, take_final_defects, try_start_deliverable,
};
#[cfg(test)]
pub use self::deliverables::{build_and_approve, start_deliverable};
pub use self::tasks::{
    allocate_task_id, load_runs, record, record_approval, save_outline, set_lead_notes, set_status,
    set_task_tests, supersede_task, task_run,
};
pub use self::types::{
    DefectKind, DeliverableRun, DeliverableStatus, FinalDefect, Outline, RUN_FILE, ReportedTest,
    TaskRun, TaskStatus, TestChange, TestFlag, TestKind,
};
