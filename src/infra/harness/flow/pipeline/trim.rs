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

#[derive(Debug, Clone, PartialEq, Eq)]
struct BranchTrimState {
    dir: PathBuf,
    head: String,
    pass: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BranchTrimPlan {
    AlreadyTrimmed,
    Run {
        diff_base: String,
        pass: usize,
        prev_pass: Option<usize>,
    },
}

fn plan_branch_trim(
    saved: Option<&BranchTrimState>,
    dir: &Path,
    base_branch: &str,
    current_head: &str,
) -> BranchTrimPlan {
    if let Some(state) = saved
        && state.dir == dir
    {
        if !current_head.is_empty() && state.head == current_head {
            return BranchTrimPlan::AlreadyTrimmed;
        }
        return BranchTrimPlan::Run {
            diff_base: state.head.clone(),
            pass: state.pass + 1,
            prev_pass: Some(state.pass),
        };
    }
    BranchTrimPlan::Run {
        diff_base: base_branch.to_string(),
        pass: 1,
        prev_pass: None,
    }
}

pub(super) struct SubjectGuard(String);

impl SubjectGuard {
    pub(super) fn set(subject: &str) -> Self {
        let prev = crate::infra::harness::logs::activity::current_subject();
        crate::infra::harness::logs::activity::set_subject(subject);
        Self(prev)
    }
}

impl Drop for SubjectGuard {
    fn drop(&mut self) {
        crate::infra::harness::logs::activity::set_subject(&self.0);
    }
}

static LAST_BRANCH_TRIM: Mutex<Option<BranchTrimState>> = Mutex::new(None);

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
        lines.push("No tests were classified for this diff.".to_string());
    } else {
        lines.push("Classified tests (neutral labels):".to_string());
        for (source, test) in reported {
            let name = if test.name.is_empty() {
                String::new()
            } else {
                format!("::{}", test.name)
            };
            let change_note = match test.change {
                crate::infra::harness::board::run::TestChange::SignatureOnly => {
                    " [change: signature_only — preserve existing test]"
                }
                crate::infra::harness::board::run::TestChange::ModifiedAssertion => {
                    " [change: modified_assertion]"
                }
                crate::infra::harness::board::run::TestChange::New => "",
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
                "- [{source}] `{}` (`{}{}`){change_note}{scope_note}{note_suffix}",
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
    diff_base: &str,
    changed_tests: &[String],
    acceptance_commands: &[String],
    reported: &[(String, ReportedTest)],
    prev_pass: Option<usize>,
) -> String {
    let mut lines = match prev_pass {
        None => vec![
            "Mode: branch (global deduplication and compression before final review)".to_string(),
            format!("Diff range: `{diff_base}..HEAD`"),
        ],
        Some(prev) => vec![
            format!("Mode: branch (incremental follow-up after branch trim #{prev})"),
            format!("Diff range: `{diff_base}..HEAD`"),
        ],
    };
    if !acceptance_commands.is_empty() {
        lines.push("Verification command(s):".to_string());
        for cmd in acceptance_commands {
            lines.push(format!("- `{cmd}`"));
        }
    }
    if !changed_tests.is_empty() {
        lines.push(String::new());
        match prev_pass {
            None => lines.push("Changed test files on this branch:".to_string()),
            Some(prev) => {
                lines.push(format!("Changed test files since branch trim #{prev}:"));
            }
        }
        for path in changed_tests {
            lines.push(format!("- `{path}`"));
        }
    }
    push_reported_tests(&mut lines, reported);
    lines.push(String::new());
    match prev_pass {
        None => lines.push(
            "First inspect the actual `git diff` hunks across every changed test file on this branch (do not stop at `git diff --stat`). Deduplicate across deliverables and layers (pure logic belongs in inner unit tests; outer integration/runner tests verify only their own wiring/contract), remove any remaining `characterization` or `one_off` checks, and compress verbose repetitive single tests or fragmented micro-tests into compact table-driven tests or local helpers without dropping any asserted case. Preserve `architecture` invariants and full behavioral coverage of `spec_or_bugfix` tests. Leave production files untouched. If you change any file, run every verification command listed above with `run_oracle` before answering.".to_string(),
        ),
        Some(prev) => lines.push(format!(
            "First inspect the actual `git diff {diff_base}..HEAD` hunks for the test file(s) changed since branch trim #{prev} (do not stop at `git diff --stat`, and do not re-review unchanged files already trimmed in earlier passes). Check only these new test hunks for duplication against existing tests in the branch, `characterization` or `one_off` leftovers, or verbose repetition that can be compacted without dropping any asserted case. Preserve `architecture` invariants and full behavioral coverage of `spec_or_bugfix` tests. Leave production files untouched. If you change any file, run every verification command listed above with `run_oracle` before answering."
        )),
    }
    lines.join("\n")
}

pub(super) fn diff_files_since(base: &str) -> Option<Vec<String>> {
    if base.is_empty() {
        return None;
    }
    let range = format!("{base}..HEAD");
    match git(&["diff", "--name-only", "-z", &range]) {
        Ok((true, out, _)) => Some(
            out.split('\0')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
        ),
        _ => None,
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

fn collect_reported_tests(dir: &Path, deliverable_id: Option<&str>) -> Vec<(String, ReportedTest)> {
    let mut out = Vec::new();
    // Seed with task-level declarations first, then overlay PenTag's neutral deliverable tags
    // so partial PenTag output keeps task fallbacks while PenTag wins for every test it tagged.
    if let Ok(tasks) = load_backlog(dir) {
        let iter = tasks
            .into_iter()
            .filter(|t| deliverable_id.is_none_or(|id| t.deliverable == id));
        for task in iter {
            let Ok(task_run) = run::task_run(dir, &task.id) else {
                continue;
            };
            out.extend(task_run.tests.into_iter().map(|t| (task.id.clone(), t)));
        }
    }
    if let Ok(d_runs) = run::load_deliverable_runs(dir) {
        for (id, d_run) in d_runs {
            if deliverable_id.is_some_and(|want| want != id) {
                continue;
            }
            for test in d_run.tagged_tests {
                out.push((id.clone(), test));
            }
        }
    }
    dedupe_reported_tests(out)
}

struct TrimRequest<'a> {
    label: &'a str,
    log_subject: String,
    session_name: String,
    scope: &'a str,
    commit_title: &'a str,
    prompt: String,
    verify_deliverables: &'a [Deliverable],
    note_target: Option<&'a str>,
}

async fn verify_trim_acceptance(
    config: &AppContext,
    project: &Path,
    req: &TrimRequest<'_>,
    changed: &[String],
    pre_untracked: &BTreeSet<String>,
    abort_signal: &AbortSignal,
) -> Result<bool> {
    for deliverable in req.verify_deliverables {
        let result = match run_acceptance_command(
            &config.settings,
            project,
            deliverable,
            Some(abort_signal.clone()),
        )
        .await
        {
            Ok(res) => res,
            Err(err) => {
                revert_trim_edits(project, changed, pre_untracked);
                return Err(err);
            }
        };
        if result["exit_code"] != 0 {
            revert_trim_edits(project, changed, pre_untracked);
            let msg = format!(
                "PenTrim reverted for {}: acceptance command failed after trimming (`{}`)",
                req.label,
                deliverable.acceptance_command()
            );
            say!(Warning, "{msg}");
            note(config, "trim_reverted", &msg);
            return Ok(false);
        }
    }
    Ok(true)
}

fn commit_trim_edits(
    config: &AppContext,
    project: &Path,
    req: &TrimRequest<'_>,
    changed: &[String],
    pre_untracked: &BTreeSet<String>,
    summary: &str,
) -> Result<TrimOutcome> {
    stamp::use_settings(&config.settings.harness.read());
    let body = summary.trim();
    match git_commit_trim(req.scope, req.commit_title, body, changed) {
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
            revert_trim_edits(project, changed, pre_untracked);
            Err(err)
        }
    }
}

async fn run_trim_session(
    config: &AppContext,
    req: TrimRequest<'_>,
    abort_signal: &AbortSignal,
) -> Result<TrimOutcome> {
    let _subject_guard = SubjectGuard::set(&req.log_subject);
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

    if !verify_trim_acceptance(
        config,
        &project,
        &req,
        &changed,
        &pre_untracked,
        abort_signal,
    )
    .await?
    {
        return Ok(TrimOutcome::Skipped);
    }

    commit_trim_edits(config, &project, &req, &changed, &pre_untracked, &summary)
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
    let changed_since_base = diff_files_since(&base).unwrap_or_default();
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
            log_subject: format!("{id}/trim"),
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

fn dedup_verify_deliverables(dir: &Path) -> Vec<Deliverable> {
    let mut seen = BTreeSet::new();
    load_deliverables(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|d| {
            let cmd = d.acceptance_command().trim();
            !cmd.is_empty() && seen.insert(cmd.to_string())
        })
        .collect()
}

fn resolve_branch_trim_base(
    config: &AppContext,
    dir: &Path,
    base: &str,
    current_head: &str,
) -> Option<(String, usize, Option<usize>, Vec<String>)> {
    let (diff_base, pass, prev_pass) = {
        let saved = LAST_BRANCH_TRIM.lock();
        match plan_branch_trim(saved.as_ref(), dir, base, current_head) {
            BranchTrimPlan::AlreadyTrimmed => return None,
            BranchTrimPlan::Run {
                diff_base,
                pass,
                prev_pass,
            } => (diff_base, pass, prev_pass),
        }
    };
    match diff_files_since(&diff_base) {
        Some(files) => Some((diff_base, pass, prev_pass, files)),
        None if prev_pass.is_some() => {
            // Saved head may no longer be an ancestor (e.g. rebase): fall back to full base.
            let files = diff_files_since(base).unwrap_or_default();
            Some((base.to_string(), pass, None, files))
        }
        None => {
            let _subject_guard = SubjectGuard::set(&format!("branch/trim#{pass}"));
            note(
                config,
                "trim_skipped",
                &format!("branch: could not diff against {diff_base}"),
            );
            None
        }
    }
}

/// Runs `PenTrim` across the whole branch before final review (global deduplication
/// and compression). Subsequent calls after follow-up commits are incremental: they inspect
/// only `prev_head..HEAD` and skip immediately when no test file changed.
/// Returns `Ok(false)` if `HEAD` changed during trimming so the caller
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
    let Some((diff_base, pass, prev_pass, changed_since_base)) =
        resolve_branch_trim_base(config, dir, &base, &current_head)
    else {
        return Ok(true);
    };
    let reported = collect_reported_tests(dir, None);
    let dirty_tests = working_tree_changed_files()
        .into_iter()
        .any(|p| is_test_file(&p));
    let changed_tests: Vec<String> = changed_since_base
        .iter()
        .filter(|p| is_test_file(p))
        .cloned()
        .collect();
    if prev_pass.is_some() && changed_tests.is_empty() && !dirty_tests {
        if !current_head.is_empty() {
            let mut saved = LAST_BRANCH_TRIM.lock();
            if let Some(state) = saved.as_mut()
                && state.dir == dir
            {
                state.head = current_head;
            }
        }
        let short = &diff_base[..diff_base.len().min(8)];
        let _subject_guard = SubjectGuard::set(&format!("branch/trim#{pass}"));
        note(
            config,
            "trim_skipped",
            &format!("branch: no test files changed since last branch trim ({short})"),
        );
        return Ok(true);
    }
    if prev_pass.is_none() && !should_trim_deliverable(&reported, &changed_since_base) {
        let _subject_guard = SubjectGuard::set("branch/trim#1");
        note(
            config,
            "trim_skipped",
            "branch: no tests to deduplicate or compress",
        );
        return Ok(true);
    }
    let verify_deliverables = dedup_verify_deliverables(dir);
    let acceptance_commands = branch_acceptance_commands(&verify_deliverables);
    if acceptance_commands.is_empty() {
        let _subject_guard = SubjectGuard::set(&format!("branch/trim#{pass}"));
        note(
            config,
            "trim_skipped",
            "branch: no acceptance command available",
        );
        return Ok(true);
    }
    let prompt = build_branch_trim_prompt(
        &diff_base,
        &changed_tests,
        &acceptance_commands,
        &reported,
        prev_pass,
    );
    match run_trim_session(
        config,
        TrimRequest {
            label: "branch",
            log_subject: format!("branch/trim#{pass}"),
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
                *LAST_BRANCH_TRIM.lock() = Some(BranchTrimState {
                    dir: dir.to_path_buf(),
                    head: locked_head,
                    pass,
                });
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
                change: crate::infra::harness::board::run::TestChange::New,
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
                change: crate::infra::harness::board::run::TestChange::New,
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
                    change: crate::infra::harness::board::run::TestChange::New,
                    note: "old".into(),
                },
            ),
            (
                "T-2".into(),
                ReportedTest {
                    file: "tests/a.rs".into(),
                    name: "case".into(),
                    kind: TestKind::SpecOrBugfix,
                    change: crate::infra::harness::board::run::TestChange::New,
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
                    change: crate::infra::harness::board::run::TestChange::New,
                    note: "already passed on base".into(),
                },
            ),
            (
                "T-3".into(),
                ReportedTest {
                    file: "src/ui/tui/terminal.rs".into(),
                    name: "inline_case".into(),
                    kind: TestKind::Characterization,
                    change: crate::infra::harness::board::run::TestChange::SignatureOnly,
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
        assert!(prompt.contains("change: signature_only — preserve existing test"));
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
            None,
        );
        assert!(prompt.contains("Mode: branch (global deduplication and compression"));
        assert!(prompt.contains("`dev..HEAD`"));
        assert!(prompt.contains("- `cargo test`"));
        assert!(prompt.contains("src/ui/tui/input/tests.rs"));
        assert!(prompt.contains("Deduplicate across deliverables and layers"));

        let inc = build_branch_trim_prompt(
            "d392fdab",
            &["src/ui/tui/view/tests.rs".into()],
            &["cargo test".into()],
            &[],
            Some(1),
        );
        assert!(inc.contains("incremental follow-up after branch trim #1"));
        assert!(inc.contains("`d392fdab..HEAD`"));
        assert!(inc.contains("Changed test files since branch trim #1:"));
        assert!(inc.contains("do not re-review unchanged files"));
    }

    #[test]
    fn plan_branch_trim_skips_same_head_and_runs_incremental_after_new_commits() {
        let dir = Path::new("/tmp/repo/.penpen/harness");
        assert_eq!(
            plan_branch_trim(None, dir, "dev", "aaa"),
            BranchTrimPlan::Run {
                diff_base: "dev".into(),
                pass: 1,
                prev_pass: None,
            }
        );

        let saved = BranchTrimState {
            dir: dir.to_path_buf(),
            head: "aaa".into(),
            pass: 1,
        };
        assert_eq!(
            plan_branch_trim(Some(&saved), dir, "dev", "aaa"),
            BranchTrimPlan::AlreadyTrimmed
        );
        assert_eq!(
            plan_branch_trim(Some(&saved), dir, "dev", "bbb"),
            BranchTrimPlan::Run {
                diff_base: "aaa".into(),
                pass: 2,
                prev_pass: Some(1),
            }
        );
        assert_eq!(
            plan_branch_trim(Some(&saved), Path::new("/tmp/other"), "dev", "bbb"),
            BranchTrimPlan::Run {
                diff_base: "dev".into(),
                pass: 1,
                prev_pass: None,
            }
        );
    }

    #[test]
    fn subject_guard_restores_previous_subject_on_drop() {
        use crate::infra::harness::logs::activity::{current_subject, set_subject};
        let original = current_subject();
        set_subject("D-2/T-5");
        {
            let _guard = SubjectGuard::set("D-2/trim");
            assert_eq!(current_subject(), "D-2/trim");
        }
        assert_eq!(current_subject(), "D-2/T-5");
        set_subject(&original);
    }
}
