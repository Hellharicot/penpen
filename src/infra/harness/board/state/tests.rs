use super::{
    AuditSnapshot, AuditState, BlackboardState, Gate, Phase, PlanSnapshot, ReviewSnapshot,
    SpecSnapshot, SpecState, Status, Verdict, changed_files, current_phase,
    current_phase_with_pilot, deduce_phase, load_state, save_state, spec_state, unlock_file,
};
use crate::infra::harness::board::transitions::write_blackboard_file;
use std::env;
use std::fs::create_dir_all;
use std::path::PathBuf;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = env::temp_dir().join(format!(
        "penpen-state-{tag}-{}-{}",
        std::process::id(),
        crate::base::timestamp()
    ));
    let _ = std::fs::remove_dir_all(&d);
    create_dir_all(&d).unwrap();
    d
}

fn spec(status: Status) -> SpecSnapshot {
    SpecSnapshot {
        status,
        base_branch: "main".into(),
    }
}
fn audit(verdict: Verdict, gate: Gate) -> AuditSnapshot {
    AuditSnapshot { verdict, gate }
}
fn plan(status: Status) -> PlanSnapshot {
    PlanSnapshot { status }
}
fn review(verdict: Verdict) -> ReviewSnapshot {
    ReviewSnapshot { verdict }
}

#[test]
fn phase_truth_table() {
    assert_eq!(
        deduce_phase(
            &spec(Status::Draft),
            &audit(Verdict::Pending, Gate::Pending),
            &plan(Status::Draft),
            &review(Verdict::Pending)
        ),
        Phase::Phase1Spec
    );
    assert_eq!(
        deduce_phase(
            &spec(Status::Locked),
            &audit(Verdict::Pending, Gate::Pending),
            &plan(Status::Draft),
            &review(Verdict::Pending)
        ),
        Phase::Phase2Audit
    );
    assert_eq!(
        deduce_phase(
            &spec(Status::Locked),
            &audit(Verdict::Go, Gate::Approved),
            &plan(Status::Draft),
            &review(Verdict::Pending)
        ),
        Phase::Phase3Plan
    );
    assert_eq!(
        deduce_phase(
            &spec(Status::Locked),
            &audit(Verdict::Go, Gate::Approved),
            &plan(Status::Approved),
            &review(Verdict::Pending)
        ),
        Phase::Phase4Exec
    );
    assert_eq!(
        deduce_phase(
            &spec(Status::Locked),
            &audit(Verdict::Go, Gate::Approved),
            &plan(Status::Approved),
            &review(Verdict::ChangesRequested)
        ),
        Phase::Phase5Review
    );
    assert_eq!(
        deduce_phase(
            &spec(Status::Locked),
            &audit(Verdict::Go, Gate::Approved),
            &plan(Status::Approved),
            &review(Verdict::Go)
        ),
        Phase::Phase5Review
    );
    assert_eq!(
        deduce_phase(
            &spec(Status::Draft),
            &audit(Verdict::Pending, Gate::Pending),
            &plan(Status::Draft),
            &review(Verdict::Approved)
        ),
        Phase::EndOfPipeline
    );
}

#[test]
fn current_phase_with_pilot_prefers_earlier_pilot_phase() {
    let dir = tmp_dir("pilot");
    let mut state = BlackboardState::default();
    state.specs = Some(SpecState {
        status: Some(Status::Locked),
        base_branch: Some("main".into()),
    });
    state.audit = Some(AuditState {
        verdict: Some(Verdict::Go),
        gate: Some(Gate::Approved),
    });
    save_state(&dir, &state).unwrap();
    assert_eq!(current_phase(&dir).unwrap(), Phase::Phase3Plan);
    assert_eq!(
        current_phase_with_pilot(&dir, Some("_specifier")).unwrap(),
        Phase::Phase1Spec
    );
    assert_eq!(
        current_phase_with_pilot(&dir, Some("_planner")).unwrap(),
        Phase::Phase3Plan
    );
    assert_eq!(
        current_phase_with_pilot(&dir, None).unwrap(),
        Phase::Phase3Plan
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn write_body_records_checksum_and_verify_detects_tampering() {
    let dir = tmp_dir("cksum");
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.yaml",
        "status: LOCKED\nbase_branch: main",
        "objectives: []\n",
    )
    .unwrap();
    let state = load_state(&dir).unwrap();
    assert!(state.checksums.as_ref().unwrap().contains_key("specs.yaml"));
    assert!(changed_files(&dir).unwrap().is_empty());
    std::fs::write(dir.join("specs.yaml"), "objectives: []\n# modified\n").unwrap();
    let tampered = changed_files(&dir).unwrap();
    unlock_file(&dir, "specs.yaml").unwrap();
    assert_eq!(tampered, vec!["specs.yaml".to_string()]);
    let s = spec_state(&dir).unwrap();
    assert_eq!(s.status, Some(Status::Draft));
    assert!(changed_files(&dir).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
