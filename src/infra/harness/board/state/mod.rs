//! `state.yaml`: the locks of the blackboard, and the phase deduced from them.
//!
//! Only the harness writes it. The blackboard's Markdown files hold no state, so
//! writing one never changes a lock. Old projects kept the state at the top of those files:
//! it is moved to `state.yaml` on load.

mod phase;
mod store;
#[cfg(test)]
mod tests;
mod types;

pub use self::phase::{current_phase, phase_session_name, pilot_phase};
#[cfg(test)]
pub use self::phase::{current_phase_with_pilot, deduce_phase};
#[cfg(test)]
pub use self::store::read_state_file;
pub(in crate::infra::harness) use self::store::set_state;
pub use self::store::{
    audit_state, blackboard_file_phase, changed_files, current_pilot_checksums, default_state,
    load_state, record_checksum, repo_changed, repo_fingerprint, save_state, set_active_phase,
    set_repo_fingerprint, set_tester_ran_tests, simple_state, spec_state, state_path, unlock_file,
    write_body,
};
#[cfg(test)]
pub use self::types::{
    AuditSnapshot, AuditState, BlackboardState, PlanSnapshot, ReviewSnapshot, SpecSnapshot,
    SpecState,
};
pub use self::types::{Gate, Phase, Status, Verdict};
