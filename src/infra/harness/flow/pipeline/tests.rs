use crate::infra::chat::AppContext;
use crate::infra::harness::board::state::Phase;

/// Writes `state.yaml` as given.
fn seed_state(dir: &std::path::Path, yaml: &str) {
    std::fs::write(dir.join("state.yaml"), yaml).unwrap();
}

fn tmp_bb(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "penpen-repl-{tag}-{}-{}",
        std::process::id(),
        crate::base::timestamp()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn an_approved_gate_moves_to_phase3() {
    let dir = tmp_bb("p2");
    seed_state(
        &dir,
        "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: PENDING\n  gate: PENDING\n",
    );
    assert_eq!(
        crate::infra::harness::board::state::current_phase(&dir).unwrap(),
        Phase::Phase2Audit
    );
    crate::infra::harness::board::transitions::update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "audit.md",
        &[("gate", "APPROVED")],
    )
    .unwrap();
    assert_eq!(
        crate::infra::harness::board::state::current_phase(&dir).unwrap(),
        Phase::Phase3Plan
    );
    let a = crate::infra::harness::board::state::audit_state(&dir).unwrap();
    assert_eq!(
        a.verdict,
        Some(crate::infra::harness::board::state::Verdict::Pending)
    );
    assert_eq!(
        a.gate,
        Some(crate::infra::harness::board::state::Gate::Approved)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn phase3_stays_phase3_after_finish_backlog_until_exec_launched() {
    let dir = tmp_bb("p3manual");
    seed_state(
        &dir,
        "specs:\n  status: LOCKED\n  base_branch: main\naudit:\n  verdict: GO\n  gate: APPROVED\nbacklog:\n  status: APPROVED\n",
    );
    assert_eq!(
        crate::infra::harness::board::state::current_phase(&dir).unwrap(),
        Phase::Phase3Plan
    );
    assert_eq!(
        crate::infra::harness::board::state::current_phase_with_pilot(&dir, Some("PenPlan"))
            .unwrap(),
        Phase::Phase3Plan
    );
    crate::infra::harness::board::transitions::write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        "status: APPROVED",
        "# Archi\n",
    )
    .unwrap();
    crate::infra::harness::board::backlog::save_tasks(
        &dir,
        &[crate::infra::harness::board::backlog::PlannedTask {
            id: "T-1".into(),
            title: "t".into(),
            description: String::new(),
            oracle: String::new(),
            depends_on: Vec::new(),
            covers: Vec::new(),
            notes: String::new(),
            validation_only: false,
        }],
    )
    .unwrap();
    crate::infra::harness::board::state::set_active_phase(&dir, "build").unwrap();
    assert_eq!(
        crate::infra::harness::board::state::current_phase(&dir).unwrap(),
        Phase::Phase4Build
    );
    assert_eq!(
        crate::infra::harness::board::state::current_phase_with_pilot(&dir, Some("PenBuild"))
            .unwrap(),
        Phase::Phase4Build
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn purge_ram_forgets_the_session_and_the_attempts() {
    crate::infra::harness::board::attempts::record_failure("T-purge", "reason");
    assert!(crate::infra::harness::board::attempts::failure_count("T-purge") > 0);

    let config = AppContext::default();
    super::reset::purge_ram(&config).unwrap();

    assert_eq!(
        crate::infra::harness::board::attempts::failure_count("T-purge"),
        0
    );
    assert!(config.conversation.read().session.is_none());
    assert!(
        crate::infra::harness::runtime::dev_state::dev_state(&config.conversation.read())
            .pilot_session
            .is_none()
    );
}
