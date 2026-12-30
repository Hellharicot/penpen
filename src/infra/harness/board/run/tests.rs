use super::{TaskStatus, load_runs, record, set_lead_notes, set_status};
use std::path::PathBuf;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "penpen-run-{tag}-{}-{}",
        std::process::id(),
        crate::base::timestamp()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_merge_carries_every_reviewed_deliverable() {
    use super::{build_and_approve, mark_merged, start_deliverable};
    let dir = tmp_dir("merged");
    for id in ["D-1", "D-2", "D-3"] {
        start_deliverable(&dir, id, "base").unwrap();
    }
    build_and_approve(&dir, "D-1").unwrap();
    build_and_approve(&dir, "D-2").unwrap();
    assert_eq!(mark_merged(&dir).unwrap(), ["D-1", "D-2"]);
    build_and_approve(&dir, "D-3").unwrap();
    assert_eq!(mark_merged(&dir).unwrap(), ["D-3"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_closed_task_stays_closed() {
    let dir = tmp_dir("closed");
    assert!(load_runs(&dir).unwrap().is_empty());
    set_status(&dir, "T-1", TaskStatus::Done).unwrap();
    set_status(&dir, "T-1", TaskStatus::Done).unwrap();
    assert!(set_status(&dir, "T-1", TaskStatus::Pending).is_err());
    assert!(set_status(&dir, "T-1", TaskStatus::Accepted).is_err());
    let runs = load_runs(&dir).unwrap();
    assert_eq!(runs["T-1"].status, TaskStatus::Done);
    assert_eq!(runs["T-1"].history, ["status -> done"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn superseding_a_task_preserves_its_run() {
    let dir = tmp_dir("supersede");
    set_lead_notes(&dir, "T-1", "  look in src/a.rs \n").unwrap();
    record(&dir, "T-1", "oracle `a` -> `b`").unwrap();
    set_status(&dir, "T-2", TaskStatus::Accepted).unwrap();
    super::supersede_task(&dir, "T-1").unwrap();
    let runs = load_runs(&dir).unwrap();
    assert_eq!(runs["T-1"].lead_notes, "look in src/a.rs");
    assert_eq!(runs["T-1"].status, TaskStatus::Superseded);
    assert_eq!(runs["T-1"].history, ["oracle `a` -> `b`", "superseded"]);
    assert_eq!(runs["T-2"].status, TaskStatus::Accepted);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restore_integration_preserves_unrelated_updates() {
    let dir = tmp_dir("restore-integration");
    super::start_deliverable(&dir, "D-1", "base").unwrap();
    super::build_and_approve(&dir, "D-1").unwrap();
    super::set_integrated(&dir, "before").unwrap();
    let backup = super::backup_integration(&dir).unwrap();

    super::mark_merged(&dir).unwrap();
    super::set_integrated(&dir, "during").unwrap();
    record(&dir, "T-1", "concurrent update").unwrap();
    super::restore_integration(&dir, &backup).unwrap();

    assert_eq!(super::integrated(&dir).unwrap(), "before");
    assert!(!super::deliverable_run(&dir, "D-1").unwrap().merged);
    assert_eq!(
        load_runs(&dir).unwrap()["T-1"].history,
        ["concurrent update"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn finishing_without_review_marks_done_not_reviewed() {
    let dir = tmp_dir("done-no-review");
    super::start_deliverable(&dir, "D-1", "base").unwrap();
    super::finish_deliverable(&dir, "D-1", false, "head").unwrap();
    assert!(
        !super::deliverable_run(&dir, "D-1")
            .unwrap()
            .status
            .is_finished()
    );
    super::finish_without_review(&dir, "D-1").unwrap();
    let run = super::deliverable_run(&dir, "D-1").unwrap();
    assert_eq!(run.status, super::DeliverableStatus::Done);
    assert!(run.status.is_finished());
    assert_ne!(run.status, super::DeliverableStatus::Reviewed);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reopen_allows_only_done_to_pending() {
    let dir = tmp_dir("reopen-done");
    super::set_status(&dir, "T-1", super::TaskStatus::Done).unwrap();
    assert!(super::set_status(&dir, "T-1", super::TaskStatus::Pending).is_err());
    super::reopen(&dir, "T-1").unwrap();
    assert_eq!(
        super::task_run(&dir, "T-1").unwrap().status,
        super::TaskStatus::Pending
    );
    super::reopen(&dir, "T-1").unwrap();

    super::set_status(&dir, "T-2", super::TaskStatus::Accepted).unwrap();
    assert!(super::reopen(&dir, "T-2").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
