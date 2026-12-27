//! Test trimming passes (`PenTrim`): pure pruning per deliverable and global
//! deduplication/compression on the branch before final review.
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::run_subagent_session_with_abort;
use crate::infra::harness::agents::lead;
use crate::infra::harness::board::backlog::{Deliverable, load_backlog, load_deliverables};
use crate::infra::harness::board::run::{self, ReportedTest, TestKind};
use crate::infra::harness::board::state::spec_state;
use crate::infra::harness::sandbox::oracle::run_acceptance_command;
use crate::infra::harness::sandbox::test_scope::is_test_file;
use crate::infra::harness::workspace::commit::git_commit_trim;
use crate::infra::harness::workspace::git::{head_commit, is_git_dirty};
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::harness::workspace::stamp;
use crate::infra::sys::git::git;

use anyhow::Result;
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::journal::note;

static LAST_BRANCH_TRIM_HEAD: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

enum TrimOutcome {
    Completed(String),
    Skipped,
    AbortedHeadChanged,
}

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

pub(super) fn branch_acceptance_commands(deliverables: &[Deliverable]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for d in deliverables {
        let cmd = d.acceptance_command().trim();
        if !cmd.is_empty() && seen.insert(cmd.to_string()) {
            out.push(cmd.to_string());
        }
    }
    out
}

fn push_reported_tests(lines: &mut Vec<String>, reported: &[(String, ReportedTest)]) {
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
}

pub(super) fn build_trim_prompt(
    deliverable: &Deliverable,
    base: &str,
    changed_tests: &[String],
    reported: &[(String, ReportedTest)],
) -> String {
    let mut lines = vec![
        "Mode: deliverable (pure pruning)".to_string(),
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
    push_reported_tests(&mut lines, reported);
    lines.push(String::new());
    lines.push(
        "First inspect the actual `git diff` hunks for every changed test file (do not stop at `git diff --stat`). Focus on pure pruning inside this deliverable: remove `characterization` tests (including guards for unchanged behavior misclassified as `spec_or_bugfix`), leftover `one_off` checks, and obvious duplicates within the deliverable. Preserve `architecture` invariants and the behavioral coverage of `spec_or_bugfix` tests. Leave global cross-deliverable deduplication and compression for the pre-review branch pass. Leave production files untouched. If you change any file, run the acceptance command with `run_oracle` before answering.".to_string(),
    );
    lines.join("\n")
}

pub(super) fn build_branch_trim_prompt(
    base: &str,
    changed_tests: &[String],
    acceptance_commands: &[String],
    reported: &[(String, ReportedTest)],
) -> String {
    let mut lines = vec![
        "Mode: branch (global deduplication and compression before final review)".to_string(),
        format!("Diff range: `{base}..HEAD`"),
    ];
    if !acceptance_commands.is_empty() {
        lines.push("Verification command(s):".to_string());
        for cmd in acceptance_commands {
            lines.push(format!("- `{cmd}`"));
        }
    }
    if !changed_tests.is_empty() {
        lines.push(String::new());
        lines.push("Changed test files on this branch:".to_string());
        for path in changed_tests {
            lines.push(format!("- `{path}`"));
        }
    }
    push_reported_tests(&mut lines, reported);
    lines.push(String::new());
    lines.push(
        "First inspect the actual `git diff` hunks across every changed test file on this branch (do not stop at `git diff --stat`). Deduplicate across deliverables and layers (pure logic belongs in inner unit tests; outer integration/runner tests verify only their own wiring/contract), remove any remaining `characterization` or `one_off` checks, and compress verbose repetitive single tests or fragmented micro-tests into compact table-driven tests or local helpers without dropping any asserted case. Preserve `architecture` invariants and full behavioral coverage of `spec_or_bugfix` tests. Leave production files untouched. If you change any file, run every verification command listed above with `run_oracle` before answering.".to_string(),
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

fn collect_reported_tests(
    dir: &Path,
    deliverable_id: Option<&str>,
) -> Vec<(String, ReportedTest)> {
    let Ok(tasks) = load_backlog(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for task in tasks
        .into_iter()
        .filter(|t| deliverable_id.is_none_or(|id| t.deliverable == id))
    {
        if let Ok(task_run) = run::task_run(dir, &task.id) {
            for test in task_run.tests {
                out.push((task.id.clone(), test));
            }
        }
    }
    dedupe_reported_tests(out)
}

struct TrimRequest<'a> {
    label: &'a str,
    session_name: String,
    scope: &'a str,
    commit_title: &'a str,
    prompt: String,
    verify_deliverables: &'a [Deliverable],
    note_target: Option<&'a str>,
}

async fn run_trim_session(
    config: &AppContext,
    req: TrimRequest<'_>,
    abort_signal: &AbortSignal,
) -> Result<TrimOutcome> {
    let project = config.project()?;
    let (pre_head, pre_untracked) = {
        let _worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
        if is_git_dirty()? {
            let msg = format!(
                "{}: skipped PenTrim because working tree is not clean",
                req.label
            );
            say!(Warning, "{msg}");
            note(config, "trim_skipped", &msg);
            return Ok(TrimOutcome::Skipped);
        }
        (head_commit(), untracked_files())
    };

    let max_rounds = config
        .settings
        .harness
        .read()
        .max_rounds_before_nudge_for("PenTrim");
    let (summary, _, _, _, _) = match run_subagent_session_with_abort(
        config,
        "PenTrim",
        &req.session_name,
        false,
        &req.prompt,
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

    // Hold WORKTREE across verification, revert, commit, and HEAD capture so concurrent lanes cannot interleave.
    let _worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
    if head_commit() != pre_head {
        let msg = format!(
            "PenTrim skipped commit for {}: HEAD changed during trimming",
            req.label
        );
        say!(Warning, "{msg}");
        note(config, "trim_reverted", &msg);
        return Ok(TrimOutcome::AbortedHeadChanged);
    }
    let changed = working_tree_changed_files();
    if changed.is_empty() {
        note(config, "trim_noop", &format!("{}: no edits", req.label));
        return Ok(TrimOutcome::Completed(head_commit()));
    }
    let bad = non_test_paths(&changed);
    if !bad.is_empty() {
        revert_trim_edits(&project, &changed, &pre_untracked);
        let msg = format!(
            "PenTrim reverted for {}: non-test path(s) modified ({})",
            req.label,
            bad.join(", ")
        );
        say!(Warning, "{msg}");
        note(config, "trim_reverted", &msg);
        return Ok(TrimOutcome::Skipped);
    }

    for deliverable in req.verify_deliverables {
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
            let msg = format!(
                "PenTrim reverted for {}: acceptance command failed after trimming (`{}`)",
                req.label,
                deliverable.acceptance_command()
            );
            say!(Warning, "{msg}");
            note(config, "trim_reverted", &msg);
            return Ok(TrimOutcome::Skipped);
        }
    }

    stamp::use_settings(&config.settings.harness.read());
    let body = summary.trim();
    match git_commit_trim(req.scope, req.commit_title, body, &changed) {
        Ok(true) => {
            if let Some(target) = req.note_target {
                let harness_dir = project_harness_dir()?;
                lead::tell(&harness_dir, target, &format!("PenTrim summary:\n{body}"));
            }
            note(
                config,
                "trim_committed",
                &format!("{}: {} test file(s)", req.label, changed.len()),
            );
            Ok(TrimOutcome::Completed(head_commit()))
        }
        Ok(false) => {
            note(
                config,
                "trim_noop",
                &format!("{}: nothing staged", req.label),
            );
            Ok(TrimOutcome::Completed(head_commit()))
        }
        Err(err) => {
            revert_trim_edits(&project, &changed, &pre_untracked);
            Err(err)
        }
    }
}

/// Runs `PenTrim` once for a deliverable after its acceptance command passes (pure pruning).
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
    let reported = collect_reported_tests(dir, Some(id));
    if !should_trim_deliverable(&reported, &changed_since_base) {
        note(config, "trim_skipped", &format!("{id}: no tests to review"));
        return Ok(());
    }
    let changed_tests: Vec<String> = changed_since_base
        .into_iter()
        .filter(|p| is_test_file(p))
        .collect();
    let prompt = build_trim_prompt(deliverable, &base, &changed_tests, &reported);
    let _ = run_trim_session(
        config,
        TrimRequest {
            label: id,
            session_name: format!("PenTrim-{id}"),
            scope: &deliverable.scope,
            commit_title: "trim non-essential tests",
            prompt,
            verify_deliverables: std::slice::from_ref(deliverable),
            note_target: Some(id),
        },
        abort_signal,
    )
    .await?;
    Ok(())
}

/// Runs `PenTrim` once across the whole branch before final review (global deduplication
/// and compression). Returns `Ok(false)` if `HEAD` changed during trimming so the caller
/// does not start final review over a potentially dirty worktree.
pub(super) async fn trim_branch(
    config: &AppContext,
    dir: &Path,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    let base = spec_state(dir)
        .ok()
        .and_then(|spec| spec.base_branch)
        .unwrap_or_default();
    if base.is_empty() {
        note(config, "trim_skipped", "branch: no base_branch recorded");
        return Ok(true);
    }
    let current_head = head_commit();
    if !current_head.is_empty()
        && matches!(
            LAST_BRANCH_TRIM_HEAD.lock().as_ref(),
            Some((saved_dir, saved_head)) if saved_dir == dir && saved_head == &current_head
        )
    {
        return Ok(true);
    }
    let changed_since_base = diff_files_since(&base);
    let reported = collect_reported_tests(dir, None);
    if !should_trim_deliverable(&reported, &changed_since_base) {
        note(
            config,
            "trim_skipped",
            "branch: no tests to deduplicate or compress",
        );
        return Ok(true);
    }
    let deliverables = load_deliverables(dir).unwrap_or_default();
    let verify_deliverables: Vec<Deliverable> = {
        let mut seen = BTreeSet::new();
        deliverables
            .into_iter()
            .filter(|d| {
                let cmd = d.acceptance_command().trim();
                !cmd.is_empty() && seen.insert(cmd.to_string())
            })
            .collect()
    };
    let acceptance_commands = branch_acceptance_commands(&verify_deliverables);
    if acceptance_commands.is_empty() {
        note(
            config,
            "trim_skipped",
            "branch: no acceptance command available",
        );
        return Ok(true);
    }
    let changed_tests: Vec<String> = changed_since_base
        .into_iter()
        .filter(|p| is_test_file(p))
        .collect();
    let prompt = build_branch_trim_prompt(&base, &changed_tests, &acceptance_commands, &reported);
    match run_trim_session(
        config,
        TrimRequest {
            label: "branch",
            session_name: "PenTrim-branch".to_string(),
            scope: "",
            commit_title: "deduplicate and compress tests",
            prompt,
            verify_deliverables: &verify_deliverables,
            note_target: None,
        },
        abort_signal,
    )
    .await?
    {
        TrimOutcome::Completed(locked_head) => {
            if !locked_head.is_empty() {
                *LAST_BRANCH_TRIM_HEAD.lock() = Some((dir.to_path_buf(), locked_head));
            }
            Ok(true)
        }
        TrimOutcome::Skipped => Ok(true),
        TrimOutcome::AbortedHeadChanged => Ok(false),
    }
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
        assert!(prompt.contains("Mode: deliverable (pure pruning)"));
        assert!(prompt.contains("abc123..HEAD"));
        assert!(prompt.contains("[T-2] `characterization`"));
        assert!(prompt.contains("src/ui/tui/input/tests/keys.rs::old_contract"));
        assert!(prompt.contains("already passed on base"));
        assert!(prompt.contains("in-source file — read-only for PenTrim"));
    }

    #[test]
    fn branch_acceptance_commands_deduplicates_and_skips_empty() {
        let deliverables = vec![
            Deliverable {
                acceptance: "`cargo test`".into(),
                ..Deliverable::default()
            },
            Deliverable {
                acceptance: "cargo test".into(),
                ..Deliverable::default()
            },
            Deliverable {
                acceptance: "   ".into(),
                ..Deliverable::default()
            },
            Deliverable {
                acceptance: "cargo test --test integration".into(),
                ..Deliverable::default()
            },
        ];
        assert_eq!(
            branch_acceptance_commands(&deliverables),
            vec!["cargo test", "cargo test --test integration"]
        );
    }

    #[test]
    fn build_branch_trim_prompt_sets_branch_mode_and_commands() {
        let prompt = build_branch_trim_prompt(
            "dev",
            &["src/ui/tui/input/tests.rs".into()],
            &["cargo test".into()],
            &[],
        );
        assert!(prompt.contains("Mode: branch (global deduplication and compression"));
        assert!(prompt.contains("`dev..HEAD`"));
        assert!(prompt.contains("- `cargo test`"));
        assert!(prompt.contains("src/ui/tui/input/tests.rs"));
        assert!(prompt.contains("Deduplicate across deliverables and layers"));
    }
}
