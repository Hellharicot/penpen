use super::phases::{
    add_task, architecture_approved, architecture_approved_for_deliverable,
    architecture_approved_for_task, backlog_approved, finish_architecture, finish_backlog,
    finish_execution, finish_specs,
};
use super::review::{finish_deliverable_review, finish_final_review, settle_final_defects};
use super::tasks::report_task;
use super::types::{Defect, TaskStatus};
use crate::infra::harness::board::backlog::{Deliverable, add_task as backlog_add_task};
use crate::infra::harness::board::transitions::{update_state_typed, write_blackboard_file};
use crate::infra::harness::runtime::approval::{ReplPrompter, UserPrompter};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[test]
fn specs_without_an_objective_are_not_finished() {
    let dir = std::env::temp_dir().join(format!("penpen-finish-specs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(finish_specs(&dir).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn specs_require_user_stories_covering_every_objective_before_finishing() {
    let dir = temp_dir("finish-stories");
    let o1 = crate::infra::harness::board::specs::add_spec(&dir, "One", "g", "w", "t", &[], &[])
        .unwrap();
    let err = finish_specs(&dir).unwrap_err().to_string();
    assert!(err.contains("stories.toml"), "{err}");

    crate::infra::harness::board::stories::add_story(&dir, "Story 1", "sum", &[o1]).unwrap();
    finish_specs(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn repl_prompter_fails_closed_without_tty() {
    if *crate::base::IS_STDIN_TERMINAL {
        return;
    }
    let mut prompter = ReplPrompter;
    let err = prompter.prompt("question?").unwrap_err();
    assert!(err.to_string().contains("fail-closed"), "err: {err}");
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "penpen-control-{tag}-{}-{}",
        std::process::id(),
        crate::base::timestamp()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn phase4_blackboard(dir: &Path) {
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "specs.toml",
        "status: LOCKED\nbase_branch: main",
        "next_id = 1\n",
    )
    .unwrap();
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "audit.md",
        "verdict: GO\ngate: APPROVED",
        "# Audit\n",
    )
    .unwrap();
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "backlog.toml",
        "status: APPROVED",
        "",
    )
    .unwrap();
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "architecture.md",
        "status: APPROVED",
        "# Architecture\n",
    )
    .unwrap();
    crate::infra::harness::board::backlog::save_tasks(
        dir,
        &[crate::infra::harness::board::backlog::PlannedTask {
            id: "T-1".into(),
            title: "task one".into(),
            description: String::new(),
            oracle: String::new(),
            depends_on: Vec::new(),
            covers: Vec::new(),
            notes: String::new(),
            validation_only: false,
        }],
    )
    .unwrap();
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "review.md",
        "verdict: PENDING",
        "# Review\n",
    )
    .unwrap();
}

fn git_in(dir: &Path, args: &[&str]) {
    let _ = git_in_out(dir, args);
}

fn git_in_out(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git must be runnable");
    assert!(out.status.success(), "git {args:?} failed");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
    )
}

fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
    let _guard = crate::infra::harness::test_support::CWD_TEST_LOCK
        .lock()
        .unwrap();
    let cwd = env::current_dir().unwrap();
    env::set_current_dir(dir).unwrap();
    let out = f();
    env::set_current_dir(cwd).unwrap();
    out
}

#[test]
fn finish_execution_errors_while_tasks_pending() {
    let dir = temp_dir("exec-pending");
    phase4_blackboard(&dir);
    let err = finish_execution(&dir, "summary").unwrap_err();
    assert!(err.to_string().contains("no deliverable"), "got: {err}");
    crate::infra::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
    let err = finish_execution(&dir, "summary").unwrap_err();
    assert!(err.to_string().contains("T-1"), "got: {err}");
    assert!(!dir.join("deliverables").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_deliverable_review_sorts_defects_from_spec_gaps() {
    use crate::infra::harness::board::backlog::{PlannedTask, planned, save_tasks};
    use crate::infra::harness::board::run;
    use crate::infra::harness::board::run::DeliverableStatus;
    let dir = temp_dir("deliverable-review");
    let task = PlannedTask {
        covers: vec!["OBJ-1".into()],
        ..planned("T-1", "t", &[])
    };
    save_tasks(&dir, &[task]).unwrap();
    run::start_deliverable(&dir, "D-1", "base").unwrap();
    run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
    run::start_review(&dir, "D-1").unwrap();
    let defect = |objective: &str| Defect {
        objective: objective.into(),
        finding: "an empty cart gives 1".into(),
        kind: crate::infra::harness::board::run::DefectKind::Objective,
    };
    let review = |verdict, defects: &[Defect]| {
        let gaps = ["two equal prices".to_string()];
        finish_deliverable_review(&dir, "D-1", verdict, defects, &gaps)
    };
    let err = review("CHANGES_REQUESTED", &[defect("OBJ-7")]).unwrap_err();
    assert!(err.to_string().contains("spec gap"), "{err}");
    let err = review("APPROVED", &[defect("OBJ-1")]).unwrap_err();
    assert!(err.to_string().contains("with defects"), "{err}");
    let err = review("CHANGES_REQUESTED", &[]).unwrap_err();
    assert!(err.to_string().contains("without defects"), "{err}");
    let err = review("CHANGES_REQUESTED", &[defect("OBJ-1")]).unwrap_err();
    assert!(err.to_string().contains("tester"), "{err}");
    assert!(
        crate::infra::harness::board::inbox::load_gaps(&dir)
            .unwrap()
            .is_empty()
    );

    crate::infra::harness::board::state::set_tester_ran_tests(&dir, true).unwrap();
    let out = review("CHANGES_REQUESTED", &[defect("OBJ-1")]).unwrap();
    assert_eq!(out["spec_gaps"], serde_json::json!(["G-1"]));
    let reopened = run::deliverable_run(&dir, "D-1").unwrap();
    assert_eq!(reopened.status, DeliverableStatus::Building);
    assert_eq!(reopened.rejections, 1);
    assert_eq!(reopened.defects, ["OBJ-1: an empty cart gives 1"]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_final_review_has_its_defects_corrected_in_a_new_deliverable() {
    use crate::infra::harness::board::backlog::{Deliverable, add_deliverable, load_deliverables};
    use crate::infra::harness::board::run;
    use crate::infra::harness::board::run::DeliverableStatus;
    let dir = temp_dir("final-review");
    phase4_blackboard(&dir);
    let deliverable = |covers: &[&str], acceptance: &str| Deliverable {
        title: "d".into(),
        covers: covers.iter().map(|v| v.to_string()).collect(),
        acceptance: acceptance.into(),
        ..Default::default()
    };
    for title in ["one", "two"] {
        crate::infra::harness::board::specs::add_spec(&dir, title, "g", "w", "t", &[], &[])
            .unwrap();
    }
    crate::infra::harness::board::increments::lock(&dir).unwrap();
    crate::infra::harness::board::increments::mark_planned(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
    )
    .unwrap();
    // `phase4_blackboard` already has D-1, which covers nothing of these.
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable(&["OBJ-1"], "cargo test a"),
    )
    .unwrap();
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable(&["OBJ-1", "OBJ-2"], "cargo test b"),
    )
    .unwrap();
    let defect = |objective: &str| Defect {
        objective: objective.into(),
        finding: "the total is off by one".into(),
        kind: crate::infra::harness::board::run::DefectKind::Objective,
    };
    let gaps = ["rounding".to_string()];
    let err = finish_final_review(&dir, "CHANGES_REQUESTED", &[], &gaps, 2).unwrap_err();
    assert!(err.to_string().contains("without defects"), "{err}");
    let err =
        finish_final_review(&dir, "CHANGES_REQUESTED", &[defect("OBJ-9")], &gaps, 2).unwrap_err();
    assert!(err.to_string().contains("spec gap"), "{err}");

    let defects = [defect("OBJ-2"), defect("OBJ-1")];
    let out = finish_final_review(&dir, "CHANGES_REQUESTED", &defects, &gaps, 2).unwrap();
    assert_eq!(out["corrections"], "pending", "{out}");
    assert_eq!(
        settle_final_defects(&dir, true).unwrap().as_deref(),
        Some("D-4")
    );
    assert_eq!(settle_final_defects(&dir, true).unwrap(), None);
    let added = load_deliverables(&dir).unwrap().pop().unwrap();
    assert_eq!(added.covers, ["OBJ-1", "OBJ-2"]);
    assert_eq!(added.acceptance, "cargo test a && cargo test b");
    let started = run::deliverable_run(&dir, "D-4").unwrap();
    assert_eq!(started.status, DeliverableStatus::Planned);
    assert_eq!(started.defects.len(), 2);
    assert_eq!(added.increment, "I-2");
    assert_eq!(run::final_rejections(&dir).unwrap(), 1);
    let review = crate::infra::harness::board::state::simple_state(&dir, "review.md").unwrap();
    assert_eq!(
        review.verdict,
        Some(crate::infra::harness::board::state::Verdict::Pending)
    );

    // The user can decline it, then decides in the closing menu.
    finish_final_review(&dir, "CHANGES_REQUESTED", &defects, &[], 2).unwrap();
    assert_eq!(settle_final_defects(&dir, false).unwrap(), None);
    let review = crate::infra::harness::board::state::simple_state(&dir, "review.md").unwrap();
    assert_eq!(
        review.verdict,
        Some(crate::infra::harness::board::state::Verdict::ChangesRequested)
    );
    crate::infra::harness::board::transitions::update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "review.md",
        &[("verdict", "PENDING")],
    )
    .unwrap();

    // Once `review_rounds` is reached, the user decides.
    let out = finish_final_review(&dir, "CHANGES_REQUESTED", &defects, &[], 1).unwrap();
    assert!(out["corrections"].is_null(), "{out}");
    let review = crate::infra::harness::board::state::simple_state(&dir, "review.md").unwrap();
    assert_eq!(
        review.verdict,
        Some(crate::infra::harness::board::state::Verdict::ChangesRequested)
    );
    assert_eq!(
        crate::infra::harness::board::inbox::load_gaps(&dir)
            .unwrap()
            .len(),
        1
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn finish_backlog_rejects_drafting_or_superseded_coverage() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            crate::infra::harness::lane::set_current_for_test(
                crate::infra::harness::lane::Lane::Design,
            );
            crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
        }
    }
    let dir = temp_dir("approval-superseded");
    crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
    crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        &[("status", "LOCKED")],
    )
    .unwrap();
    crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "audit.md").unwrap();
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "audit.md",
        &[("gate", "SKIPPED")],
    )
    .unwrap();
    crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md").unwrap();
    crate::infra::harness::board::state::write_body(&dir, "architecture.md", "# Architecture\n")
        .unwrap();
    finish_architecture(&dir).unwrap();
    crate::infra::harness::board::increments::ensure_increment_architecture(&dir, "I-1").unwrap();
    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
    crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-1".into()));
    let _reset = Reset;
    crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        Deliverable {
            title: "only coverage".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();
    backlog_add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        crate::infra::harness::board::backlog::PlannedTask {
            title: "only task".into(),
            covers: vec!["OBJ-1".into()],
            oracle: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();

    // Still drafting: finish_backlog rejects until released.
    let err = finish_backlog(&dir).unwrap_err();
    assert!(err.to_string().contains("still drafting"), "{err}");

    crate::infra::harness::board::backlog::release_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        &crate::infra::harness::runtime::build::is_running,
    )
    .unwrap();
    crate::infra::harness::board::backlog::remove_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "T-1",
    )
    .unwrap();

    let err = finish_backlog(&dir).unwrap_err();
    assert!(err.to_string().contains("OBJ-1"), "{err}");
    assert!(
        !crate::infra::harness::board::increments::current(&dir)
            .unwrap()
            .unwrap()
            .planned
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn failed_correction_creation_restores_pending_defects() {
    use crate::infra::harness::board::backlog::{Deliverable, add_deliverable};
    let dir = temp_dir("correction-restore");
    phase4_blackboard(&dir);
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        Deliverable {
            title: "covered".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let pending = vec![crate::infra::harness::board::run::FinalDefect::objective(
        "OBJ-1",
        "wrong result",
    )];
    crate::infra::harness::board::run::set_final_defects(&dir, &pending).unwrap();

    let err = settle_final_defects(&dir, true).unwrap_err();
    assert!(err.to_string().contains("No increment"), "{err}");
    assert_eq!(
        crate::infra::harness::board::run::take_final_defects(&dir).unwrap(),
        pending
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn report_task_done_on_clean_tree_makes_no_commit() {
    let dir = temp_dir("task-clean");
    phase4_blackboard(&dir);
    let repo = temp_dir("task-clean-repo");
    git_in(&repo, &["init", "-b", "main"]);
    git_in(&repo, &["config", "user.email", "t@t"]);
    git_in(&repo, &["config", "user.name", "t"]);
    fs::write(repo.join("f.txt"), "a\n").unwrap();
    git_in(&repo, &["add", "-A"]);
    git_in(&repo, &["commit", "-m", "base"]);

    let report = with_cwd(&repo, || {
        report_task(&dir, "T-1", "done", "feat", "", "descriptive summary").unwrap()
    });
    assert_eq!(report.status, TaskStatus::Done);
    assert!(!report.committed, "clean tree must not produce a commit");
    let tasks = crate::infra::harness::board::backlog::load_backlog(&dir).unwrap();
    assert_eq!(
        tasks[0].status(),
        crate::infra::harness::board::run::TaskStatus::Done,
        "task must be done"
    );
    assert_eq!(
        crate::infra::harness::board::attempts::failure_count("T-1"),
        0
    );
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn report_task_done_dirty_tree_commits_a_conventional_commit() {
    let dir = temp_dir("task-dirty");
    phase4_blackboard(&dir);
    let repo = temp_dir("task-dirty-repo");
    git_in(&repo, &["init", "-b", "main"]);
    git_in(&repo, &["config", "user.email", "t@t"]);
    git_in(&repo, &["config", "user.name", "t"]);
    fs::write(repo.join("f.txt"), "a\n").unwrap();
    git_in(&repo, &["add", "-A"]);
    git_in(&repo, &["commit", "-m", "base"]);
    fs::write(repo.join("dirty.txt"), "work\n").unwrap();

    let summary = "Add unit tests for the harness module";
    // Its deliverable has no scope.
    let expected = format!("test: {summary}");

    let report = with_cwd(&repo, || {
        report_task(&dir, "T-1", "done", "test", summary, "More about it").unwrap()
    });
    assert!(report.committed, "dirty tree must produce a commit");
    assert_eq!(report.commit_message.as_deref(), Some(expected.as_str()));
    let (_, log) = git_in_out(&repo, &["log", "-1", "--format=%B"]);
    assert!(log.starts_with(&expected), "{log}");
    assert!(log.contains("More about it"), "{log}");
    // Task commits carry the PenPen signature (without review or human lines yet).
    assert!(log.contains("Built with PenPen"), "{log}");
    assert!(!log.contains("AI review"), "{log}");
    assert!(!log.contains("Human:"), "{log}");
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&repo);
}

fn phase3_blackboard(dir: &Path) {
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "specs.toml",
        "status: LOCKED\nbase_branch: main",
        "next_id = 1\n",
    )
    .unwrap();
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "audit.md",
        "verdict: GO\ngate: APPROVED",
        "# Audit\n",
    )
    .unwrap();
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        "architecture.md",
        "status: APPROVED",
        "# Architecture\n",
    )
    .unwrap();
    crate::infra::harness::board::specs::persist_specs(
        dir,
        &crate::infra::harness::board::specs::Specs {
            objectives: vec![
                crate::infra::harness::board::specs::SpecObjective {
                    id: "OBJ-1".into(),
                    title: "t".into(),
                    given: "g".into(),
                    when: "w".into(),
                    then: "t".into(),
                    examples: Vec::new(),
                    covers: Vec::new(),
                },
                crate::infra::harness::board::specs::SpecObjective {
                    id: "OBJ-2".into(),
                    title: "u".into(),
                    given: "g".into(),
                    when: "w".into(),
                    then: "t".into(),
                    examples: Vec::new(),
                    covers: Vec::new(),
                },
            ],
            next_id: 3,
        },
    )
    .unwrap();
    crate::infra::harness::board::backlog::save_tasks(
        dir,
        &[
            crate::infra::harness::board::backlog::PlannedTask {
                id: "T-1".into(),
                title: "task one".into(),
                description: String::new(),
                oracle: String::new(),
                depends_on: Vec::new(),
                covers: vec!["OBJ-1".into()],
                notes: String::new(),
                validation_only: false,
            },
            crate::infra::harness::board::backlog::PlannedTask {
                id: "T-2".into(),
                title: "task two".into(),
                description: String::new(),
                oracle: String::new(),
                depends_on: Vec::new(),
                covers: vec!["OBJ-2".into()],
                notes: String::new(),
                validation_only: false,
            },
        ],
    )
    .unwrap();
}

#[test]
fn finish_backlog_requires_specs_locked() {
    let dir = temp_dir("finish-backlog-specs");
    phase3_blackboard(&dir);
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        &[("status", "DRAFT")],
    )
    .unwrap();
    let err = finish_backlog(&dir).unwrap_err();
    assert!(err.to_string().contains("specs: LOCKED"), "got: {err}");
    assert!(!backlog_approved(&dir).unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn finish_backlog_requires_gate_approved_not_audit_approved() {
    let dir = temp_dir("finish-backlog-gate");
    phase3_blackboard(&dir);
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "audit.md",
        &[("verdict", "APPROVED"), ("gate", "PENDING")],
    )
    .unwrap();
    let err = finish_backlog(&dir).unwrap_err();
    assert!(err.to_string().contains("gate: APPROVED"), "got: {err}");
    assert!(err.to_string().contains("audit: APPROVED"), "got: {err}");
    assert!(!backlog_approved(&dir).unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn coverage_rejects_cover_all_task_over_five_objectives() {
    let dir = temp_dir("coverage-coverall");
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        "status: LOCKED\nbase_branch: main",
        "next_id = 1\n",
    )
    .unwrap();
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "audit.md",
        "verdict: GO\ngate: APPROVED",
        "# Audit\n",
    )
    .unwrap();
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        "status: APPROVED",
        "# Architecture\n",
    )
    .unwrap();
    let objectives: Vec<crate::infra::harness::board::specs::SpecObjective> = (1..=6)
        .map(|i| crate::infra::harness::board::specs::SpecObjective {
            id: format!("OBJ-{i}"),
            title: format!("objective {i}"),
            given: String::new(),
            when: String::new(),
            then: String::new(),
            examples: Vec::new(),
            covers: Vec::new(),
        })
        .collect();
    crate::infra::harness::board::specs::persist_specs(
        &dir,
        &crate::infra::harness::board::specs::Specs {
            objectives,
            next_id: 7,
        },
    )
    .unwrap();
    crate::infra::harness::board::backlog::save_tasks(
        &dir,
        &[crate::infra::harness::board::backlog::PlannedTask {
            id: "T-1".into(),
            title: "do everything".into(),
            description: String::new(),
            oracle: String::new(),
            depends_on: Vec::new(),
            covers: (1..=6).map(|i| format!("OBJ-{i}")).collect(),
            notes: String::new(),
            validation_only: false,
        }],
    )
    .unwrap();
    let err = finish_backlog(&dir).unwrap_err();
    for i in 1..=6 {
        assert!(
            err.to_string().contains(&format!("OBJ-{i}")),
            "expected OBJ-{i}: {err}"
        );
    }
    assert!(
        err.to_string().contains("code.limits.max_covers_per_task"),
        "expected a clear limit message: {err}"
    );
    assert!(
        err.to_string().contains("covers 6 objectives"),
        "expected objective count: {err}"
    );
    assert!(!backlog_approved(&dir).unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn add_task_stays_unlocked_for_planned_increment_after_open_next_increment() {
    let dir = std::env::temp_dir().join(format!("penpen-ctrl-arch-inc-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
    crate::infra::harness::board::specs::add_spec(&dir, "first", "g", "w", "t", &[], &[]).unwrap();
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        &[("status", "LOCKED")],
    )
    .unwrap();
    crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md").unwrap();
    std::fs::write(dir.join("architecture.md"), "# Design\n").unwrap();
    finish_architecture(&dir).unwrap();
    crate::infra::harness::board::backlog::ensure_backlog_file(&dir).unwrap();
    let d_id = crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        crate::infra::harness::board::backlog::Deliverable {
            title: "first deliverable".into(),
            increment: "I-1".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "cargo test".into(),
            ..Default::default()
        },
    )
    .unwrap();

    // Opening the next increment resets global architecture.md back to DRAFT.
    crate::infra::harness::flow::phases::open_next_increment(&dir).unwrap();
    assert!(!architecture_approved(&dir).unwrap());
    assert!(architecture_approved_for_deliverable(&dir, &d_id).unwrap());

    // Build-lane backlogger can still add a task to I-1's deliverable.
    let mut task = crate::infra::harness::board::backlog::planned("", "follow-up task", &[]);
    task.oracle = "true".into();
    task.covers = vec!["OBJ-1".into()];
    let t_id = add_task(&dir, &d_id, task).unwrap();
    assert!(architecture_approved_for_task(&dir, &t_id).unwrap());

    // Unknown / unapproved deliverable remains locked.
    assert!(!architecture_approved_for_deliverable(&dir, "D-99").unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn finish_architecture_preserves_user_edited_live_architecture() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            crate::infra::harness::lane::set_current_for_test(
                crate::infra::harness::lane::Lane::Design,
            );
            crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
        }
    }
    let dir = temp_dir("arch-user-edit");
    crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
    crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        &[("status", "LOCKED")],
    )
    .unwrap();
    crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md").unwrap();
    crate::infra::harness::board::state::write_body(&dir, "architecture.md", "# Initial\n")
        .unwrap();
    crate::infra::harness::board::state::record_checksum(&dir, "architecture.md").unwrap();
    crate::infra::harness::board::increments::ensure_increment_architecture(&dir, "I-1").unwrap();

    // Simulate user editing the live architecture while Plan edits the increment copy.
    std::fs::write(dir.join("architecture.md"), "# User Edited Live\n").unwrap();
    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
    crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-1".into()));
    let _reset = Reset;
    let inc_arch = crate::infra::harness::board::increments::increment_folder(&dir, "I-1")
        .join("architecture.md");
    std::fs::write(&inc_arch, "# Planned Snapshot\n").unwrap();

    finish_architecture(&dir).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("architecture.md")).unwrap(),
        "# User Edited Live\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn final_review_uses_pinned_increment_and_creates_corrections_while_next_plans() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            crate::infra::harness::runtime::build::set_final_review_increment(None);
        }
    }
    let dir = temp_dir("pinned-review");
    phase4_blackboard(&dir);
    crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::increments::lock(&dir).unwrap();
    crate::infra::harness::board::increments::mark_planned(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
    )
    .unwrap();
    crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        crate::infra::harness::board::backlog::Deliverable {
            title: "first".into(),
            increment: "I-1".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();

    // While I-1 is under final review, I-2 is locked & unplanned.
    crate::infra::harness::board::specs::add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::increments::lock(&dir).unwrap();
    crate::infra::harness::runtime::build::set_final_review_increment(Some("I-1".into()));
    let _reset = Reset;

    // OBJ-2 belongs to unplanned I-2, not pinned I-1 -> rejected!
    let err = finish_final_review(
        &dir,
        "CHANGES_REQUESTED",
        &[Defect {
            objective: "OBJ-2".into(),
            finding: "wrong scope".into(),
            kind: crate::infra::harness::board::run::DefectKind::Objective,
        }],
        &[],
        2,
    )
    .unwrap_err();
    assert!(err.to_string().contains("OBJ-2"), "{err}");

    // OBJ-1 belongs to pinned I-1 -> accepted, and corrections attach without breaking I-2.
    finish_final_review(
        &dir,
        "CHANGES_REQUESTED",
        &[Defect {
            objective: "OBJ-1".into(),
            finding: "broken".into(),
            kind: crate::infra::harness::board::run::DefectKind::Objective,
        }],
        &[],
        2,
    )
    .unwrap();
    let correction = settle_final_defects(&dir, true).unwrap().unwrap();
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(&dir).unwrap();
    let fix = deliverables.iter().find(|d| d.id == correction).unwrap();
    assert_eq!(fix.increment, "I-1");
    assert!(
        !crate::infra::harness::board::increments::get(&dir, "I-2")
            .unwrap()
            .planned
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn add_task_rejects_non_boolean_validation_only() {
    let dir = temp_dir("add-task-validation-only");
    phase3_blackboard(&dir);
    let mut prompter = ReplPrompter;
    let err = super::eval_control_tool_in(
        &dir,
        &mut prompter,
        "add_task",
        &serde_json::json!({"deliverable": "D-1", "title": "check", "validation_only": "yes"}),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("must be a boolean"), "{err}");

    let bad_covers = super::eval_control_tool_in(
        &dir,
        &mut prompter,
        "add_task",
        &serde_json::json!({
            "deliverable": "D-1",
            "title": "check",
            "covers": ["OBJ-1", 42]
        }),
    )
    .unwrap_err()
    .to_string();
    assert!(bad_covers.contains("array of strings"), "{bad_covers}");

    let ok = super::eval_control_tool_in(
        &dir,
        &mut prompter,
        "add_task",
        &serde_json::json!({
            "deliverable": "D-1",
            "title": "check",
            "oracle": "true",
            "covers": ["OBJ-1"],
            "validation_only": true
        }),
    )
    .unwrap();
    let id = ok["task_id"].as_str().unwrap();
    assert!(
        crate::infra::harness::board::backlog::read_task(&dir, id)
            .unwrap()
            .validation_only
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn add_task_warns_on_regression_or_test_only_tasks() {
    let dir = temp_dir("add-task-test-warning");
    phase3_blackboard(&dir);
    let mut prompter = ReplPrompter;

    let normal = super::eval_control_tool_in(
        &dir,
        &mut prompter,
        "add_task",
        &serde_json::json!({
            "deliverable": "D-1",
            "title": "Add cursor shape tracking",
            "covers": ["OBJ-1"],
            "oracle": "cargo test ui::tui::"
        }),
    )
    .unwrap();
    assert!(normal.get("warnings").is_none(), "{normal}");

    let flagged = super::eval_control_tool_in(
        &dir,
        &mut prompter,
        "add_task",
        &serde_json::json!({
            "deliverable": "D-1",
            "title": "Add terminal cursor regression coverage",
            "covers": ["OBJ-1"],
            "oracle": "cargo test terminal_cursor_shape_regressions"
        }),
    )
    .unwrap();
    assert!(
        flagged["warnings"]
            .as_array()
            .is_some_and(|w| !w.is_empty()),
        "{flagged}"
    );

    let validated = super::eval_control_tool_in(
        &dir,
        &mut prompter,
        "add_task",
        &serde_json::json!({
            "deliverable": "D-1",
            "title": "Add regression test check",
            "covers": ["OBJ-1"],
            "oracle": "cargo test foo_regressions",
            "validation_only": true
        }),
    )
    .unwrap();
    assert!(validated.get("warnings").is_none(), "{validated}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parse_reported_tests_validates_axis_c_entries() {
    use crate::infra::harness::board::run::TestKind;

    assert!(
        super::parse_reported_tests(&serde_json::json!({}), false)
            .unwrap()
            .is_empty()
    );
    assert!(super::parse_reported_tests(&serde_json::json!({}), true).is_err());
    assert!(
        super::parse_reported_tests(&serde_json::json!({"tests": []}), true)
            .unwrap()
            .is_empty()
    );

    let parsed = super::parse_reported_tests(
        &serde_json::json!({
            "tests": [
                {
                    "file": "src/ui/tui/terminal.rs",
                    "name": "cursor_policy_covers_modes",
                    "kind": "spec_or_bugfix",
                    "note": "fails without diff_preview guard"
                },
                {
                    "file": "src/ui/tui/input/tests/keys.rs",
                    "kind": "characterization"
                }
            ]
        }),
        true,
    )
    .unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].kind, TestKind::SpecOrBugfix);
    assert_eq!(parsed[0].name, "cursor_policy_covers_modes");
    assert_eq!(parsed[1].kind, TestKind::Characterization);
    assert!(parsed[1].name.is_empty());

    assert!(
        super::parse_reported_tests(
            &serde_json::json!({
                "tests": [{"file": "tests/a.rs", "kind": "unknown_kind"}]
            }),
            true
        )
        .is_err()
    );
    assert!(
        super::parse_reported_tests(
            &serde_json::json!({
                "tests": [{"file": "   ", "kind": "spec_or_bugfix"}]
            }),
            true
        )
        .is_err()
    );
}

#[test]
fn set_task_tests_persists_entries_in_the_run() {
    use crate::infra::harness::board::run::{ReportedTest, TestKind, set_task_tests, task_run};

    let dir = env::temp_dir().join(format!("penpen-report-tests-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    set_task_tests(
        &dir,
        "T-1",
        vec![ReportedTest {
            file: "src/foo.rs".into(),
            name: "covers_new_branch".into(),
            kind: TestKind::SpecOrBugfix,
            change: crate::infra::harness::board::run::TestChange::New,
            flags: Vec::new(),
            note: String::new(),
        }],
    )
    .unwrap();
    let run = task_run(&dir, "T-1").unwrap();
    assert_eq!(run.tests.len(), 1);
    assert_eq!(run.tests[0].kind, TestKind::SpecOrBugfix);
    assert_eq!(run.tests[0].file, "src/foo.rs");

    set_task_tests(&dir, "T-1", vec![]).unwrap();
    assert!(task_run(&dir, "T-1").unwrap().tests.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn final_defect_invariant_blocks_review_and_legacy_tuple_deserializes() {
    use crate::infra::harness::board::backlog::{add_deliverable, load_deliverables};
    use crate::infra::harness::board::run::{DefectKind, FinalDefect};
    let legacy: FinalDefect = serde_json::from_str(r#"["OBJ-15", "legacy finding"]"#).unwrap();
    assert_eq!(legacy, FinalDefect::objective("OBJ-15", "legacy finding"));
    let inv = FinalDefect::invariant(
        "mod_rs_only_declares_modules_and_imports",
        "helper in mod.rs",
    );
    assert_eq!(inv.kind, DefectKind::Invariant);
    let round_trip: FinalDefect =
        serde_json::from_str(&serde_json::to_string(&inv).unwrap()).unwrap();
    assert_eq!(round_trip, inv);

    let dir = temp_dir("invariant-final-review");
    phase4_blackboard(&dir);
    crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::increments::lock(&dir).unwrap();
    crate::infra::harness::board::increments::mark_planned(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
    )
    .unwrap();
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        Deliverable {
            title: "d".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "cargo test".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let defects = [Defect {
        objective: "mod_rs_only_declares_modules_and_imports".into(),
        finding: "helper placed in src/ui/tui/view/mod.rs".into(),
        kind: DefectKind::Invariant,
    }];
    let out = finish_final_review(&dir, "CHANGES_REQUESTED", &defects, &[], 2).unwrap();
    assert_eq!(out["corrections"], "pending", "{out}");
    let created = settle_final_defects(&dir, true).unwrap().unwrap();
    let added = load_deliverables(&dir)
        .unwrap()
        .into_iter()
        .find(|d| d.id == created)
        .unwrap();
    assert_eq!(added.acceptance_command(), "true && cargo test");
    assert!(
        added
            .covers
            .contains(&"mod_rs_only_declares_modules_and_imports".to_string())
    );

    // Mixed objective + invariant defects must still include branch-wide acceptance checks.
    let mixed = [
        Defect {
            objective: "OBJ-1".into(),
            finding: "obj broken".into(),
            kind: DefectKind::Objective,
        },
        Defect {
            objective: "arch_guard".into(),
            finding: "invariant broken".into(),
            kind: DefectKind::Invariant,
        },
    ];
    finish_final_review(&dir, "CHANGES_REQUESTED", &mixed, &[], 3).unwrap();
    let mixed_id = settle_final_defects(&dir, true).unwrap().unwrap();
    let mixed_d = load_deliverables(&dir)
        .unwrap()
        .into_iter()
        .find(|d| d.id == mixed_id)
        .unwrap();
    assert!(mixed_d.acceptance_command().contains("true"), "{mixed_d:?}");
    assert!(
        mixed_d.acceptance_command().contains("cargo test"),
        "{mixed_d:?}"
    );

    // Invalid defect kind must be rejected instead of silently defaulting to `objective`.
    assert!(
        super::types::defects_argument(&serde_json::json!({
            "defects": [{"objective": "OBJ-1", "finding": "x", "kind": "typo"}]
        }))
        .is_err()
    );
    let _ = fs::remove_dir_all(&dir);
}
