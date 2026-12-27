//! Post-acceptance test trimming pass (`PenTrim`) at the end of Phase 4 per deliverable.
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::run_subagent_session_with_abort;
use crate::infra::harness::agents::lead;
use crate::infra::harness::board::backlog::{Deliverable, load_backlog};
use crate::infra::harness::board::run::{self, ReportedTest, TestKind};
use crate::infra::harness::sandbox::oracle::run_acceptance_command;
use crate::infra::harness::sandbox::test_scope::is_test_file;
use crate::infra::harness::workspace::commit::git_commit_trim;
use crate::infra::harness::workspace::git::{head_commit, is_git_dirty};
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::harness::workspace::stamp;
use crate::infra::sys::git::git;

use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::journal::note;

fn kind_label(kind: TestKind) -> &'static str {
    match kind {
        TestKind::SpecOrBugfix => "spec_or_bugfix",
        TestKind::Characterization => "characterization",
        TestKind::Architecture => "architecture",
        TestKind::OneOff => "one_off",
    }
}

pub(super) fn should_trim_deliverable(
    reported: &[(String, ReportedTest)],
    changed_since_base: &[String],
) -> bool {
    reported.iter().any(|(_, t)| is_test_file(&t.file))
        || changed_since_base.iter().any(|p| is_test_file(p))
}

pub(super) fn dedupe_reported_tests(
    reported: Vec<(String, ReportedTest)>,
) -> Vec<(String, ReportedTest)> {
    // Later task reports supersede earlier entries for the same (file, name).
    let mut latest: BTreeMap<(String, String), (String, ReportedTest)> = BTreeMap::new();
    for (task_id, test) in reported {
        let key = (test.file.clone(), test.name.clone());
        latest.insert(key, (task_id, test));
    }
    latest.into_values().collect()
}

pub(super) fn non_test_paths(paths: &[String]) -> Vec<String> {
    paths.iter().filter(|p| !is_test_file(p)).cloned().collect()
}

pub(super) fn build_trim_prompt(
    deliverable: &Deliverable,
    base: &str,
    changed_tests: &[String],
    reported: &[(String, ReportedTest)],
) -> String {
    let mut lines = vec![
        format!("Deliverable: {} ({})", deliverable.id, deliverable.title),
        format!("Acceptance command: `{}`", deliverable.acceptance_command()),
    ];
    if !base.is_empty() {
        lines.push(format!("Diff range: `{base}..HEAD`"));
    }
    if !changed_tests.is_empty() {
        lines.push(String::new());
        lines.push("Changed test files in this deliverable:".to_string());
        for path in changed_tests {
            lines.push(format!("- `{path}`"));
        }
    }
    lines.push(String::new());
    if reported.is_empty() {
        lines.push("No tests were classified via `report_task.tests`.".to_string());
    } else {
        lines.push("Axis-C classified tests reported by tasks (latest per test):".to_string());
        for (task_id, test) in reported {
            let name = if test.name.is_empty() {
                String::new()
            } else {
                format!("::{}", test.name)
            };
            let scope_note = if is_test_file(&test.file) {
                ""
            } else {
                " [in-source file — read-only for PenTrim]"
            };
            let note_suffix = if test.note.is_empty() {
                String::new()
            } else {
                format!(" — {}", test.note)
            };
            lines.push(format!(
                "- [{task_id}] `{}` (`{}{}`){scope_note}{note_suffix}",
                kind_label(test.kind),
                test.file,
                name
            ));
        }
    }
    lines.push(String::new());
    lines.push(
        "First inspect the actual `git diff` hunks for every changed test file (do not stop at `git diff --stat`). Trim `characterization` tests (including guards for unchanged behavior misclassified as `spec_or_bugfix`), leftover `one_off` checks, and cross-layer duplicates. Preserve `architecture` invariants and the behavioral coverage of `spec_or_bugfix` tests, but consolidate fragmented micro-tests for the same contract into compact table-driven tests when it shrinks boilerplate without dropping asserted cases. Leave production files untouched. If you change any file, run the acceptance command with `run_oracle` before answering.".to_string(),
    );
    lines.join("\n")
}

fn diff_files_since(base: &str) -> Vec<String> {
    if base.is_empty() {
        return Vec::new();
    }
    let range = format!("{base}..HEAD");
    match git(&["diff", "--name-only", "-z", &range]) {
        Ok((true, out, _)) => out
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

fn working_tree_changed_files() -> Vec<String> {
    let mut files = BTreeSet::new();
    if let Ok((true, out, _)) = git(&["diff", "--name-only", "-z", "HEAD"]) {
        files.extend(out.split('\0').filter(|s| !s.is_empty()).map(String::from));
    }
    if let Ok((true, out, _)) = git(&["ls-files", "--others", "--exclude-standard", "-z"]) {
        files.extend(out.split('\0').filter(|s| !s.is_empty()).map(String::from));
    }
    files.into_iter().collect()
}

fn untracked_files() -> BTreeSet<String> {
    match git(&["ls-files", "--others", "--exclude-standard", "-z"]) {
        Ok((true, out, _)) => out
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        _ => BTreeSet::new(),
    }
}

fn revert_trim_edits(project: &Path, paths: &[String], pre_untracked: &BTreeSet<String>) {
    let tracked: Vec<&str> = paths
        .iter()
        .filter(|p| !pre_untracked.contains(*p))
        .map(String::as_str)
        .collect();
    if !tracked.is_empty() {
        let mut args = vec!["--literal-pathspecs", "checkout", "HEAD", "--"];
        args.extend(tracked);
        let _ = git(&args);
    }
    for rel in untracked_files() {
        if !pre_untracked.contains(&rel) {
            let _ = std::fs::remove_file(project.join(rel));
        }
    }
}

fn collect_deliverable_reported_tests(
    dir: &Path,
    deliverable_id: &str,
) -> Vec<(String, ReportedTest)> {
    let Ok(tasks) = load_backlog(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for task in tasks
        .into_iter()
        .filter(|t| t.deliverable == deliverable_id)
    {
        if let Ok(task_run) = run::task_run(dir, &task.id) {
            for test in task_run.tests {
                out.push((task.id.clone(), test));
            }
        }
    }
    dedupe_reported_tests(out)
}

/// Runs `PenTrim` once for a deliverable after its acceptance command passes.
/// Edits are mechanically restricted to test files and reverted if acceptance fails.
pub(super) async fn trim_deliverable(
    config: &AppContext,
    dir: &Path,
    deliverable: &Deliverable,
    abort_signal: &AbortSignal,
) -> Result<()> {
    let id = &deliverable.id;
    let base = run::deliverable_run(dir, id)
        .map(|d| d.base)
        .unwrap_or_default();
    let changed_since_base = diff_files_since(&base);
    let reported = collect_deliverable_reported_tests(dir, id);
    if !should_trim_deliverable(&reported, &changed_since_base) {
        note(config, "trim_skipped", &format!("{id}: no tests to review"));
        return Ok(());
    }

    let project = config.project()?;
    let (pre_head, pre_untracked) = {
        let _worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
        if is_git_dirty()? {
            let msg = format!("{id}: skipped PenTrim because working tree is not clean");
            say!(Warning, "{msg}");
            note(config, "trim_skipped", &msg);
            return Ok(());
        }
        (head_commit(), untracked_files())
    };

    let changed_tests: Vec<String> = changed_since_base
        .into_iter()
        .filter(|p| is_test_file(p))
        .collect();
    let prompt = build_trim_prompt(deliverable, &base, &changed_tests, &reported);
    let max_rounds = config
        .settings
        .harness
        .read()
        .max_rounds_before_nudge_for("PenTrim");
    let session_name = format!("PenTrim-{id}");
    let (summary, _, _, _, _) = match run_subagent_session_with_abort(
        config,
        "PenTrim",
        &session_name,
        false,
        &prompt,
        max_rounds,
        Some(abort_signal.clone()),
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            let _worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
            if head_commit() == pre_head {
                let changed = working_tree_changed_files();
                revert_trim_edits(&project, &changed, &pre_untracked);
            }
            return Err(err);
        }
    };

    // Hold WORKTREE across verification, revert, and commit so concurrent lanes cannot interleave.
    let _worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
    if head_commit() != pre_head {
        let msg = format!("PenTrim skipped commit for {id}: HEAD changed during trimming");
        say!(Warning, "{msg}");
        note(config, "trim_reverted", &msg);
        return Ok(());
    }
    let changed = working_tree_changed_files();
    if changed.is_empty() {
        note(config, "trim_noop", &format!("{id}: no edits"));
        return Ok(());
    }
    let bad = non_test_paths(&changed);
    if !bad.is_empty() {
        revert_trim_edits(&project, &changed, &pre_untracked);
        let msg = format!(
            "PenTrim reverted for {id}: non-test path(s) modified ({})",
            bad.join(", ")
        );
        say!(Warning, "{msg}");
        note(config, "trim_reverted", &msg);
        return Ok(());
    }

    let result = match run_acceptance_command(
        &config.settings,
        &project,
        deliverable,
        Some(abort_signal.clone()),
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            revert_trim_edits(&project, &changed, &pre_untracked);
            return Err(err);
        }
    };
    if result["exit_code"] != 0 {
        revert_trim_edits(&project, &changed, &pre_untracked);
        let msg = format!("PenTrim reverted for {id}: acceptance command failed after trimming");
        say!(Warning, "{msg}");
        note(config, "trim_reverted", &msg);
        return Ok(());
    }

    stamp::use_settings(&config.settings.harness.read());
    let body = summary.trim();
    match git_commit_trim(
        &deliverable.scope,
        "trim non-essential tests",
        body,
        &changed,
    ) {
        Ok(true) => {
            let harness_dir = project_harness_dir()?;
            lead::tell(&harness_dir, id, &format!("PenTrim summary:\n{body}"));
            note(
                config,
                "trim_committed",
                &format!("{id}: {} test file(s)", changed.len()),
            );
        }
        Ok(false) => note(config, "trim_noop", &format!("{id}: nothing staged")),
        Err(err) => {
            revert_trim_edits(&project, &changed, &pre_untracked);
            return Err(err);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_trim_only_when_tests_exist_or_were_reported() {
        assert!(!should_trim_deliverable(&[], &["src/main.rs".into()]));
        assert!(should_trim_deliverable(&[], &["src/foo/tests.rs".into()]));
        let in_source_only = vec![(
            "T-1".into(),
            ReportedTest {
                file: "src/foo.rs".into(),
                name: "t".into(),
                kind: TestKind::Characterization,
                note: String::new(),
            },
        )];
        assert!(!should_trim_deliverable(
            &in_source_only,
            &["src/foo.rs".into()]
        ));
        let test_file = vec![(
            "T-1".into(),
            ReportedTest {
                file: "src/foo/tests.rs".into(),
                name: "t".into(),
                kind: TestKind::Characterization,
                note: String::new(),
            },
        )];
        assert!(should_trim_deliverable(&test_file, &["src/foo.rs".into()]));
    }

    #[test]
    fn dedupe_reported_tests_keeps_latest_classification() {
        let deduped = dedupe_reported_tests(vec![
            (
                "T-1".into(),
                ReportedTest {
                    file: "tests/a.rs".into(),
                    name: "case".into(),
                    kind: TestKind::Characterization,
                    note: "old".into(),
                },
            ),
            (
                "T-2".into(),
                ReportedTest {
                    file: "tests/a.rs".into(),
                    name: "case".into(),
                    kind: TestKind::SpecOrBugfix,
                    note: "revised".into(),
                },
            ),
        ]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].0, "T-2");
        assert_eq!(deduped[0].1.kind, TestKind::SpecOrBugfix);
        assert_eq!(deduped[0].1.note, "revised");
    }

    #[test]
    fn non_test_paths_rejects_production_files() {
        let changed = vec![
            "src/ui/tui/input/tests.rs".into(),
            "src/ui/tui/input/keys.rs".into(),
            "tests/integration.rs".into(),
        ];
        assert_eq!(non_test_paths(&changed), vec!["src/ui/tui/input/keys.rs"]);
    }

    #[test]
    fn build_trim_prompt_lists_classified_tests_and_range() {
        let d = Deliverable {
            id: "D-1".into(),
            title: "Vim motions".into(),
            scope: "tui".into(),
            acceptance: "cargo test".into(),
            ..Deliverable::default()
        };
        let reported = vec![
            (
                "T-2".into(),
                ReportedTest {
                    file: "src/ui/tui/input/tests/keys.rs".into(),
                    name: "old_contract".into(),
                    kind: TestKind::Characterization,
                    note: "already passed on base".into(),
                },
            ),
            (
                "T-3".into(),
                ReportedTest {
                    file: "src/ui/tui/terminal.rs".into(),
                    name: "inline_case".into(),
                    kind: TestKind::Characterization,
                    note: String::new(),
                },
            ),
        ];
        let prompt = build_trim_prompt(
            &d,
            "abc123",
            &["src/ui/tui/input/tests/keys.rs".into()],
            &reported,
        );
        assert!(prompt.contains("abc123..HEAD"));
        assert!(prompt.contains("[T-2] `characterization`"));
        assert!(prompt.contains("src/ui/tui/input/tests/keys.rs::old_contract"));
        assert!(prompt.contains("already passed on base"));
        assert!(prompt.contains("in-source file — read-only for PenTrim"));
    }
}
