use super::args::is_blackboard_tool;
use super::dispatch::{
    eval_blackboard_tool_in, eval_blackboard_tool_in_with_role, eval_versioned_in, version_read_by,
};
use super::explorations::{
    MAX_REFERENCED_EXPLORATIONS_BYTES, describe_deliverable_explorations,
    read_explorations_for_reply, snapshot_explorations,
};
use crate::infra::harness::board::state::read_state_file;
use crate::infra::harness::board::transitions::write_blackboard_file;
use serde_json::json;
use std::env;
use std::fs::{self, read_to_string};
use std::path::PathBuf;

fn temp_harness_dir(tag: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "penpen-bb-{tag}-{}-{}",
        std::process::id(),
        crate::base::timestamp()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn read_on_missing_file_returns_not_created_yet_status() {
    let dir = temp_harness_dir("read-missing");
    let out = eval_blackboard_tool_in(&dir, "read_audit", &json!({})).unwrap();
    assert_eq!(out["file"], "audit.md");
    assert_eq!(out["status"], "not_created_yet");
    assert!(
        out["phase"].as_str().unwrap().contains("Phase 2"),
        "out: {out}"
    );
    let note = out["note"].as_str().unwrap();
    assert!(note.contains("has not been created yet"), "note: {note}");
    assert!(note.contains("Do not block on it"), "note: {note}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_exploration_with_name_and_rejects_bad_names() {
    let dir = temp_harness_dir("write-exploration-name");
    let out = eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "x\n", "name": "my-research"}),
    )
    .unwrap();
    assert_eq!(out["file"], "explorations/my-research.md");
    assert!(dir.join("explorations/my-research.md").exists());
    let err = eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "x\n", "name": "../evil"}),
    )
    .unwrap_err();
    assert!(err.to_string().contains("Invalid `name`"), "err: {err}");
    let err =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "a/b"})).unwrap_err();
    assert!(err.to_string().contains("Invalid `name`"), "err: {err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_exploration_includes_named_files_and_supports_list_only() {
    let dir = temp_harness_dir("read-exploration-named-index");
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "# Auto fact\n\ndetails auto\n"}),
    )
    .unwrap();
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "\n# Named fact\n\ndetails named\n", "name": "project-purpose"}),
    )
    .unwrap();

    let full = eval_blackboard_tool_in(&dir, "read_exploration", &json!({})).unwrap();
    assert_eq!(
        full["files"],
        json!(["explorations-1.md", "project-purpose.md"])
    );
    let content = full["content"].as_str().unwrap();
    assert!(content.contains("details auto"), "content: {content}");
    assert!(content.contains("details named"), "content: {content}");

    let index =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"list_only": true})).unwrap();
    assert_eq!(
        index["files"],
        json!(["explorations-1.md", "project-purpose.md"])
    );
    assert!(index.get("content").is_none());
    assert_eq!(
        index["index"],
        json!([
            {"name": "explorations-1", "file": "explorations-1.md", "heading": "# Auto fact", "durable": false},
            {"name": "project-purpose", "file": "project-purpose.md", "heading": "# Named fact", "durable": false},
        ])
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn explorations_are_shared_by_the_lanes_and_respect_include_durable() {
    let dir = temp_harness_dir("durable-explorations");
    let w_eph = eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "# Temp\n\nephemeral detail\n", "name": "temp-note"}),
    )
    .unwrap();
    assert_eq!(w_eph["durable"], false);
    let w_dur = eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "# Repo rule\n\ndurable detail\n", "name": "repo-rule", "durable": true}),
    )
    .unwrap();
    assert_eq!(w_dur["file"], "explorations/pinned/repo-rule.md");
    assert_eq!(w_dur["durable"], true);

    // `include_durable: false` omits pinned files.
    let only_eph =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"include_durable": false}))
            .unwrap();
    assert_eq!(only_eph["files"], json!(["temp-note.md"]));

    // What the Plan lane wrote is read from Design too, without shadowing.
    let plan_dir = crate::infra::harness::board::folders::plan_explorations_dir(&dir);
    fs::create_dir_all(&plan_dir).unwrap();
    fs::write(plan_dir.join("p.md"), "plan note").unwrap();
    let plan_note =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "p"})).unwrap();
    assert_eq!(plan_note["file"], "explorations/plan/p.md");

    // Reading by plain name falls back to pinned/, and listing shows it as durable.
    let by_name =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "repo-rule"})).unwrap();
    assert_eq!(by_name["file"], "explorations/pinned/repo-rule.md");
    assert_eq!(by_name["durable"], true);
    assert!(
        by_name["content"]
            .as_str()
            .unwrap()
            .contains("durable detail")
    );

    let index =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"list_only": true})).unwrap();
    assert_eq!(
        index["files"],
        json!(["temp-note.md", "pinned/repo-rule.md", "plan/p.md"])
    );
    assert_eq!(
        index["index"][1],
        json!({"name": "repo-rule", "file": "pinned/repo-rule.md", "heading": "# Repo rule", "durable": true})
    );

    // Auto-named writes share a single counter across ephemeral and pinned folders.
    let auto_dur = eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "auto durable", "durable": true}),
    )
    .unwrap();
    assert_eq!(auto_dur["file"], "explorations/pinned/explorations-1.md");
    let auto_eph = eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "auto ephemeral"}),
    )
    .unwrap();
    assert_eq!(auto_eph["file"], "explorations/explorations-2.md");

    // Explicit `durable` disambiguates custom-name collisions.
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"name": "shared", "body": "eph body", "durable": false}),
    )
    .unwrap();
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"name": "shared", "body": "dur body", "durable": true}),
    )
    .unwrap();
    let read_dur = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": "shared", "durable": true}),
    )
    .unwrap();
    assert_eq!(read_dur["content"], "dur body");
    let read_eph = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": "shared", "durable": false}),
    )
    .unwrap();
    assert_eq!(read_eph["content"], "eph body");

    assert_reply_has_only_what_is_new(&dir);
    let _ = fs::remove_dir_all(&dir);
}

fn assert_reply_has_only_what_is_new(dir: &std::path::Path) {
    // `read_explorations_for_reply` excludes pre-existing durable notes but includes newly written ones.
    let before = snapshot_explorations(dir);
    eval_blackboard_tool_in(
        dir,
        "write_exploration",
        &json!({"name": "new-durable", "body": "fresh durable fact", "durable": true}),
    )
    .unwrap();
    let reply_docs = read_explorations_for_reply(dir, &before).unwrap().unwrap();
    let reply_content = reply_docs["content"].as_str().unwrap();
    assert!(reply_content.contains("fresh durable fact"));
    assert!(!reply_content.contains("durable detail"));
    assert!(
        !reply_content.contains("ephemeral detail"),
        "kept, so not repeated"
    );
}

#[test]
fn build_lane_reads_plan_explorations_and_rejects_traversal() {
    let dir = temp_harness_dir("build-plan-explorations");
    let plan_dir = crate::infra::harness::board::folders::plan_explorations_dir(&dir);
    fs::create_dir_all(&plan_dir).unwrap();
    fs::write(
        plan_dir.join("explorations-1.md"),
        "# Plan note\nplan detail\n",
    )
    .unwrap();
    // Shadow with an ephemeral note of the same name.
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"name": "explorations-1", "body": "ephemeral note"}),
    )
    .unwrap();

    let prev_lane = crate::infra::harness::lane::current();
    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Build);
    let build_list =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"list_only": true})).unwrap();
    let plan_note = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": "plan/explorations-1"}),
    )
    .unwrap();
    let win_abs = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": r"C:\outside\secret"}),
    );
    let plan_traversal =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "plan/../secret"}));
    let bad_write = eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"name": "plan/shadow", "body": "nope"}),
    );
    let auto =
        eval_blackboard_tool_in(&dir, "write_exploration", &json!({"body": "next"})).unwrap();
    crate::infra::harness::lane::set_current_for_test(prev_lane);

    let files = build_list["files"].as_array().unwrap();
    assert!(
        files.iter().any(|v| v == "plan/explorations-1.md"),
        "{build_list}"
    );
    assert_eq!(plan_note["file"], "explorations/plan/explorations-1.md");
    assert_eq!(plan_note["durable"], false);
    assert!(
        plan_note["content"]
            .as_str()
            .unwrap()
            .contains("plan detail")
    );
    assert!(win_abs.is_err(), "windows absolute path must be rejected");
    assert!(plan_traversal.is_err(), "plan traversal must be rejected");
    assert!(bad_write.is_err(), "writes to plan/ must be rejected");
    assert_eq!(auto["file"], "explorations/explorations-2.md");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn deliverable_explorations_inject_pinned_notes() {
    let dir = temp_harness_dir("deliv-explorations");
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"name": "crossterm-api", "body": "SetCursorStyle emits DECSCUSR", "durable": true}),
    )
    .unwrap();
    let d_id = crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        crate::infra::harness::board::backlog::Deliverable {
            title: "Cursor sync".into(),
            covers: vec!["OBJ-1".into()],
            explorations: vec![
                "pinned/crossterm-api.md".into(),
                "crossterm-api".into(),
                "missing".into(),
            ],
            acceptance: "cargo test cursor".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let section = describe_deliverable_explorations(&dir, &d_id);
    assert!(section.contains("### explorations/pinned/crossterm-api.md"));
    assert!(section.contains("SetCursorStyle emits DECSCUSR"));
    assert_eq!(section.matches("crossterm-api.md").count(), 1);
    assert!(!section.contains("missing"));
    let err = crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        crate::infra::harness::board::backlog::Deliverable {
            title: "Bad ref".into(),
            explorations: vec!["../secret".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("Invalid exploration name"));
    let win_err = crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        crate::infra::harness::board::backlog::Deliverable {
            title: "Win prefix".into(),
            explorations: vec!["C:outside".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(win_err.to_string().contains("Invalid exploration name"));

    // Strict argument parsing rejects malformed `explorations` without clearing existing values.
    crate::infra::harness::board::transitions::update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        &[("status", "APPROVED")],
    )
    .unwrap();
    let bad_type = eval_blackboard_tool_in(
        &dir,
        "update_deliverable",
        &json!({"deliverable": d_id, "explorations": "crossterm-api"}),
    );
    assert!(bad_type.is_err());
    let bad_elem = eval_blackboard_tool_in(
        &dir,
        "update_deliverable",
        &json!({"deliverable": d_id, "explorations": [42]}),
    );
    assert!(bad_elem.is_err());
    assert_eq!(
        crate::infra::harness::board::backlog::load_deliverables(&dir).unwrap()[0].explorations,
        vec!["crossterm-api".to_string(), "missing".to_string()]
    );

    // Single-suffix normalization preserves `foo.md` when given `foo.md.md`.
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"name": "double.md", "body": "exact suffix", "durable": true}),
    )
    .unwrap();
    eval_blackboard_tool_in(
        &dir,
        "update_deliverable",
        &json!({"deliverable": d_id, "explorations": ["double.md.md"]}),
    )
    .unwrap();
    let double_section = describe_deliverable_explorations(&dir, &d_id);
    assert!(double_section.contains("### explorations/pinned/double.md.md"));
    assert!(double_section.contains("exact suffix"));

    // Large exploration content is truncated to fit the context budget.
    let big_body = "x".repeat(MAX_REFERENCED_EXPLORATIONS_BYTES + 2048);
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"name": "huge", "body": big_body, "durable": true}),
    )
    .unwrap();
    eval_blackboard_tool_in(
        &dir,
        "update_deliverable",
        &json!({"deliverable": d_id, "explorations": ["huge"]}),
    )
    .unwrap();
    let truncated = describe_deliverable_explorations(&dir, &d_id);
    assert!(truncated.contains("[truncated]"));
    assert!(truncated.len() <= MAX_REFERENCED_EXPLORATIONS_BYTES + 64);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_lead_notes_a_task_and_agents_read_its_status() {
    use crate::infra::harness::board::backlog::{planned, seed_backlog};
    use crate::infra::harness::board::run::TaskStatus;
    let dir = temp_harness_dir("note-task");
    let tasks = [
        (planned("T-1", "a", &[]), TaskStatus::Accepted),
        (planned("T-2", "b", &["T-1"]), TaskStatus::Pending),
    ];
    seed_backlog(&dir, &tasks).unwrap();
    let out = eval_blackboard_tool_in(&dir, "read_tasks", &json!({})).unwrap();
    assert_eq!(out["status"], json!({"T-1": "accepted", "T-2": "pending"}));
    let d_id = crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        crate::infra::harness::board::backlog::Deliverable {
            title: "d".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();
    crate::infra::harness::board::run::mark_stale(&dir, &d_id).unwrap();
    let out = eval_blackboard_tool_in(&dir, "read_tasks", &json!({})).unwrap();
    assert_eq!(out["deliverables"][&d_id], json!("stale"));
    let note = json!({"task_id": "T-2", "notes": "use `a::b`"});
    eval_blackboard_tool_in(&dir, "note_task", &note).unwrap();
    let out = eval_blackboard_tool_in(&dir, "read_task", &json!({"task_id": "T-2"})).unwrap();
    assert_eq!(out["task"]["lead_notes"], "use `a::b`");
    let plan = read_to_string(dir.join("backlog.toml")).unwrap();
    assert!(!plan.contains("a::b"), "{plan}");
    let missing = json!({"task_id": "T-9", "notes": "x"});
    assert!(eval_blackboard_tool_in(&dir, "note_task", &missing).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_plan_that_says_a_status_is_refused() {
    let dir = temp_harness_dir("plan-status");
    let plan = "[D-1]\ntitle = \"a\"\n\n[D-1.T-1]\ntitle = \"a\"\nstatus = \"done\"\n";
    fs::write(dir.join("backlog.toml"), plan).unwrap();
    let err = crate::infra::harness::board::backlog::load_backlog(&dir).unwrap_err();
    assert!(format!("{err:#}").contains("status"), "{err:#}");
    assert!(format!("{err:#}").contains("[D-1.T-1]"), "{err:#}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn each_agent_reads_the_version_it_works_on() {
    use crate::infra::harness::board::specs::add_spec;
    let dir = temp_harness_dir("versions");
    add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    fs::write(dir.join("architecture.md"), "first design").unwrap();
    crate::infra::harness::board::transitions::on_lock(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        "status",
        "LOCKED",
    )
    .unwrap();
    crate::infra::harness::board::transitions::on_lock(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        "status",
        "APPROVED",
    )
    .unwrap();
    let deliverable = crate::infra::harness::board::backlog::Deliverable {
        title: "d".into(),
        covers: vec!["OBJ-1".into()],
        acceptance: "true".into(),
        ..Default::default()
    };
    crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        deliverable,
    )
    .unwrap();
    crate::infra::harness::board::transitions::on_lock(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "backlog.toml",
        "status",
        "APPROVED",
    )
    .unwrap();
    crate::infra::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
    // The design goes on while D-1 is built.
    add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
    fs::write(dir.join("architecture.md"), "second design").unwrap();
    crate::infra::harness::board::transitions::on_lock(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        "status",
        "LOCKED",
    )
    .unwrap();

    let count = |role: &str| {
        let out = eval_versioned_in(&dir, "read_specs", &json!({}), Some(role)).unwrap();
        (
            out["objectives"].as_array().map_or(0, Vec::len),
            out["increment"].clone(),
        )
    };
    assert_eq!(count("PenSpecs"), (2, serde_json::Value::Null));
    assert_eq!(count("PenPlan"), (2, json!("I-2")));
    assert_eq!(count("PenDev"), (1, json!("I-1")));
    let design = |role: &str| {
        let out = eval_versioned_in(&dir, "read_architecture", &json!({}), Some(role)).unwrap();
        out["content"].as_str().unwrap_or_default().to_string()
    };
    assert_eq!(design("PenPlan"), "second design");
    assert_eq!(design("PenBuild"), "first design");
    // The explorer answers its caller: the design here, the build on its thread.
    assert_eq!(design("PenSearch"), "second design");
    let (sender, receiver) = std::sync::mpsc::channel();
    let build_dir = dir.clone();
    let config = crate::infra::chat::AppContext::default();
    crate::infra::harness::runtime::lanes::spawn_build(&config, move |_| async move {
        let out = eval_versioned_in(
            &build_dir,
            "read_architecture",
            &json!({}),
            Some("PenSearch"),
        );
        let out = out.unwrap()["content"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        sender.send(out).unwrap();
    })
    .unwrap()
    .join()
    .unwrap();
    assert_eq!(receiver.recv().unwrap(), "first design");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn write_architecture_preserves_state() {
    let dir = temp_harness_dir("write-architecture");
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        "status: DRAFT",
        "old body\n",
    )
    .unwrap();
    let out = eval_blackboard_tool_in(
        &dir,
        "write_architecture",
        &json!({"body": "# New\n\nbody\n"}),
    )
    .unwrap();
    assert_eq!(out["status"], "written");
    let text = read_to_string(dir.join("architecture.md")).unwrap();
    assert!(!text.contains("---"), "Markdown pur: {text}");
    assert!(
        read_state_file(&dir, "architecture.md")
            .unwrap()
            .contains(&("status".to_string(), "DRAFT".to_string()))
    );
    assert!(text.contains("# New"));
    assert!(!text.contains("old body"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn build_backlogger_reads_the_active_deliverable_not_the_newest_lock() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            crate::infra::harness::lane::set_current_for_test(
                crate::infra::harness::lane::Lane::Design,
            );
        }
    }
    let dir = temp_harness_dir("build-backlogger-version");
    crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::increments::lock(&dir).unwrap();
    crate::infra::harness::board::backlog::add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        crate::infra::harness::board::backlog::Deliverable {
            title: "first".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();
    crate::infra::harness::board::increments::mark_planned(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
    )
    .unwrap();
    crate::infra::harness::board::run::start_deliverable(&dir, "D-1", "base").unwrap();
    crate::infra::harness::board::specs::add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::increments::lock(&dir).unwrap();
    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Build);
    let _reset = Reset;

    assert_eq!(
        version_read_by(&dir, "read_specs", Some("PenScribe")).unwrap(),
        Some("I-1".to_string())
    );
    assert_eq!(
        version_read_by(&dir, "read_architecture", Some("PenScribe")).unwrap(),
        Some("I-1".to_string())
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn explorer_in_plan_lane_reads_locked_increment_specs_and_draft_architecture() {
    let dir = temp_harness_dir("plan-explorer-version");
    crate::infra::harness::board::specs::add_spec(&dir, "first", "g", "w", "t", &[], &[]).unwrap();
    assert_eq!(
        crate::infra::harness::board::increments::lock(&dir)
            .unwrap()
            .as_deref(),
        Some("I-1")
    );

    // In Design, explorer reads live specs (`None`).
    assert_eq!(
        version_read_by(&dir, "read_specs", Some("PenSearch")).unwrap(),
        None
    );

    // In Plan, explorer reads locked increment `I-1` for specs and its draft architecture.
    let dir_plan = dir.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = crate::infra::harness::runtime::lanes::spawn_plan(
        &crate::infra::chat::AppContext::default(),
        move |_| async move {
            let specs_ver = version_read_by(&dir_plan, "read_specs", Some("PenSearch")).unwrap();
            let arch_ver =
                version_read_by(&dir_plan, "read_architecture", Some("PenSearch")).unwrap();
            tx.send((specs_ver, arch_ver)).unwrap();
        },
    )
    .unwrap();
    handle.join().unwrap();
    assert_eq!(
        rx.recv().unwrap(),
        (Some("I-1".to_string()), Some("I-1".to_string()))
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "test scenario kept intact for readability"
)]
fn lead_reads_only_current_deliverable_not_full_backlog() {
    use crate::infra::harness::board::backlog::{
        Deliverable, PlannedTask, add_deliverable, add_task,
    };
    use crate::infra::harness::board::run;

    let dir = temp_harness_dir("lead-read-deliverable");
    crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    let d1 = add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        Deliverable {
            title: "First deliverable".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "cargo test first".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let d2 = add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        Deliverable {
            title: "Second deliverable".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "cargo test second".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let t1 = add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        &d1,
        PlannedTask {
            title: "task in d1".into(),
            oracle: "true".into(),
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let t2 = add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        &d2,
        PlannedTask {
            title: "task in d2".into(),
            oracle: "true".into(),
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
    )
    .unwrap();

    run::start_deliverable(&dir, &d1, "base").unwrap();

    let out =
        eval_blackboard_tool_in_with_role(&dir, "read_deliverable", &json!({}), Some("PenBuild"))
            .unwrap();
    assert_eq!(out["deliverable"], d1);
    let content = out["content"].as_str().unwrap();
    assert!(content.contains("First deliverable"), "{content}");
    assert!(content.contains(&t1), "{content}");
    assert!(!content.contains("Second deliverable"), "{content}");
    assert!(!content.contains(&t2), "{content}");
    assert_eq!(out["status"][&t1], "pending");
    assert!(out["status"].get(&t2).is_none());

    // `read_task` is also scoped to the current deliverable for `_lead`.
    assert!(
        eval_blackboard_tool_in_with_role(
            &dir,
            "read_task",
            &json!({"task_id": t1}),
            Some("PenBuild")
        )
        .is_ok()
    );
    let err = eval_blackboard_tool_in_with_role(
        &dir,
        "read_task",
        &json!({"task_id": t2}),
        Some("PenBuild"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains(&d1) && err.contains(&d2), "{err}");

    // `note_task` is also scoped to the current deliverable for `_lead`.
    assert!(
        eval_blackboard_tool_in_with_role(
            &dir,
            "note_task",
            &json!({"task_id": t1, "notes": "ok"}),
            Some("PenBuild")
        )
        .is_ok()
    );
    let err = eval_blackboard_tool_in_with_role(
        &dir,
        "note_task",
        &json!({"task_id": t2, "notes": "nope"}),
        Some("PenBuild"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains(&d1) && err.contains(&d2), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn read_deliverable_uses_summarized_scope_when_closing() {
    use crate::infra::harness::board::backlog::{
        Deliverable, PlannedTask, add_deliverable, add_task,
    };
    let dir = temp_harness_dir("read-deliverable-summarized");
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        "status: APPROVED",
        "# Arch\n",
    )
    .unwrap();
    let actor = crate::infra::harness::runtime::actor::capture();
    let d1 = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            title: "First".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "cargo test first".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let d2 = add_deliverable(
        &actor,
        &dir,
        Deliverable {
            title: "Second".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "cargo test second".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let t1 = add_task(
        &actor,
        &dir,
        &d1,
        PlannedTask {
            title: "Task one".into(),
            oracle: "true".into(),
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let t2 = add_task(
        &actor,
        &dir,
        &d2,
        PlannedTask {
            title: "Task two".into(),
            oracle: "true".into(),
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
    )
    .unwrap();

    // Outside `summarizing`, no deliverable is building.
    let err = eval_blackboard_tool_in_with_role(&dir, "read_deliverable", &json!({}), None)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("No deliverable is currently building"),
        "{err}"
    );

    crate::infra::harness::agents::control::summarizing(&d2, async {
        let out = eval_blackboard_tool_in_with_role(
            &dir,
            "read_deliverable",
            &json!({}),
            Some("PenBuild"),
        )
        .unwrap();
        assert_eq!(out["deliverable"], d2);
        assert!(out["status"].get(&t2).is_some());
        assert!(out["status"].get(&t1).is_none());
        let err = eval_blackboard_tool_in_with_role(
            &dir,
            "read_task",
            &json!({"task_id": t1}),
            Some("PenBuild"),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains(&d2) && err.contains(&d1), "{err}");
    })
    .await;

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn update_task_rejects_unknown_keys_and_reports_changed_fields() {
    use crate::infra::harness::board::backlog::{
        Deliverable, PlannedTask, add_deliverable, add_task,
    };
    let dir = temp_harness_dir("update-task-tool");
    write_blackboard_file(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        "status: APPROVED",
        "# Arch\n",
    )
    .unwrap();
    let d1 = add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        Deliverable {
            title: "D".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let t1 = add_task(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        &d1,
        PlannedTask {
            title: "old title".into(),
            description: "old desc".into(),
            oracle: "true".into(),
            covers: vec!["OBJ-1".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let err = eval_blackboard_tool_in(&dir, "update_task", &json!({"task_id": t1, "bogus": "x"}))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Unknown parameter") && err.contains("bogus"),
        "{err}"
    );

    let err = eval_blackboard_tool_in(&dir, "update_task", &json!(["not-an-object"]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("JSON object"), "{err}");

    let err = eval_blackboard_tool_in(&dir, "update_task", &json!({"task_id": t1, "title": 42}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("must be a string"), "{err}");

    let err = eval_blackboard_tool_in(&dir, "update_task", &json!({"task_id": t1, "covers": [42]}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("array of strings"), "{err}");
    assert_eq!(
        crate::infra::harness::board::backlog::read_task(&dir, &t1)
            .unwrap()
            .covers,
        vec!["OBJ-1"]
    );

    let out = eval_blackboard_tool_in(
        &dir,
        "update_task",
        &json!({"task_id": t1, "title": "old title"}),
    )
    .unwrap();
    assert_eq!(out["status"], "unchanged");
    assert_eq!(out["changed"], json!([]));

    let out = eval_blackboard_tool_in(
        &dir,
        "update_task",
        &json!({"task_id": t1, "title": "new title", "description": "new desc"}),
    )
    .unwrap();
    assert_eq!(out["status"], "updated");
    assert_eq!(out["changed"], json!(["title", "description"]));

    let err = eval_blackboard_tool_in(
        &dir,
        "update_task",
        &json!({"task_id": t1, "validation_only": "yes"}),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("must be a boolean"), "{err}");

    let out = eval_blackboard_tool_in(
        &dir,
        "update_task",
        &json!({"task_id": t1, "validation_only": true}),
    )
    .unwrap();
    assert_eq!(out["status"], "updated");
    assert_eq!(out["changed"], json!(["validation_only"]));
    let read = eval_blackboard_tool_in(&dir, "read_task", &json!({"task_id": t1})).unwrap();
    assert_eq!(read["task"]["validation_only"], json!(true));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reading_untouched_template_document_returns_template_status() {
    let dir = temp_harness_dir("read-template");
    crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md").unwrap();
    let out = eval_blackboard_tool_in(&dir, "read_architecture", &json!({})).unwrap();
    assert_eq!(out["status"], "template");
    assert!(out["content"].is_null(), "{out}");
    assert!(out["note"].as_str().unwrap().contains("template"));

    // Once approved/finalized, even exact template content must be returned as content.
    crate::infra::harness::board::transitions::update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        &[("status", "APPROVED")],
    )
    .unwrap();
    let out = eval_blackboard_tool_in(&dir, "read_architecture", &json!({})).unwrap();
    assert!(out["status"].is_null(), "{out}");
    assert!(out["content"].as_str().unwrap().contains("# Architecture:"));

    fs::write(dir.join("architecture.md"), "# Architecture: Real\n").unwrap();
    let out = eval_blackboard_tool_in(&dir, "read_architecture", &json!({})).unwrap();
    assert!(out["status"].is_null(), "{out}");
    assert_eq!(out["content"], "# Architecture: Real\n");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reading_draft_increment_template_architecture_returns_template_status_without_masking_approved()
{
    let dir = temp_harness_dir("read-increment-template");
    crate::infra::harness::board::specs::add_spec(&dir, "one", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "architecture.md").unwrap();
    crate::infra::harness::board::transitions::on_lock(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        "status",
        "LOCKED",
    )
    .unwrap();
    crate::infra::harness::board::increments::ensure_increment_architecture(&dir, "I-1").unwrap();

    // Untouched template in the active draft increment is reported as template.
    let out = eval_versioned_in(&dir, "read_architecture", &json!({}), Some("PenPlan")).unwrap();
    assert_eq!(out["increment"], "I-1");
    assert_eq!(out["status"], "template");
    assert!(out["content"].is_null(), "{out}");

    // Once approved globally, even exact template content must be returned as content.
    crate::infra::harness::board::transitions::update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        &[("status", "APPROVED")],
    )
    .unwrap();
    let out = eval_versioned_in(&dir, "read_architecture", &json!({}), Some("PenPlan")).unwrap();
    assert_eq!(out["increment"], "I-1");
    assert!(out["status"].is_null(), "{out}");
    assert!(out["content"].as_str().unwrap().contains("# Architecture:"));

    // Once I-1 is planned and I-2 resets global architecture to DRAFT,
    // I-1 must never be masked while untouched I-2 is reported as template.
    crate::infra::harness::board::transitions::on_lock(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "backlog.toml",
        "status",
        "APPROVED",
    )
    .unwrap();
    crate::infra::harness::board::specs::add_spec(&dir, "two", "g", "w", "t", &[], &[]).unwrap();
    crate::infra::harness::board::transitions::on_lock(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "specs.toml",
        "status",
        "LOCKED",
    )
    .unwrap();
    crate::infra::harness::board::transitions::update_state_typed(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
        "architecture.md",
        &[("status", "DRAFT")],
    )
    .unwrap();
    crate::infra::harness::board::increments::ensure_increment_architecture(&dir, "I-2").unwrap();

    let i1 = eval_versioned_in(&dir, "read_architecture", &json!({}), Some("PenDev")).unwrap();
    assert_eq!(i1["increment"], "I-1");
    assert!(i1["status"].is_null(), "{i1}");
    assert!(i1["content"].as_str().unwrap().contains("# Architecture:"));

    let i2 = eval_versioned_in(&dir, "read_architecture", &json!({}), Some("PenPlan")).unwrap();
    assert_eq!(i2["increment"], "I-2");
    assert_eq!(i2["status"], "template");

    // Writing real content into I-2 exposes it even while still DRAFT.
    let i2_arch = crate::infra::harness::board::increments::increment_folder(&dir, "I-2")
        .join("architecture.md");
    fs::write(&i2_arch, "# Architecture: Real\n").unwrap();
    let i2_written =
        eval_versioned_in(&dir, "read_architecture", &json!({}), Some("PenPlan")).unwrap();
    assert_eq!(i2_written["increment"], "I-2");
    assert!(i2_written["status"].is_null(), "{i2_written}");
    assert_eq!(i2_written["content"], "# Architecture: Real\n");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_exploration_supports_pinned_prefix() {
    let dir = temp_harness_dir("pinned-prefix");
    eval_blackboard_tool_in(
        &dir,
        "write_exploration",
        &json!({"body": "# Repo rule\n\ndurable detail\n", "name": "repo-rule", "durable": true}),
    )
    .unwrap();

    let by_name =
        eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "repo-rule"})).unwrap();
    let by_prefix = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": "pinned/repo-rule"}),
    )
    .unwrap();
    assert_eq!(by_prefix, by_name);
    assert!(
        eval_blackboard_tool_in(
            &dir,
            "read_exploration",
            &json!({"name": "pinned/repo-rule", "durable": false})
        )
        .is_err()
    );
    assert!(
        eval_blackboard_tool_in(
            &dir,
            "read_exploration",
            &json!({"name": "pinned/../secret"})
        )
        .is_err()
    );
    assert!(
        eval_blackboard_tool_in(
            &dir,
            "write_exploration",
            &json!({"name": "pinned/shadow", "body": "nope"})
        )
        .is_err()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_activity_is_removed_from_blackboard_tools() {
    assert!(!is_blackboard_tool("read_activity"));
    assert!(!crate::domain::harness::assets::HARNESS_TOOLS.contains(&"read_activity"));
    for role in crate::domain::harness::assets::HARNESS_ROLES {
        assert!(
            !crate::domain::harness::assets::harness_role_tool_cap(role).contains(&"read_activity")
        );
    }
}

#[test]
fn plan_reads_what_spec_explored_and_names_never_collide() {
    let dir = temp_harness_dir("shared-explorations");
    let write = |body: &str| {
        eval_blackboard_tool_in(&dir, "write_exploration", &json!({"body": body})).unwrap()
    };
    write("# Spec fact");
    let previous = crate::infra::harness::lane::current();
    crate::infra::harness::lane::set_current_for_test(crate::infra::harness::lane::Lane::Plan);
    let list = eval_blackboard_tool_in(&dir, "read_exploration", &json!({"list_only": true}));
    let named = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": "spec/explorations-1"}),
    );
    let planned = write("# Plan fact");
    crate::infra::harness::lane::set_current_for_test(previous);
    assert_eq!(list.unwrap()["files"], json!(["spec/explorations-1.md"]));
    assert_eq!(named.unwrap()["content"], "# Spec fact");
    assert_eq!(planned["file"], "explorations/explorations-2.md");

    let threads: Vec<_> = (0..8)
        .map(|n| {
            let dir = dir.clone();
            std::thread::spawn(move || {
                let body = json!({"body": format!("answer {n}")});
                eval_blackboard_tool_in(&dir, "write_exploration", &body).unwrap();
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    // The spec's one and the 8 answers.
    assert_eq!(super::shelves::next_file_name(&dir), "explorations-11.md");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_exploration_accepts_single_md_suffix_and_rejects_double_md() {
    let dir = temp_harness_dir("read-exploration-md-suffix");
    let written =
        eval_blackboard_tool_in(&dir, "write_exploration", &json!({"body": "# Note"})).unwrap();
    let rel = written["file"].as_str().unwrap();
    fs::write(dir.join(format!("{rel}.md")), "# Double").unwrap();
    let with_md = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": "spec/explorations-1.md"}),
    )
    .unwrap();
    let bare_md = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": "explorations-1.md"}),
    )
    .unwrap();
    let double_md = eval_blackboard_tool_in(
        &dir,
        "read_exploration",
        &json!({"name": "spec/explorations-1.md.md"}),
    );
    let only_md = eval_blackboard_tool_in(&dir, "read_exploration", &json!({"name": "spec/.md"}));
    assert_eq!(with_md["content"], "# Note");
    assert_eq!(bare_md["content"], "# Note");
    assert!(double_md.is_err());
    assert!(only_md.is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn add_specs_appends_batch_with_sequential_ids() {
    let dir = temp_harness_dir("add-specs-batch");
    let added = eval_blackboard_tool_in(
        &dir,
        "add_specs",
        &json!({
            "specs": [
                {
                    "title": "First",
                    "given": "g1",
                    "when": "w1",
                    "then": "t1",
                    "examples": ["ex1"]
                },
                {
                    "title": "Second",
                    "given": "g2",
                    "when": "w2",
                    "then": "t2",
                    "covers": ["c2"]
                }
            ]
        }),
    )
    .unwrap();
    assert_eq!(added["ids"], json!(["OBJ-1", "OBJ-2"]));
    assert_eq!(added["status"], "added");
    assert!(eval_blackboard_tool_in(&dir, "add_specs", &json!({"specs": []})).is_err());
    assert!(
        eval_blackboard_tool_in(
            &dir,
            "add_specs",
            &json!({"specs": [{"title": "x", "given": "g", "when": "w", "then": "t", "extra": 1}]})
        )
        .is_err()
    );
    assert!(
        eval_blackboard_tool_in(
            &dir,
            "add_specs",
            &json!({"specs": [{"title": "x", "given": "g", "when": "w", "then": "t", "examples": ["ok", 7]}]})
        )
        .is_err()
    );
    let specs = crate::infra::harness::board::specs::read_specs(&dir).unwrap();
    assert_eq!(specs.len(), 2);
    assert_eq!(specs[0].examples, vec!["ex1"]);
    assert_eq!(specs[1].covers, vec!["c2"]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn add_story_accepts_omitted_or_empty_objectives_for_drafting() {
    let dir = temp_harness_dir("story-draft");
    let first = eval_blackboard_tool_in(
        &dir,
        "add_story",
        &json!({"title": "Draft story", "summary": "Defined before specs"}),
    )
    .unwrap();
    assert_eq!(first["id"], "US-1");
    let second = eval_blackboard_tool_in(
        &dir,
        "add_story",
        &json!({"title": "Second draft", "objectives": []}),
    )
    .unwrap();
    assert_eq!(second["id"], "US-2");
    let stories = crate::infra::harness::board::stories::read_stories(&dir).unwrap();
    assert_eq!(stories.len(), 2);
    assert!(stories[0].objectives.is_empty());
    assert!(stories[1].objectives.is_empty());
    let _ = fs::remove_dir_all(&dir);
}
