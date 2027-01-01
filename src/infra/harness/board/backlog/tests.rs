use super::{
    Deliverable, PlannedTask, accept_task, add_deliverable, add_task, all_deliverables_finished,
    all_tasks_done, build_task_context, check_plan, has_pending_plan_deliverables, load_backlog,
    load_deliverables, mark_task_done, next_deliverable, next_pending_task, planned,
    release_deliverable, remove_deliverable, remove_task, seed_backlog, update_deliverable,
    update_task, validate_dispatch_task,
};
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::TaskStatus;
use std::env;
use std::fs;
use std::path::PathBuf;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = env::temp_dir().join(format!(
        "penpen-backlog-{tag}-{}-{}",
        std::process::id(),
        crate::base::timestamp()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn validate_dispatch_task_rules() {
    let dir = tmp_dir("dispatch");
    let one = PlannedTask {
        description: "desc one".into(),
        oracle: "cargo test green".into(),
        notes: "note".into(),
        ..planned("T-1", "task one", &["T-2"])
    };
    seed_backlog(
        &dir,
        &[
            (one, TaskStatus::Pending),
            (planned("T-2", "task two", &[]), TaskStatus::Pending),
            (planned("T-3", "task three", &[]), TaskStatus::Done),
        ],
    )
    .unwrap();
    assert!(validate_dispatch_task(&dir, "").is_err());
    let err = validate_dispatch_task(&dir, "T-42").unwrap_err();
    assert!(err.to_string().contains("T-42"), "got: {err}");
    let err = validate_dispatch_task(&dir, "T-3").unwrap_err();
    assert!(err.to_string().contains("done"), "got: {err}");
    let err = validate_dispatch_task(&dir, "T-1").unwrap_err();
    assert!(err.to_string().contains("T-2"), "got: {err}");
    let task = validate_dispatch_task(&dir, "T-2").unwrap();
    assert_eq!(task.id, "T-2");
    let ctx = build_task_context(&task);
    assert!(
        ctx.contains("T-2") && ctx.contains("task two"),
        "ctx: {ctx}"
    );
    let ctx1 = build_task_context(&validate_dispatch_task(&dir, "T-2").unwrap());
    assert!(!ctx1.contains("Oracle"), "no empty oracle: {ctx1}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn next_pending_task_filters_depends_on() {
    let dir = tmp_dir("deps");
    seed_backlog(
        &dir,
        &[
            (planned("T-1", "a", &["T-2"]), TaskStatus::Pending),
            (planned("T-2", "b", &[]), TaskStatus::Pending),
        ],
    )
    .unwrap();
    assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-2");
    accept_task(&dir, "T-2").unwrap();
    assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-1");
    mark_task_done(&dir, "T-1").unwrap();
    assert!(next_pending_task(&dir).unwrap().is_none());
    assert!(all_tasks_done(&dir).unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_plan_and_the_run_are_written_apart() {
    let dir = tmp_dir("apart");
    seed_backlog(
        &dir,
        &[
            (planned("T-1", "a", &[]), TaskStatus::Done),
            (planned("T-2", "b", &[]), TaskStatus::Pending),
        ],
    )
    .unwrap();
    let plan = fs::read_to_string(dir.join("backlog.toml")).unwrap();
    assert!(!plan.contains("status"), "{plan}");
    let run = fs::read_to_string(dir.join("run.json")).unwrap();
    assert!(run.contains("T-1") && !run.contains("T-2"), "{run}");
    assert!(
        remove_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1"
        )
        .is_err()
    );
    remove_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "T-2",
    )
    .unwrap();
    let tasks = load_backlog(&dir).unwrap();
    assert_eq!(tasks.len(), 2, "supersession retains the plan entry");
    assert_eq!(tasks[0].status(), TaskStatus::Done);
    assert_eq!(tasks[1].status(), TaskStatus::Superseded);
    let run = fs::read_to_string(dir.join("run.json")).unwrap();
    assert!(run.contains("superseded"), "{run}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn plan_cannot_mutate_active_exec_work_and_supersession_retains_ids() {
    struct ResetLane;
    impl Drop for ResetLane {
        fn drop(&mut self) {
            crate::infra::harness::lane::set_current_for_test(
                crate::infra::harness::lane::Lane::Design,
            );
        }
    }

    let dir = tmp_dir("active-mutation");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("active", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("pending", &["OBJ-2"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("active task", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-2",
        covering("pending task", &["OBJ-2"], &[]),
    )
    .unwrap();
    run::start_deliverable(&dir, "D-1", "base").unwrap();

    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
    let _reset = ResetLane;
    let change = super::DeliverableChange {
        title: Some("changed by I-2".into()),
        ..Default::default()
    };
    assert!(
        update_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            change
        )
        .is_err()
    );
    assert!(
        update_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
            super::TaskChange {
                covers: Some(vec!["OBJ-2".into()]),
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("late", &["OBJ-1"], &[])
        )
        .is_err()
    );
    assert!(
        remove_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1"
        )
        .is_err()
    );
    assert!(
        remove_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1"
        )
        .is_err()
    );
    assert_eq!(load_deliverables(&dir).unwrap()[0].title, "active");

    remove_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-2",
    )
    .unwrap();
    remove_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "T-2",
    )
    .unwrap();
    remove_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-2",
    )
    .unwrap();
    assert_eq!(
        run::deliverable_run(&dir, "D-2").unwrap().status,
        run::DeliverableStatus::Superseded
    );
    assert_eq!(
        load_backlog(&dir).unwrap()[1].status(),
        TaskStatus::Superseded
    );
    assert_eq!(
        run::deliverable_run(&dir, "D-2")
            .unwrap()
            .history
            .iter()
            .filter(|event| event.as_str() == "superseded")
            .count(),
        1
    );
    assert!(validate_dispatch_task(&dir, "T-2").is_err());
    assert_eq!(load_deliverables(&dir).unwrap().len(), 2);

    let deliverable_runs = run::load_deliverable_runs(&dir).unwrap();
    let task_runs = run::load_runs(&dir).unwrap();
    let objectives = vec!["OBJ-1".to_string(), "OBJ-2".to_string()];
    let errors = super::check_plan_with_status(
        &load_deliverables(&dir).unwrap(),
        &objectives,
        &deliverable_runs,
        &task_runs,
    );
    assert!(
        errors.iter().any(|error| error.contains("OBJ-2")),
        "{errors:?}"
    );

    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("replacement", &["OBJ-2"], &[]),
    )
    .unwrap();
    assert_eq!(
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-3",
            covering("replacement task", &["OBJ-2"], &[])
        )
        .unwrap(),
        "T-3",
        "failed mutations and supersession never reuse or burn IDs"
    );
    run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
    run::start_review(&dir, "D-1").unwrap();
    run::approve_deliverable(&dir, "D-1").unwrap();
    assert!(next_deliverable(&dir).unwrap().is_none(), "D-3 is drafting");
    release_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-3",
        &crate::infra::harness::runtime::build::is_running,
    )
    .unwrap();
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-3");

    let deliverable_runs = run::load_deliverable_runs(&dir).unwrap();
    let task_runs = run::load_runs(&dir).unwrap();
    let errors = super::check_plan_with_status(
        &load_deliverables(&dir).unwrap(),
        &objectives,
        &deliverable_runs,
        &task_runs,
    );
    assert!(errors.is_empty(), "{errors:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn drafting_deliverables_wait_for_release_then_start_while_plan_continues() {
    struct ResetLanes;
    impl Drop for ResetLanes {
        fn drop(&mut self) {
            crate::infra::harness::lane::set_current_for_test(
                crate::infra::harness::lane::Lane::Design,
            );
            crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
        }
    }

    let dir = tmp_dir("early-release");
    crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::specs::add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::increments::lock(&dir).unwrap();
    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
    crate::infra::harness::runtime::plan::set_active_increment_for_test(Some("I-1".into()));
    let _reset = ResetLanes;

    // D-1 starts in Drafting and cannot be released until it has a covering task.
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    assert_eq!(
        run::deliverable_run(&dir, "D-1").unwrap().status,
        run::DeliverableStatus::Drafting
    );
    assert!(next_deliverable(&dir).unwrap().is_none());
    assert!(has_pending_plan_deliverables(&dir).unwrap());
    assert!(
        release_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            &crate::infra::harness::runtime::build::is_running
        )
        .is_err()
    );

    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("task one", &["OBJ-1"], &[]),
    )
    .unwrap();
    release_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        &crate::infra::harness::runtime::build::is_running,
    )
    .unwrap();
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");

    // D-2 is still drafting while Build starts D-1.
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("second", &["OBJ-2"], &[]),
    )
    .unwrap();
    assert!(has_pending_plan_deliverables(&dir).unwrap());
    run::start_deliverable(&dir, "D-1", "base").unwrap();
    assert!(
        update_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            super::DeliverableChange {
                title: Some("frozen".into()),
                ..Default::default()
            }
        )
        .is_err()
    );

    run::build_and_approve(&dir, "D-1").unwrap();
    // D-1 finished while D-2 is still drafting: Build must wait, not run D-2.
    assert!(next_deliverable(&dir).unwrap().is_none());
    assert!(!all_deliverables_finished(&dir).unwrap());
    assert!(has_pending_plan_deliverables(&dir).unwrap());

    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-2",
        covering("task two", &["OBJ-2"], &[]),
    )
    .unwrap();
    release_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-2",
        &crate::infra::harness::runtime::build::is_running,
    )
    .unwrap();
    assert!(!has_pending_plan_deliverables(&dir).unwrap());
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-2");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn replanning_or_editing_a_released_deliverable_in_plan_returns_it_to_drafting() {
    struct ResetLanes;
    impl Drop for ResetLanes {
        fn drop(&mut self) {
            crate::infra::harness::lane::set_current_for_test(
                crate::infra::harness::lane::Lane::Design,
            );
            crate::infra::harness::runtime::plan::set_active_increment_for_test(None);
        }
    }

    let dir = tmp_dir("replan-drafting");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("original", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("t1", &["OBJ-1"], &[]),
    )
    .unwrap();
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");

    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
    let _reset = ResetLanes;
    update_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        super::DeliverableChange {
            title: Some("updated".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        run::deliverable_run(&dir, "D-1").unwrap().status,
        run::DeliverableStatus::Drafting
    );
    assert!(next_deliverable(&dir).unwrap().is_none());

    release_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        &crate::infra::harness::runtime::build::is_running,
    )
    .unwrap();
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn superseded_dependencies_never_satisfy_dependents() {
    let dir = tmp_dir("superseded-dependency");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("first task", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("dependent", &["OBJ-1"], &["T-1"]),
    )
    .unwrap();
    remove_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "T-1",
    )
    .unwrap();

    assert!(next_pending_task(&dir).unwrap().is_none());
    assert!(validate_dispatch_task(&dir, "T-2").is_err());
    let err = add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("another dependent", &["OBJ-1"], &["T-1"]),
    )
    .unwrap_err();
    assert!(err.to_string().contains("superseded"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

fn deliverable(title: &str, covers: &[&str], depends_on: &[&str]) -> Deliverable {
    Deliverable {
        title: title.into(),
        covers: covers.iter().map(|v| v.to_string()).collect(),
        depends_on: depends_on.iter().map(|v| v.to_string()).collect(),
        acceptance: "cargo test".into(),
        ..Default::default()
    }
}

fn covering(title: &str, covers: &[&str], depends_on: &[&str]) -> PlannedTask {
    PlannedTask {
        oracle: "true".into(),
        covers: covers.iter().map(|v| v.to_string()).collect(),
        ..planned("", title, depends_on)
    }
}

#[test]
fn a_deliverable_is_built_after_those_it_depends_on() {
    let dir = tmp_dir("order");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("second", &["OBJ-2"], &["D-1"]),
    )
    .unwrap();
    assert_eq!(
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-2",
            covering("b", &["OBJ-2"], &[])
        )
        .unwrap(),
        "T-1"
    );
    assert_eq!(
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("a", &["OBJ-1"], &[])
        )
        .unwrap(),
        "T-2"
    );
    let crossing = add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-2",
        covering("c", &["OBJ-2"], &["T-2"]),
    );
    assert!(crossing.unwrap_err().to_string().contains("own"));
    assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-2");
    let err = validate_dispatch_task(&dir, "T-1").unwrap_err();
    assert!(err.to_string().contains("D-1"), "{err}");
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
    run::start_deliverable(&dir, "D-1", "base").unwrap();
    mark_task_done(&dir, "T-2").unwrap();
    // Its tasks are closed, but its acceptance has not passed yet.
    assert!(next_pending_task(&dir).unwrap().is_none());
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
    assert!(
        remove_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1"
        )
        .is_err()
    );
    run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-1");
    run::start_review(&dir, "D-1").unwrap();
    assert!(
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("late", &["OBJ-1"], &[])
        )
        .is_err()
    );
    assert_eq!(
        run::reopen_deliverable(&dir, "D-1", &["OBJ-1: wrong".into()]).unwrap(),
        1
    );
    assert_eq!(
        add_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1",
            covering("fix", &["OBJ-1"], &[])
        )
        .unwrap(),
        "T-3"
    );
    mark_task_done(&dir, "T-3").unwrap();
    run::finish_deliverable(&dir, "D-1", false, "head").unwrap();
    run::start_review(&dir, "D-1").unwrap();
    run::approve_deliverable(&dir, "D-1").unwrap();
    assert_eq!(next_deliverable(&dir).unwrap().unwrap().id, "D-2");
    assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-1");
    let tasks = load_backlog(&dir).unwrap();
    assert_eq!(tasks[0].deliverable, "D-1");
    assert!(!all_deliverables_finished(&dir).unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_deliverable_goes_only_while_nothing_of_it_is_done_or_needed() {
    let dir = tmp_dir("remove");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("second", &["OBJ-2"], &["D-1"]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("a", &["OBJ-1"], &[]),
    )
    .unwrap();
    mark_task_done(&dir, "T-1").unwrap();
    remove_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-2",
    )
    .unwrap();
    assert!(
        remove_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "D-1"
        )
        .unwrap_err()
        .to_string()
        .contains("done")
    );
    let retained = load_deliverables(&dir).unwrap();
    assert_eq!(retained.len(), 2, "supersession retains the deliverable");
    assert_eq!(
        run::deliverable_run(&dir, "D-2").unwrap().status,
        run::DeliverableStatus::Superseded
    );
    let missing = Deliverable {
        acceptance: " ".into(),
        ..deliverable("third", &["OBJ-3"], &[])
    };
    assert!(
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            missing
        )
        .is_err()
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_plan_is_locked_only_when_complete() {
    let objectives = [
        "OBJ-1".to_string(),
        "OBJ-2".to_string(),
        "OBJ-3".to_string(),
    ];
    let mut first = deliverable("first", &["OBJ-1", "OBJ-2"], &["D-2"]);
    first.id = "D-1".into();
    first.tasks = vec![PlannedTask {
        id: "T-1".into(),
        ..covering("a", &["OBJ-1", "OBJ-9"], &["T-7"])
    }];
    let mut second = deliverable("second", &["OBJ-3"], &["D-1"]);
    second.id = "D-2".into();
    second.acceptance = String::new();
    let errors = check_plan(&[first.clone(), second.clone()], &objectives);
    for expected in [
        "D-2 has no task",
        "D-2 has no `acceptance` command",
        "T-1 depends on `T-7`, which is not a task of D-1",
        "T-1 covers OBJ-9, which D-1 does not",
        "no task of D-1 covers OBJ-2",
        "the deliverables depend on each other: D-1 -> D-2 -> D-1",
    ] {
        assert!(
            errors.iter().any(|v| v == expected),
            "{expected}: {errors:#?}"
        );
    }
    first.depends_on.clear();
    first.covers = vec!["OBJ-1".into()];
    first.tasks[0] = PlannedTask {
        id: "T-1".into(),
        oracle: String::new(),
        ..covering("a", &["OBJ-1"], &[])
    };
    let errors = check_plan(&[first.clone()], &objectives);
    assert_eq!(
        errors,
        [
            "T-1 has no `oracle` command",
            "no deliverable covers OBJ-2",
            "no deliverable covers OBJ-3",
        ]
    );
    first.tasks[0].oracle = "true".into();
    assert!(check_plan(&[first], &objectives[..1]).is_empty());
    assert!(!check_plan(&[], &[]).is_empty());
}

#[test]
fn a_deliverable_says_the_type_and_scope_of_its_commit() {
    use super::{DeliverableChange, update_deliverable};
    let dir = tmp_dir("commit-type");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    let typed = Deliverable {
        commit_type: "refactor".into(),
        scope: " cart ".into(),
        ..deliverable("second", &["OBJ-2"], &[])
    };
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        typed,
    )
    .unwrap();
    let wrong = Deliverable {
        commit_type: "feature".into(),
        ..deliverable("third", &["OBJ-3"], &[])
    };
    assert!(
        add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            wrong
        )
        .is_err()
    );
    let change = DeliverableChange {
        commit_type: Some("fix".into()),
        ..Default::default()
    };
    update_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        change,
    )
    .unwrap();
    let deliverables = load_deliverables(&dir).unwrap();
    assert_eq!(deliverables[0].commit_type, "fix");
    assert_eq!(
        (
            deliverables[1].commit_type.as_str(),
            deliverables[1].scope.as_str()
        ),
        ("refactor", "cart")
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_backlog_reads_well_in_an_editor() {
    let dir = tmp_dir("spaced");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("second", &["OBJ-2"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("a", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("b", &["OBJ-1"], &[]),
    )
    .unwrap();
    let text = fs::read_to_string(dir.join("backlog.toml")).unwrap();
    let tables: Vec<_> = text.lines().filter(|v| v.starts_with('[')).collect();
    assert_eq!(tables, ["[D-1]", "[D-1.T-1]", "[D-1.T-2]", "[D-2]"]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn release_deliverable_rejects_unknown_id_and_try_start_skips_reclaimed_work() {
    let dir = tmp_dir("unknown-release");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    let err = release_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-999",
        &crate::infra::harness::runtime::build::is_running,
    )
    .unwrap_err();
    assert!(err.to_string().contains("D-999"), "{err}");
    let run_err = run::release_deliverable(&dir, "D-999").unwrap_err();
    assert!(run_err.to_string().contains("D-999"), "{run_err}");

    run::set_deliverable_drafting(&dir, "D-1").unwrap();
    assert!(!run::try_start_deliverable(&dir, "D-1", "base").unwrap());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn update_task_supports_title_description_and_skips_noop_drafting() {
    struct ResetLane;
    impl Drop for ResetLane {
        fn drop(&mut self) {
            crate::infra::harness::lane::set_current_for_test(
                crate::infra::harness::lane::Lane::Design,
            );
        }
    }

    let dir = tmp_dir("update-task-noop");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("initial title", &["OBJ-1"], &[]),
    )
    .unwrap();
    assert_eq!(
        run::deliverable_run(&dir, "D-1").unwrap().status,
        run::DeliverableStatus::Planned
    );

    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
    let _reset = ResetLane;

    // No-op update must not return a planned deliverable to drafting.
    let changed = update_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "T-1",
        super::TaskChange {
            title: Some("initial title".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(changed.is_empty(), "{changed:?}");
    assert_eq!(
        run::deliverable_run(&dir, "D-1").unwrap().status,
        run::DeliverableStatus::Planned
    );

    // Effective title + description change updates only those fields and moves to drafting.
    let changed = update_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "T-1",
        super::TaskChange {
            title: Some("new title".into()),
            description: Some("line one\n\nline two".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(changed, vec!["title", "description"]);
    let task = super::read_task(&dir, "T-1").unwrap();
    assert_eq!(task.title, "new title");
    assert_eq!(task.description, "line one\n\nline two");
    assert_eq!(
        run::deliverable_run(&dir, "D-1").unwrap().status,
        run::DeliverableStatus::Drafting
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn update_task_freezes_closed_and_started_task_fields() {
    let dir = tmp_dir("update-task-frozen");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("task one", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("task two", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("task three", &["OBJ-1"], &[]),
    )
    .unwrap();

    // Started task (has an outline): update_task rejects every change.
    run::save_outline(
        &dir,
        "T-1",
        crate::infra::harness::board::run::Outline {
            files: vec!["src/lib.rs".into()],
            body: "plan".into(),
            handoff: vec![],
            already_done: false,
            commit: "abc".into(),
            scope_commit: String::new(),
            blobs: Default::default(),
        },
    )
    .unwrap();
    for change in [
        super::TaskChange {
            title: Some("renamed".into()),
            ..Default::default()
        },
        super::TaskChange {
            description: Some("rewritten".into()),
            ..Default::default()
        },
        super::TaskChange {
            depends_on: Some(vec!["T-2".into()]),
            ..Default::default()
        },
        super::TaskChange {
            covers: Some(vec![]),
            ..Default::default()
        },
        super::TaskChange {
            oracle: Some("cargo test fixed".into()),
            ..Default::default()
        },
        super::TaskChange {
            notes: Some("keep edge case".into()),
            ..Default::default()
        },
    ] {
        let err = update_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
            change,
        )
        .unwrap_err();
        assert!(err.to_string().contains("already started"), "{err}");
    }
    // Explicit user oracle recovery still works on a pending started task.
    assert!(
        super::change_success_command(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
            "   "
        )
        .is_err()
    );
    assert!(
        super::change_success_command(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
            "cargo test fixed"
        )
        .unwrap()
    );
    assert!(
        !super::change_success_command(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "T-1",
            "cargo test fixed"
        )
        .unwrap()
    );
    assert_eq!(
        super::read_task(&dir, "T-1").unwrap().oracle,
        "cargo test fixed"
    );

    // Closed tasks (done / accepted / superseded) cannot be updated at all.
    run::set_status(&dir, "T-1", TaskStatus::Done).unwrap();
    run::set_status(&dir, "T-2", TaskStatus::Accepted).unwrap();
    run::supersede_task(&dir, "T-3").unwrap();
    for id in ["T-1", "T-2", "T-3"] {
        let err = update_task(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            id,
            super::TaskChange {
                oracle: Some("true".into()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("only a pending task"),
            "{id}: {err}"
        );
        assert!(
            super::change_success_command(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                id,
                "true"
            )
            .is_err()
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn update_task_rejects_empty_title_and_keeps_unchanged_superseded_dep_noop() {
    let dir = tmp_dir("update-task-edge");
    add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable("first", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("prereq", &["OBJ-1"], &[]),
    )
    .unwrap();
    add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        covering("dependent", &["OBJ-1"], &["T-1"]),
    )
    .unwrap();

    let err = update_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "T-2",
        super::TaskChange {
            title: Some("   ".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("cannot be empty"), "{err}");

    run::supersede_task(&dir, "T-1").unwrap();
    let changed = update_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "T-2",
        super::TaskChange {
            depends_on: Some(vec!["T-1".into()]),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(changed.is_empty(), "{changed:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn deliverable_rejects_test_commit_type() {
    let dir = tmp_dir("deliverable-rejects-test-type");
    let actor = crate::infra::harness::runtime::actor::capture();
    let test_deliverable = Deliverable {
        commit_type: "test".into(),
        ..deliverable("regression suite", &["OBJ-1"], &[])
    };
    let err = add_deliverable(&actor, &dir, test_deliverable)
        .unwrap_err()
        .to_string();
    assert!(err.contains("cannot be `test`"), "{err}");

    add_deliverable(&actor, &dir, deliverable("real feature", &["OBJ-1"], &[])).unwrap();
    let err = update_deliverable(
        &actor,
        &dir,
        "D-1",
        super::DeliverableChange {
            commit_type: Some("test".into()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("cannot be `test`"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn task_covers_checks_empty_limit_and_deliverable_scope() {
    let dir = tmp_dir("task-covers-checks");
    let actor = crate::infra::harness::runtime::actor::capture();
    let d = deliverable(
        "feature",
        &["OBJ-1", "OBJ-2", "OBJ-3", "OBJ-4", "OBJ-5", "OBJ-6"],
        &[],
    );
    add_deliverable(&actor, &dir, d.clone()).unwrap();

    let empty = PlannedTask {
        oracle: "true".into(),
        ..planned("", "missing covers", &[])
    };
    let err = add_task(&actor, &dir, "D-1", empty)
        .unwrap_err()
        .to_string();
    assert!(err.contains("covers no objective"), "{err}");

    let six = ["OBJ-1", "OBJ-2", "OBJ-3", "OBJ-4", "OBJ-5", "OBJ-6"];
    let err = add_task(&actor, &dir, "D-1", covering("too broad", &six, &[]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("code.limits.max_covers_per_task"), "{err}");
    assert!(err.contains("covers 6 objectives"), "{err}");

    let err = add_task(&actor, &dir, "D-1", covering("foreign", &["OBJ-99"], &[]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("OBJ-99"), "{err}");

    // Rejected calls never allocate a task ID.
    let id = add_task(&actor, &dir, "D-1", covering("valid", &["OBJ-1"], &[])).unwrap();
    assert_eq!(id, "T-1");

    let err = update_task(
        &actor,
        &dir,
        "T-1",
        super::TaskChange {
            covers: Some(Vec::new()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("covers no objective"), "{err}");

    let err = update_task(
        &actor,
        &dir,
        "T-1",
        super::TaskChange {
            covers: Some(six.iter().map(|s| (*s).to_string()).collect()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("code.limits.max_covers_per_task"), "{err}");

    let err = update_task(
        &actor,
        &dir,
        "T-1",
        super::TaskChange {
            covers: Some(vec!["OBJ-99".into()]),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("OBJ-99"), "{err}");

    let d_check = Deliverable {
        id: "D-1".into(),
        ..d
    };
    let custom = super::checks::check_task_covers(
        &d_check,
        &["OBJ-1".into(), "OBJ-2".into(), "OBJ-3".into()],
        2,
        "T-1",
    );
    assert_eq!(custom.len(), 1, "{custom:?}");
    assert!(custom[0].contains("(2)"), "{custom:?}");

    let dupes = super::checks::check_task_covers(
        &d_check,
        &["OBJ-1".into(), "OBJ-1".into(), "OBJ-2".into()],
        2,
        "T-1",
    );
    assert!(dupes.is_empty(), "{dupes:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn task_oracle_must_be_non_empty() {
    let dir = tmp_dir("task-oracle-required");
    let actor = crate::infra::harness::runtime::actor::capture();
    add_deliverable(&actor, &dir, deliverable("feature", &["OBJ-1"], &[])).unwrap();

    let no_oracle = PlannedTask {
        oracle: "   ".into(),
        ..covering("missing oracle", &["OBJ-1"], &[])
    };
    let err = add_task(&actor, &dir, "D-1", no_oracle)
        .unwrap_err()
        .to_string();
    assert!(err.contains("non-empty `oracle`"), "{err}");

    let id = add_task(&actor, &dir, "D-1", covering("valid", &["OBJ-1"], &[])).unwrap();
    assert_eq!(id, "T-1");

    let err = update_task(
        &actor,
        &dir,
        "T-1",
        super::TaskChange {
            oracle: Some("   ".into()),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("`oracle` cannot be empty"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn release_deliverable_rechecks_already_planned_deliverable() {
    let dir = tmp_dir("release-planned-recheck");
    let actor = crate::infra::harness::runtime::actor::capture();
    add_deliverable(&actor, &dir, deliverable("feature", &["OBJ-1"], &[])).unwrap();
    add_task(&actor, &dir, "D-1", covering("task one", &["OBJ-1"], &[])).unwrap();
    release_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        &|| false,
    )
    .unwrap();

    let mut deliverables = super::store::load_deliverables(&dir).unwrap();
    deliverables[0].tasks[0].covers.clear();
    super::store::save_deliverables(&dir, &deliverables).unwrap();

    let err = release_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "D-1",
        &|| false,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("T-1 covers no objective"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_tasks_ahead_follow_the_order_of_the_build() {
    use super::{Deliverable, PlannedTask, save_deliverables, tasks_ahead};

    let dir = std::env::temp_dir().join(format!("penpen-tasks-ahead-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let task = |id: &str, needs: &[&str]| PlannedTask {
        id: id.into(),
        title: id.into(),
        depends_on: needs.iter().map(|v| v.to_string()).collect(),
        ..Default::default()
    };
    let deliverable = |id: &str, needs: &[&str], tasks| Deliverable {
        id: id.into(),
        title: id.into(),
        depends_on: needs.iter().map(|v| v.to_string()).collect(),
        tasks,
        ..Default::default()
    };
    let planned = [
        deliverable(
            "D-1",
            &[],
            // T-2 waits for T-3, which waits for the one that is built.
            vec![
                task("T-1", &[]),
                task("T-2", &["T-3"]),
                task("T-3", &["T-1"]),
            ],
        ),
        deliverable("D-2", &["D-1"], vec![task("T-4", &[])]),
    ];
    save_deliverables(&dir, &planned).unwrap();
    let ahead = |current: &str, count, crosses| -> Vec<String> {
        let tasks = tasks_ahead(&dir, current, count, crosses).unwrap();
        tasks.into_iter().map(|v| v.id.clone()).collect()
    };
    assert_eq!(ahead("T-1", 1, true), ["T-3"]);
    assert_eq!(ahead("T-1", 9, true), ["T-3", "T-2", "T-4"]);
    assert_eq!(ahead("T-1", 9, false), ["T-3", "T-2"]);
    // T-1 and T-2 come back before the next deliverable.
    assert_eq!(ahead("T-3", 1, true), ["T-1"]);
    assert!(ahead("T-4", 9, false).is_empty() && ahead("T-9", 9, true).is_empty());

    // Those that only check the code come along, without taking the place of one to trace.
    let check = |id: &str| PlannedTask {
        validation_only: true,
        ..task(id, &[])
    };
    let planned = [
        deliverable(
            "D-1",
            &[],
            vec![task("T-1", &[]), check("T-2"), check("T-3")],
        ),
        deliverable("D-2", &["D-1"], vec![task("T-4", &[]), task("T-5", &[])]),
    ];
    save_deliverables(&dir, &planned).unwrap();
    let ahead = |count, crosses| -> Vec<String> {
        let tasks = tasks_ahead(&dir, "T-1", count, crosses).unwrap();
        tasks.iter().map(|v| v.id.clone()).collect()
    };
    assert_eq!(ahead(1, true), ["T-2", "T-3", "T-4"]);
    assert_eq!(ahead(1, false), ["T-2", "T-3"]);
    assert!(ahead(0, true).is_empty());
    let _ = fs::remove_dir_all(&dir);
}

fn seed_story_fixture(tag: &str) -> (PathBuf, crate::infra::harness::lane::Actor) {
    use crate::infra::harness::board::specs::add_spec;
    use crate::infra::harness::board::stories::add_story;
    let dir = tmp_dir(tag);
    let actor = crate::infra::harness::runtime::actor::capture();
    add_spec(&dir, "One", "g", "w", "t", &[], &[]).unwrap();
    add_spec(&dir, "Two", "g", "w", "t", &[], &[]).unwrap();
    add_spec(&dir, "Three", "g", "w", "t", &[], &[]).unwrap();
    add_story(
        &dir,
        "Auth",
        "Login and logout",
        &["OBJ-1".into(), "OBJ-2".into()],
    )
    .unwrap();
    add_story(&dir, "Billing", "Invoices", &["OBJ-3".into()]).unwrap();
    (dir, actor)
}

#[test]
fn add_deliverable_enforces_story_lock() {
    let (dir, actor) = seed_story_fixture("story-lock-add");

    let err = add_deliverable(&actor, &dir, deliverable("auth", &["OBJ-1", "OBJ-2"], &[]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("`story` is required"), "{err}");

    let err = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            story: "US-99".into(),
            ..deliverable("auth", &["OBJ-1", "OBJ-2"], &[])
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Unknown user story `US-99`"), "{err}");

    let err = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            story: "US-1".into(),
            ..deliverable("auth", &["OBJ-1"], &[])
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("missing: OBJ-2"), "{err}");

    let err = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            story: "US-1".into(),
            ..deliverable("auth", &["OBJ-1", "OBJ-2", "OBJ-3"], &[])
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("outside `US-1`: OBJ-3"), "{err}");

    add_deliverable(
        &actor,
        &dir,
        Deliverable {
            story: "US-1".into(),
            ..deliverable("auth", &["OBJ-1", "OBJ-2"], &[])
        },
    )
    .unwrap();
    let err = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            story: "US-1".into(),
            ..deliverable("auth duplicate", &["OBJ-1", "OBJ-2"], &[])
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("already linked to deliverable `D-1`"), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pure_removal_and_followup_exemptions() {
    let (dir, actor) = seed_story_fixture("story-lock-exemptions");

    // Pure removal of an active story objective is rejected.
    let err = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            title: "bad removal".into(),
            removes: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("`story` is required"), "{err}");

    // Pure removal of a deleted objective and harness review follow-ups may omit `story`.
    add_deliverable(
        &actor,
        &dir,
        Deliverable {
            title: "remove legacy".into(),
            removes: vec!["OBJ-9".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let followup_id = super::add_followup_deliverable(
        &actor,
        &dir,
        Deliverable {
            title: "fix review defect".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            commit_type: "fix".into(),
            ..Default::default()
        },
        String::new(),
    )
    .unwrap();
    let saved_followup = super::store::load_deliverables(&dir)
        .unwrap()
        .into_iter()
        .find(|d| d.id == followup_id)
        .unwrap();
    assert!(saved_followup.followup);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn story_validation_ignores_transient_defects_and_requires_active_snapshot() {
    use crate::infra::harness::board::run::DeliverableStatus;
    use std::collections::BTreeMap;

    let (dir, actor) = seed_story_fixture("story-lock-defects");
    let stories = crate::infra::harness::board::stories::load_stories(&dir)
        .unwrap()
        .stories;
    let deliverables = vec![
        // Ordinary deliverable with defects must still be validated.
        Deliverable {
            id: "D-1".into(),
            covers: vec!["OBJ-1".into(), "OBJ-2".into()],
            ..Default::default()
        },
        // Explicit follow-up remains exempt even when defects are empty.
        Deliverable {
            id: "D-2".into(),
            followup: true,
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
    ];
    let mut runs = BTreeMap::new();
    runs.insert(
        "D-1".into(),
        run::DeliverableRun {
            status: DeliverableStatus::Planned,
            defects: vec!["reopened".into()],
            ..Default::default()
        },
    );
    let errors = super::check_stories_plan(&deliverables, &stories, &runs, None, None);
    assert!(errors.iter().any(|e| e.contains("D-1 has no `story`")));
    assert!(!errors.iter().any(|e| e.contains("D-2")));

    // Missing snapshot for an active planning increment must error.
    let planning_actor = crate::infra::harness::lane::Actor {
        planning: Some("I-7".into()),
        ..actor
    };
    let err = crate::infra::harness::board::increments::stories_for(&planning_actor, &dir, "I-7")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Approved stories snapshot is missing for `I-7`"),
        "{err}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn update_and_release_enforce_story_lock() {
    let (dir, actor) = seed_story_fixture("story-lock-update");
    let d1 = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            story: "US-1".into(),
            ..deliverable("auth", &["OBJ-1", "OBJ-2"], &[])
        },
    )
    .unwrap();
    let d2 = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            story: "US-2".into(),
            ..deliverable("billing", &["OBJ-3"], &[])
        },
    )
    .unwrap();

    // Invalid update rejected and leaves deliverable untouched.
    let err = update_deliverable(
        &actor,
        &dir,
        &d1,
        super::DeliverableChange {
            covers: Some(vec!["OBJ-1".into()]),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("missing: OBJ-2"), "{err}");
    let kept = super::store::load_deliverables(&dir)
        .unwrap()
        .into_iter()
        .find(|d| d.id == d1)
        .unwrap();
    assert_eq!(kept.covers, vec!["OBJ-1", "OBJ-2"]);

    let err = update_deliverable(
        &actor,
        &dir,
        &d2,
        super::DeliverableChange {
            story: Some("US-1".into()),
            covers: Some(vec!["OBJ-1".into(), "OBJ-2".into()]),
            ..Default::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("already linked to deliverable `D-1`"), "{err}");

    // Superseding frees the story for a replacement deliverable.
    remove_deliverable(&actor, &dir, &d2).unwrap();
    let d2_new = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            story: "US-2".into(),
            ..deliverable("billing v2", &["OBJ-3"], &[])
        },
    )
    .unwrap();
    add_task(
        &actor,
        &dir,
        &d2_new,
        covering("billing task", &["OBJ-3"], &[]),
    )
    .unwrap();

    let mut deliverables = super::store::load_deliverables(&dir).unwrap();
    deliverables
        .iter_mut()
        .find(|d| d.id == d2_new)
        .unwrap()
        .story
        .clear();
    super::store::save_deliverables(&dir, &deliverables).unwrap();
    let err = release_deliverable(&actor, &dir, &d2_new, &|| false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("`story` is required"), "{err}");

    deliverables
        .iter_mut()
        .find(|d| d.id == d2_new)
        .unwrap()
        .story = "US-2".into();
    super::store::save_deliverables(&dir, &deliverables).unwrap();
    release_deliverable(&actor, &dir, &d2_new, &|| false).unwrap();

    let stories = crate::infra::harness::board::stories::load_stories(&dir)
        .unwrap()
        .stories;
    let runs = run::load_deliverable_runs(&dir).unwrap();
    let errors = super::check_stories_plan(&deliverables, &stories, &runs, None, None);
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn check_stories_plan_allows_partial_update_of_frozen_story_in_next_increment() {
    use crate::infra::harness::board::increments::Increment;
    use crate::infra::harness::board::run::DeliverableStatus;
    use crate::infra::harness::board::stories::UserStory;
    use std::collections::BTreeMap;

    let stories = vec![
        UserStory {
            id: "US-1".into(),
            title: "Auth".into(),
            summary: String::new(),
            objectives: vec!["OBJ-1".into(), "OBJ-2".into()],
        },
        UserStory {
            id: "US-2".into(),
            title: "Billing".into(),
            summary: String::new(),
            objectives: vec!["OBJ-3".into()],
        },
    ];
    let deliverables = vec![
        Deliverable {
            id: "D-1".into(),
            increment: "I-1".into(),
            story: "US-1".into(),
            covers: vec!["OBJ-1".into(), "OBJ-2".into()],
            ..Default::default()
        },
        Deliverable {
            id: "D-2".into(),
            increment: "I-1".into(),
            story: "US-2".into(),
            covers: vec!["OBJ-3".into()],
            ..Default::default()
        },
        Deliverable {
            id: "D-3".into(),
            increment: "I-2".into(),
            story: "US-1".into(),
            covers: vec!["OBJ-2".into()],
            ..Default::default()
        },
    ];
    let mut runs = BTreeMap::new();
    runs.insert(
        "D-1".into(),
        run::DeliverableRun {
            status: DeliverableStatus::Built,
            ..Default::default()
        },
    );
    runs.insert(
        "D-2".into(),
        run::DeliverableRun {
            status: DeliverableStatus::Built,
            ..Default::default()
        },
    );
    runs.insert(
        "D-3".into(),
        run::DeliverableRun {
            status: DeliverableStatus::Planned,
            ..Default::default()
        },
    );
    let inc = Increment {
        id: "I-2".into(),
        previous: "I-1".into(),
        changed: vec!["OBJ-2".into()],
        ..Default::default()
    };
    let errors = super::check_stories_plan(&deliverables, &stories, &runs, Some("I-2"), Some(&inc));
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");

    // Without D-3, I-2 must fail because US-1 has changed objective OBJ-2.
    let missing_update = &deliverables[..2];
    let errors =
        super::check_stories_plan(missing_update, &stories, &runs, Some("I-2"), Some(&inc));
    assert!(
        errors
            .iter()
            .any(|e| e.contains("user story `US-1` has no deliverable")),
        "{errors:?}"
    );
}

#[test]
fn check_stories_plan_skips_legacy_frozen_deliverables_and_catches_duplicates() {
    use crate::infra::harness::board::increments::Increment;
    use crate::infra::harness::board::run::DeliverableStatus;
    use crate::infra::harness::board::stories::UserStory;
    use std::collections::BTreeMap;

    let stories = vec![UserStory {
        id: "US-1".into(),
        title: "Auth".into(),
        summary: String::new(),
        objectives: vec!["OBJ-1".into()],
    }];
    let deliverables = vec![
        // Legacy frozen deliverable from I-1 with empty story is ignored when planning I-2.
        Deliverable {
            id: "D-1".into(),
            increment: "I-1".into(),
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
        // Two deliverables claiming US-1 in I-2 must fail.
        Deliverable {
            id: "D-2".into(),
            increment: "I-2".into(),
            story: "US-1".into(),
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
        Deliverable {
            id: "D-3".into(),
            increment: "I-2".into(),
            story: "US-1".into(),
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
    ];
    let mut runs = BTreeMap::new();
    runs.insert(
        "D-1".into(),
        run::DeliverableRun {
            status: DeliverableStatus::Built,
            ..Default::default()
        },
    );
    let inc = Increment {
        id: "I-2".into(),
        previous: "I-1".into(),
        changed: vec!["OBJ-1".into()],
        ..Default::default()
    };
    let errors = super::check_stories_plan(&deliverables, &stories, &runs, Some("I-2"), Some(&inc));
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("both D-2 and D-3"), "{errors:?}");
}
