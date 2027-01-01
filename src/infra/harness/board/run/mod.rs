//! `run.json`: what happened to each deliverable and task of the backlog. Only the harness
//! writes it, from the events it handles: an agent never sets a status. `backlog.toml`
//! holds the plan.

mod deliverables;
mod tasks;
#[cfg(test)]
mod tests;
mod types;

pub use self::deliverables::{
    accept_after_review, allocate_deliverable_id, approve_deliverable, backup_integration,
    building_deliverable, clear_defects, deliverable_run, final_defects, final_rejections,
    final_review_base, final_reviewed, finish_deliverable, finish_without_review, integrated,
    load_deliverable_runs, mark_merged, mark_stale, plan_corrections, record_deliverable, refresh,
    release_deliverable, reopen_deliverable, restore_integration, reviewing_deliverable,
    set_changed_since_plan, set_closing, set_deliverable_drafting, set_deliverable_tests,
    set_final_defects, set_final_review_base, set_final_reviewed, set_integrated, start_review,
    supersede_deliverable, take_final_defects, try_start_deliverable,
};
#[cfg(test)]
pub use self::deliverables::{build_and_approve, start_deliverable};
pub use self::tasks::{
    advance_outline_commits, allocate_task_id, load_runs, record, record_approval, reopen,
    save_outline, set_lead_notes, set_status, set_task_tests, start_trace, supersede_task,
    task_run,
};
pub use self::types::{
    CodeSpan, DefectKind, DeliverableRun, DeliverableStatus, FinalDefect, Outline, RUN_FILE,
    ReportedTest, TaskRun, TaskStatus, TestChange, TestFlag, TestKind, Tracing,
};
