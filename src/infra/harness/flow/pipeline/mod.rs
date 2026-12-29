//! The loop of CODE mode: a message can start the build, the build ends in the closing menu,
//! and the menu starts a pilot again. What never calls back into that loop is in `pipeline/`.

mod build_checks;
mod build_loop;
mod close_flow;
mod close_menu;
mod closing_choices;
mod deliverable;
mod escalation;
mod final_checks;
mod final_review;
mod journal;
mod pilot_loop;
mod plan_entry;
mod plan_loop;
mod plan_steps;
mod prompts;
mod queue;
mod reset;
mod review;
mod tag;
mod tag_objectives;
mod task;
#[cfg(test)]
mod tests;
mod trim;
mod trim_state;
mod turn;

#[cfg(test)]
pub use self::deliverable::run_deliverables;
pub use self::pilot_loop::{
    close_pipeline_menu, plan_specs, resume_build_if_needed, route_and_run_free_message,
    start_build, start_pilot_session, wake_build_on_release,
};
pub use self::plan_loop::resume_plan_if_needed;
pub use self::reset::sync_new_feature;
