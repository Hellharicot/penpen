//! Starting a phase.

use crate::infra::harness::board::setup::ensure_blackboard_file;
use crate::infra::harness::board::state;
use crate::infra::harness::board::state::Phase;
use crate::infra::harness::board::transitions::update_state_typed;
use crate::infra::harness::flow::gate::check_blackboard;
use crate::infra::harness::workspace::project::project_harness_dir;
use std::path::Path;

use anyhow::{Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseStart {
    pub phase: Phase,
    pub pilot: &'static str,
    pub kickoff: &'static str,
}

/// `kickoff` is sent to the pilot as if the user had typed it. `phase` is a short name
/// such as `"specs"`.
pub fn start_phase_pilot(phase: &str) -> Result<PhaseStart> {
    let (p, kickoff) = match phase {
        "specs" => (Phase::Phase1Spec, phase_kickoff("specs")),
        "audit" => (Phase::Phase2Audit, phase_kickoff("audit")),
        "plan" => (Phase::Phase3Plan, phase_kickoff("plan")),
        "exec" => (Phase::Phase4Exec, phase_kickoff("exec")),
        "review" => (Phase::Phase5Review, phase_kickoff("review")),
        other => bail!("Unknown phase command `:{other}`"),
    };
    if kickoff.is_empty() {
        bail!("No kickoff defined for phase `:{phase}`");
    }
    if let Ok(dir) = project_harness_dir() {
        let files: &[&str] = match phase {
            "audit" => &["audit.md"],
            "plan" => &["backlog.yaml", "architecture.md"],
            "review" => &["review.md"],
            _ => &[],
        };
        for f in files {
            if f.ends_with(".yaml") {
                let _ = crate::infra::harness::board::backlog::ensure_backlog_file(&dir);
            } else {
                let _ = crate::infra::harness::board::setup::ensure_blackboard_file(&dir, f);
            }
        }
    }
    Ok(PhaseStart {
        phase: p,
        pilot: p.pilot(),
        kickoff,
    })
}

/// Prepares the blackboard files, locks, and Plan-lane sessions/explorations for the
/// background Plan lane (`"audit"` or `"plan"`) without touching Design or Build state.
pub fn prepare_plan_phase(dir: &Path, phase: &str) -> Result<()> {
    check_blackboard(dir)?;
    let specs = dir.join("specs.yaml");
    if !specs.exists() {
        bail!(
            "Blackboard not initialized (`{}` missing). Enter CODE mode first.",
            specs.display()
        );
    }
    match phase {
        "audit" => {
            let _ =
                crate::infra::harness::runtime::pilot_session::delete_pilot_session(dir, "audit");
            let _ =
                crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
                    dir, "audit",
                );
            let _ =
                crate::infra::harness::runtime::pilot_session::delete_pilot_session(dir, "plan");
            let _ =
                crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
                    dir, "plan",
                );
            ensure_blackboard_file(dir, "audit.md")?;
            crate::infra::harness::board::folders::clear_plan_explorations(dir);
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "specs.yaml",
                &[("status", "LOCKED")],
            )?;
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "audit.md",
                &[("verdict", "PENDING"), ("gate", "PENDING")],
            )?;
            if dir.join("architecture.md").exists() {
                update_state_typed(
                    &crate::infra::harness::runtime::actor::capture(),
                    dir,
                    "architecture.md",
                    &[("status", "DRAFT")],
                )?;
            }
            if dir.join("backlog.yaml").exists() {
                update_state_typed(
                    &crate::infra::harness::runtime::actor::capture(),
                    dir,
                    "backlog.yaml",
                    &[("status", "DRAFT")],
                )?;
            }
        }
        "plan" => {
            let _ =
                crate::infra::harness::runtime::pilot_session::delete_pilot_session(dir, "plan");
            let _ =
                crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
                    dir, "plan",
                );
            crate::infra::harness::board::backlog::ensure_backlog_file(dir)?;
            ensure_blackboard_file(dir, "architecture.md")?;
            crate::infra::harness::board::folders::clear_plan_explorations(dir);
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "specs.yaml",
                &[("status", "LOCKED")],
            )?;
            let audit = crate::infra::harness::board::state::audit_state(dir)?;
            let has_verdict = audit.verdict.is_some_and(|v| v != state::Verdict::Pending);
            let gate = match audit.gate {
                Some(state::Gate::Approved | state::Gate::Skipped) => None,
                _ if has_verdict && dir.join("audit.md").exists() => Some("APPROVED"),
                _ => Some("SKIPPED"),
            };
            if let Some(gate) = gate {
                update_state_typed(
                    &crate::infra::harness::runtime::actor::capture(),
                    dir,
                    "audit.md",
                    &[("gate", gate)],
                )?;
            }
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                "backlog.yaml",
                &[("status", "DRAFT")],
            )?;
            if let Some(id) = crate::infra::harness::board::increments::planning_id(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
            )? {
                crate::infra::harness::board::increments::ensure_increment_architecture(dir, &id)?;
            }
            if dir.join("review.md").exists()
                && !crate::infra::harness::runtime::build::is_running()
            {
                update_state_typed(
                    &crate::infra::harness::runtime::actor::capture(),
                    dir,
                    "review.md",
                    &[("verdict", "PENDING")],
                )?;
            }
        }
        other => bail!("Plan lane only runs `audit` or `plan`, got `{other}`"),
    }
    crate::infra::harness::board::state::set_active_phase(dir, phase)?;
    Ok(())
}

pub fn apply_phase_command(phase: &str) -> Result<()> {
    let dir = project_harness_dir()?;
    check_blackboard(&dir)?;
    let specs = dir.join("specs.yaml");
    if !specs.exists() {
        bail!(
            "Blackboard not initialized (`{}` missing). Enter CODE mode first.",
            specs.display()
        );
    }
    // Coming back to the old phase later must start from a fresh session.
    if let Ok(old_phase) = crate::infra::harness::board::state::current_phase(&dir)
        && let Some(name) = crate::infra::harness::board::state::phase_session_name(old_phase)
    {
        let _ = crate::infra::harness::runtime::pilot_session::delete_pilot_session(&dir, name);
        let _ = crate::infra::harness::runtime::pilot_session::delete_subagent_sessions_for_phase(
            &dir, name,
        );
    }
    let phase_files: &[&str] = match phase {
        "specs" => &[],
        "audit" => &["audit.md"],
        "plan" => &["backlog.yaml", "architecture.md"],
        // Each deliverable has its own, made as it is built.
        "exec" => &[],
        "review" => &["review.md"],
        other => bail!("Unknown phase command `:{other}`"),
    };
    for f in phase_files {
        if f.ends_with(".yaml") {
            crate::infra::harness::board::backlog::ensure_backlog_file(&dir)?;
        } else {
            ensure_blackboard_file(&dir, f)?;
        }
    }
    crate::infra::harness::board::folders::clear_explorations(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
    );
    let update = |path: &Path, updates: &[(&str, &str)]| -> Result<()> {
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            path.parent().unwrap_or(Path::new(".")),
            &path.file_name().unwrap_or_default().to_string_lossy(),
            updates,
        )
    };
    let update_if_exists = |path: &Path, updates: &[(&str, &str)]| -> Result<()> {
        if path.exists() {
            update(path, updates)?;
        }
        Ok(())
    };
    match phase {
        "specs" => {
            update(&specs, &[("status", "DRAFT")])?;
            // Also without the file: a skip is only in `state.yaml`.
            update(
                &dir.join("audit.md"),
                &[("gate", "PENDING"), ("verdict", "PENDING")],
            )?;
            update_if_exists(&dir.join("backlog.yaml"), &[("status", "DRAFT")])?;
            update_if_exists(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        "audit" => {
            update(&specs, &[("status", "LOCKED")])?;
            update(
                &dir.join("audit.md"),
                &[("verdict", "PENDING"), ("gate", "PENDING")],
            )?;
        }
        "plan" => {
            update(&specs, &[("status", "LOCKED")])?;
            // Without a verdict on these specs, any `audit.md` is of earlier ones.
            let audit = crate::infra::harness::board::state::audit_state(&dir)?;
            let has_verdict = audit.verdict.is_some_and(|v| v != state::Verdict::Pending);
            let gate = match audit.gate {
                Some(state::Gate::Approved | state::Gate::Skipped) => None,
                _ if has_verdict && dir.join("audit.md").exists() => Some("APPROVED"),
                _ => Some("SKIPPED"),
            };
            if let Some(gate) = gate {
                update(&dir.join("audit.md"), &[("gate", gate)])?;
            }
            update(&dir.join("backlog.yaml"), &[("status", "DRAFT")])?;
            update_if_exists(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        // `check_exec` already requires an APPROVED backlog. A finished deliverable keeps
        // its summary.
        "exec" => {}
        "review" => {
            update(&specs, &[("status", "LOCKED")])?;
            update(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        _ => unreachable!(),
    }
    // Each review has its own tests.
    crate::infra::harness::board::state::set_tester_ran_tests(&dir, false)?;
    // Wins over the phase deduced from the locks.
    crate::infra::harness::board::state::set_active_phase(&dir, phase)?;
    Ok(())
}

/// The plan of an increment is approved: the build takes it, and the design goes back to
/// the specs, for the next increment. Its locks belong to the next one.
pub fn open_next_increment(dir: &Path) -> Result<()> {
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "specs.yaml",
        &[("status", "DRAFT")],
    )?;
    let audit = [("verdict", "PENDING"), ("gate", "PENDING")];
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "audit.md",
        &audit,
    )?;
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "architecture.md",
        &[("status", "DRAFT")],
    )?;
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "backlog.yaml",
        &[("status", "DRAFT")],
    )?;
    crate::infra::harness::board::state::set_active_phase(dir, "specs")
}

pub fn phase_kickoff(phase: &str) -> &'static str {
    match phase {
        "specs" => {
            "From `specs.yaml` (`DRAFT`) on the blackboard, invite the user to state their idea and refine it with them until you have a complete, verifiable spec, which you write to `specs.yaml` via `add_spec`/`update_spec`."
        }
        "audit" => {
            "From `specs.yaml` (`LOCKED`) on the blackboard, check the spec against the actual repository and give your verdict in `audit.md`."
        }
        "plan" => {
            "From `specs.yaml` (`LOCKED`) and `architecture.md` on the blackboard, cut the work into deliverables (`add_deliverable`), have the `T-x` tasks of each one produced in `backlog.yaml` (via `dispatch_backlogger`, one deliverable per call), and validate the coverage of the `specs.yaml` objectives before `finish_backlog` (which requires `architecture: APPROVED` + `specs: LOCKED` + `gate: APPROVED` or `SKIPPED` + a complete plan, which the build then takes)."
        }
        "exec" => {
            "From `backlog.yaml` (`APPROVED`) on the blackboard, run the `pending` tasks in order via `_dev` until the backlog is exhausted."
        }
        "review" => {
            "From `specs.yaml` and the diff of the work branch, assess compliance and give your verdict in `review.md`."
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use crate::base::timestamp;
    use crate::infra::harness::board::setup::ensure_blackboard_file;
    use crate::infra::harness::board::state::read_state_file;
    use crate::infra::harness::board::transitions::update_state_typed;
    use crate::infra::harness::workspace::setup::init_blackboard;
    use anyhow::{Result, bail};
    use std::env;
    use std::path::Path;

    /// `apply_phase_command` on an explicit directory, rather than one taken from a
    /// process-wide environment variable.
    fn apply_phase_command_in(dir: &Path, phase: &str) -> Result<()> {
        let specs = dir.join("specs.yaml");
        if !specs.exists() {
            bail!(
                "Blackboard not initialized (`{}` missing).",
                specs.display()
            );
        }
        let phase_files: &[&str] = match phase {
            "specs" => &[],
            "audit" => &["audit.md"],
            "plan" => &["backlog.yaml", "architecture.md"],
            "exec" => &[],
            "review" => &["review.md"],
            other => bail!("Unknown phase command `:{other}`"),
        };
        for f in phase_files {
            if f.ends_with(".yaml") {
                crate::infra::harness::board::backlog::ensure_backlog_file(dir)?;
            } else {
                ensure_blackboard_file(dir, f)?;
            }
        }
        crate::infra::harness::board::folders::clear_explorations(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
        );
        let update = |file: &str, updates: &[(&str, &str)]| -> Result<()> {
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                dir,
                file,
                updates,
            )
        };
        let update_if_exists = |file: &str, updates: &[(&str, &str)]| -> Result<()> {
            if dir.join(file).exists() {
                update(file, updates)?;
            }
            Ok(())
        };
        match phase {
            "specs" => {
                update("specs.yaml", &[("status", "DRAFT")])?;
                update_if_exists("audit.md", &[("gate", "PENDING"), ("verdict", "PENDING")])?;
                update_if_exists("backlog.yaml", &[("status", "DRAFT")])?;
                update_if_exists("review.md", &[("verdict", "PENDING")])?;
            }
            "audit" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("audit.md", &[("verdict", "PENDING"), ("gate", "PENDING")])?;
            }
            "plan" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update_if_exists("audit.md", &[("gate", "APPROVED")])?;
                update("backlog.yaml", &[("status", "DRAFT")])?;
                update_if_exists("review.md", &[("verdict", "PENDING")])?;
            }
            "exec" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("backlog.yaml", &[("status", "APPROVED")])?;
            }
            "review" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("review.md", &[("verdict", "PENDING")])?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    #[test]
    fn apply_phase_command_audit_locks_spec_and_resets_audit() {
        let root = env::temp_dir().join(format!(
            "penpen-phase-test-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("bb");
        init_blackboard(&dir, "main").unwrap();

        apply_phase_command_in(&dir, "audit").unwrap();
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must be LOCKED: {spec_fm:?}"
        );
        let audit_fm = read_state_file(&dir, "audit.md").unwrap();
        assert!(
            audit_fm.contains(&("verdict".to_string(), "PENDING".to_string()))
                && audit_fm.contains(&("gate".to_string(), "PENDING".to_string()))
        );
        assert!(
            !dir.join("exploration.md").exists(),
            "exploration.md is not created (explorations/ directory instead)"
        );

        apply_phase_command_in(&dir, "plan").unwrap();
        assert!(
            dir.join("backlog.yaml").exists(),
            "backlog.yaml created in Phase 3"
        );
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must be LOCKED after the plan: {spec_fm:?}"
        );
        apply_phase_command_in(&dir, "exec").unwrap();
        let backlog_fm = read_state_file(&dir, "backlog.yaml").unwrap();
        assert!(
            backlog_fm.contains(&("status".to_string(), "APPROVED".to_string())),
            "backlog must be APPROVED: {backlog_fm:?}"
        );

        let expl = dir.join("explorations");
        std::fs::create_dir_all(&expl).unwrap();
        std::fs::write(expl.join("q1.md"), "answer").unwrap();
        apply_phase_command_in(&dir, "review").unwrap();
        assert!(expl.is_dir());
        assert_eq!(
            std::fs::read_dir(&expl).unwrap().count(),
            0,
            "explorations/ emptied on phase transition"
        );

        apply_phase_command_in(&dir, "review").unwrap();
        assert!(
            dir.join("review.md").exists(),
            "review.md created in Phase 5"
        );
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must stay LOCKED after the review: {spec_fm:?}"
        );
        apply_phase_command_in(&dir, "specs").unwrap();
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(spec_fm.contains(&("status".to_string(), "DRAFT".to_string())));
        let review_fm = read_state_file(&dir, "review.md").unwrap();
        assert!(review_fm.contains(&("verdict".to_string(), "PENDING".to_string())));

        let _ = std::fs::remove_dir_all(&root);
    }
}
