//! Test trimming passes (`PenTrim`): pure pruning per deliverable and global
//! deduplication/compression on the branch at the end of the build.
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::delegate::run_subagent_session_with_abort;
use crate::infra::harness::agents::lead;
use crate::infra::harness::board::backlog::{Deliverable, load_backlog, load_deliverables};
use crate::infra::harness::board::run::{self, ReportedTest, TestFlag, TestKind};
use crate::infra::harness::board::state::spec_state;
use crate::infra::harness::sandbox::oracle::run_acceptance_command;
use crate::infra::harness::sandbox::test_guard::{changed_guards, required_guards};
use crate::infra::harness::sandbox::test_scope::{
    inline_tests_changed, is_test_file, only_changes_tests, supports_inline_test_editing,
};
use crate::infra::harness::workspace::commit::git_commit_trim;
use crate::infra::harness::workspace::git::{head_commit, is_git_dirty};
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::harness::workspace::stamp;
use crate::infra::sys::git::git;

use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::journal::note;
use super::trim_state::BranchTrimState;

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
    base_branch: &str,
    current_head: &str,
) -> BranchTrimPlan {
    if let Some(state) = saved {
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
    changed_tests: &[String],
) -> bool {
    reported
        .iter()
        .any(|(_, t)| is_test_file(&t.file) || supports_inline_test_editing(&t.file))
        || !changed_tests.is_empty()
}

pub(super) fn dedupe_reported_tests(
    reported: Vec<(String, ReportedTest)>,
) -> Vec<(String, ReportedTest)> {
    // Later task reports supersede earlier entries for the same (file, name).
    let mut latest: BTreeMap<(String, String), (String, ReportedTest)> = BTreeMap::new();
    for (task_id, mut test) in reported {
        let key = (test.file.clone(), test.name.clone());
        // What one deliverable found required stays so.
        let is_required = latest
            .get(&key)
            .is_some_and(|(_, earlier)| earlier.flags.contains(&TestFlag::RequiredGuard));
        if is_required && !test.flags.contains(&TestFlag::RequiredGuard) {
            test.flags.push(TestFlag::RequiredGuard);
        }
        latest.insert(key, (task_id, test));
    }
    latest.into_values().collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DiffEntry {
    pub(super) deleted: bool,
    pub(super) old_path: Option<String>,
    pub(super) path: String,
}

impl DiffEntry {
    pub(super) fn base_path(&self) -> &str {
        self.old_path.as_deref().unwrap_or(&self.path)
    }
}

pub(super) fn parse_name_status_z(raw: &str) -> Vec<DiffEntry> {
    let mut parts = raw.split('\0').filter(|s| !s.is_empty());
    let mut out = Vec::new();
    while let Some(status) = parts.next() {
        if status.starts_with('R') || status.starts_with('C') {
            let Some(old_path) = parts.next() else {
                break;
            };
            let Some(new_path) = parts.next() else {
                break;
            };
            out.push(DiffEntry {
                deleted: false,
                old_path: status.starts_with('R').then(|| old_path.to_string()),
                path: new_path.to_string(),
            });
        } else if let Some(path) = parts.next() {
            out.push(DiffEntry {
                deleted: status.starts_with('D'),
                old_path: None,
                path: path.to_string(),
            });
        }
    }
    out
}

pub(super) fn diff_status_since(base: &str) -> Option<Vec<DiffEntry>> {
    diff_status_between(base, "HEAD")
}

pub(super) fn diff_status_between(base: &str, head: &str) -> Option<Vec<DiffEntry>> {
    if base.is_empty() {
        return None;
    }
    let range = format!("{base}..{head}");
    match git(&["diff", "--name-status", "-M", "-z", &range]) {
        Ok((true, out, _)) => Some(parse_name_status_z(&out)),
        _ => None,
    }
}

pub(super) fn git_show_at(rev: &str, path: &str) -> Option<String> {
    let spec = format!("{rev}:{path}");
    match git(&["show", &spec]) {
        Ok((true, out, _)) => Some(out),
        _ => None,
    }
}

/// Returns changed non-test source files whose isolated inline test block(s) changed in
/// `base..head`, skipping deletions and comparing across renames.
fn inline_test_files_since(base: &str, entries: &[DiffEntry]) -> Vec<DiffEntry> {
    inline_test_files_between(base, "HEAD", entries)
}

pub(super) fn inline_test_files_between(
    base: &str,
    head: &str,
    entries: &[DiffEntry],
) -> Vec<DiffEntry> {
    if base.is_empty() {
        return Vec::new();
    }
    entries
        .iter()
        .filter(|e| !e.deleted && !is_test_file(&e.path) && supports_inline_test_editing(&e.path))
        .filter(|e| {
            let before = git_show_at(base, e.base_path()).unwrap_or_default();
            let after = git_show_at(head, &e.path).unwrap_or_default();
            inline_tests_changed(&e.path, &before, &after)
        })
        .cloned()
        .collect()
}

fn trim_target_files(base: &str, entries: &[DiffEntry]) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = entries
        .iter()
        .filter(|e| is_test_file(&e.path))
        .map(|e| (e.path.clone(), false))
        .collect();
    out.extend(
        inline_test_files_since(base, entries)
            .into_iter()
            .map(|e| (e.path, true)),
    );
    out
}

fn disallowed_trim_paths(project: &Path, pre_head: &str, paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|p| {
            let full = project.join(p.as_str());
            let before = git_show_at(pre_head, p);
            if before.is_none() && full.exists() {
                // PenTrim may never create new files (even under test directories).
                return true;
            }
            if is_test_file(p) {
                return false;
            }
            if !supports_inline_test_editing(p) {
                return true;
            }
            let Some(before) = before else {
                return true;
            };
            let Ok(after) = std::fs::read_to_string(full) else {
                return true;
            };
            !only_changes_tests(p, Some(&before), &after)
        })
        .cloned()
        .collect()
}

fn working_tree_has_trim_changes(project: &Path, paths: &[String]) -> bool {
    paths.iter().any(|p| {
        if is_test_file(p) {
            return true;
        }
        if !supports_inline_test_editing(p) {
            return false;
        }
        let before = git_show_at("HEAD", p).unwrap_or_default();
        let after = std::fs::read_to_string(project.join(p.as_str())).unwrap_or_default();
        inline_tests_changed(p, &before, &after)
    })
}

#[cfg(test)]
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
            let flags_note = if test.flags.is_empty() {
                String::new()
            } else {
                let names: Vec<&str> = test.flags.iter().map(|f| f.as_str()).collect();
                format!(" [flags: {}]", names.join(", "))
            };
            let guard_note = match test.flags.contains(&TestFlag::RequiredGuard) {
                true => " [required guard — keep unchanged]",
                false => "",
            };
            let scope_note = if is_test_file(&test.file) {
                ""
            } else if supports_inline_test_editing(&test.file) {
                " [inline tests only — production lines are read-only and mechanically guarded]"
            } else {
                " [in-source file — read-only for PenTrim]"
            };
            let note_suffix = if test.note.is_empty() {
                String::new()
            } else {
                format!(" — {}", test.note)
            };
            lines.push(format!(
                "- [{source}] `{}` (`{}{}`){change_note}{flags_note}{guard_note}{scope_note}{note_suffix}",
                kind_label(test.kind),
                test.file,
                name
            ));
        }
    }
}

fn skip_branch_trim(config: &AppContext, pass: usize, message: &str) {
    let _subject_guard = SubjectGuard::set(&format!("branch/trim#{pass}"));
    note(config, "trim_skipped", message);
}

fn format_branch_trim_prompt(
    config: &AppContext,
    diff_base: &str,
    changed_tests: &[(String, bool)],
    acceptance_commands: &[String],
    reported: &[(String, ReportedTest)],
    prev_pass: Option<usize>,
) -> String {
    with_numstat_budget(
        build_branch_trim_prompt(
            diff_base,
            changed_tests,
            acceptance_commands,
            reported,
            prev_pass,
        ),
        diff_base,
        config,
    )
}

fn with_numstat_budget(mut prompt: String, diff_base: &str, config: &AppContext) -> String {
    let ratios = config.settings.harness.read().tests;
    if let Some(budget) = format_numstat_budget(diff_base, ratios) {
        prompt.push_str("\n\n");
        prompt.push_str(&budget);
    }
    prompt
}

fn format_numstat_budget(
    diff_base: &str,
    ratios: crate::domain::config::settings::TestRatioSettings,
) -> Option<String> {
    if diff_base.is_empty() {
        return None;
    }
    let range = format!("{diff_base}..HEAD");
    let (ok, out, _) = git(&["diff", "--numstat", "--no-renames", "-z", &range]).ok()?;
    if !ok || out.is_empty() {
        return None;
    }
    Some(format_numstat_budget_from_z(&out, ratios))
}

pub(super) fn format_numstat_budget_from_z(
    numstat: &str,
    ratios: crate::domain::config::settings::TestRatioSettings,
) -> String {
    #[derive(Default)]
    struct Counts {
        prod_add: usize,
        prod_del: usize,
        test_add: usize,
        test_del: usize,
    }
    let mut total = Counts::default();
    let mut by_module: BTreeMap<String, Counts> = BTreeMap::new();
    for entry in numstat.split('\0').filter(|e| !e.is_empty()) {
        let mut parts = entry.splitn(3, '\t');
        let (Some(add_raw), Some(del_raw), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(add), Ok(del)) = (add_raw.parse::<usize>(), del_raw.parse::<usize>()) else {
            continue;
        };
        let module = path
            .rsplit_once('/')
            .map_or(".", |(dir, _)| dir)
            .to_string();
        let m = by_module.entry(module).or_default();
        if is_test_file(path) {
            total.test_add += add;
            total.test_del += del;
            m.test_add += add;
            m.test_del += del;
        } else {
            total.prod_add += add;
            total.prod_del += del;
            m.prod_add += add;
            m.prod_del += del;
        }
    }
    let mut header =
        "Test/prod diff budget (by file path; inline tests in source files count as source)"
            .to_string();
    let mut goals = Vec::new();
    if ratios.ratio_target > 0.0 {
        goals.push(format!("target: {:.1}x", ratios.ratio_target));
    }
    if ratios.ratio_max > 0.0 {
        goals.push(format!("max: {:.1}x", ratios.ratio_max));
    }
    if !goals.is_empty() {
        header.push_str(&format!(" — {}", goals.join(", ")));
    }
    header.push(':');

    let mut lines = vec![header];
    let ratio_note = if total.prod_add > 0 {
        let r = total.test_add as f64 / total.prod_add as f64;
        if ratios.ratio_max > 0.0 && r > ratios.ratio_max {
            format!(" (ratio: {r:.2}x — above {:.1}x ceiling)", ratios.ratio_max)
        } else {
            format!(" (ratio: {r:.2}x)")
        }
    } else if total.test_add > 0 {
        if ratios.ratio_max > 0.0 {
            format!(" (tests only — above {:.1}x ceiling)", ratios.ratio_max)
        } else {
            " (tests only)".to_string()
        }
    } else {
        String::new()
    };
    lines.push(format!(
        "- Global: prod +{}/-{}, tests +{}/-{}{ratio_note}",
        total.prod_add, total.prod_del, total.test_add, total.test_del
    ));

    let mut modules: Vec<(String, Counts)> = by_module
        .into_iter()
        .filter(|(_, c)| c.test_add > 0 || c.test_del > 0)
        .collect();
    modules.sort_by(|a, b| b.1.test_add.cmp(&a.1.test_add).then_with(|| a.0.cmp(&b.0)));
    if !modules.is_empty() {
        lines.push("- By module (prioritize compaction on heavy modules above max):".to_string());
        for (module, c) in modules.into_iter().take(12) {
            let ratio_tag = if c.prod_add > 0 {
                format!(" ({:.2}x)", c.test_add as f64 / c.prod_add as f64)
            } else if c.test_add > 0 {
                " (tests only)".to_string()
            } else {
                String::new()
            };
            lines.push(format!(
                "  - `{module}`: prod +{}/-{}, tests +{}/-{}{ratio_tag}",
                c.prod_add, c.prod_del, c.test_add, c.test_del
            ));
        }
    }
    lines.push(
        "- Always prune dev-only (`characterization`, `one_off`) and redundant tests regardless of ratio; preserve non-regression (`spec_or_bugfix`, `architecture`) coverage.".to_string(),
    );
    lines.join("\n")
}

fn push_changed_test_files(lines: &mut Vec<String>, heading: &str, files: &[(String, bool)]) {
    if files.is_empty() {
        return;
    }
    lines.push(String::new());
    lines.push(heading.to_string());
    for (path, inline) in files {
        if *inline {
            lines.push(format!(
                "- `{path}` [inline tests only — production lines are read-only and mechanically guarded]"
            ));
        } else {
            lines.push(format!("- `{path}`"));
        }
    }
}

pub(super) fn build_trim_prompt(
    deliverable: &Deliverable,
    base: &str,
    changed_tests: &[(String, bool)],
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
    push_changed_test_files(
        &mut lines,
        "Changed test files in this deliverable:",
        changed_tests,
    );
    push_reported_tests(&mut lines, reported);
    lines.push(String::new());
    lines.push(
        "First inspect the actual `git diff` hunks for every changed test file (including inline test files; do not stop at `git diff --stat`). Never change or remove a `required_guard` test, whatever its kind or other flags. Focus on pure pruning inside this deliverable: remove the other `characterization` tests (including tests that exclusively guard unchanged preexisting behavior, even if misclassified as `spec_or_bugfix` or flagged `preexisting_guard`), leftover `one_off` checks, `redundant_variant` permutations covering the same branch, and obvious duplicates within the deliverable. Preserve one representative test per distinct `spec_or_bugfix` behavioral contract (even when an overlap flag is present) and all `architecture` invariants. Leave global cross-deliverable deduplication and compression for the final branch pass. Leave production lines untouched. If you change any file, run the acceptance command with `run_oracle` before answering.".to_string(),
    );
    lines.join("\n")
}

pub(super) fn build_branch_trim_prompt(
    diff_base: &str,
    changed_tests: &[(String, bool)],
    acceptance_commands: &[String],
    reported: &[(String, ReportedTest)],
    prev_pass: Option<usize>,
) -> String {
    let mut lines = match prev_pass {
        None => vec![
            "Mode: branch (global deduplication and compression at the end of the build)"
                .to_string(),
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
    match prev_pass {
        None => push_changed_test_files(
            &mut lines,
            "Changed test files on this branch:",
            changed_tests,
        ),
        Some(prev) => push_changed_test_files(
            &mut lines,
            &format!("Changed test files since branch trim #{prev}:"),
            changed_tests,
        ),
    }
    push_reported_tests(&mut lines, reported);
    lines.push(String::new());
    match prev_pass {
        None => lines.push(
            "First inspect the actual `git diff` hunks across every changed test file on this branch (including inline test files; do not stop at `git diff --stat`). Never change, merge, or remove a `required_guard` test, whatever its kind or other flags. Deduplicate across deliverables and layers: keep the full input matrix in the inner unit/logic layer, and in outer adapter/integration/runner layers keep only the wiring contract (typically one nominal case and one error or boundary case), removing `layer_mirror` matrices. Remove remaining `characterization` or `one_off` checks, and `preexisting_guard` tests only when they exclusively guard unchanged preexisting behavior. Collapse fragmented micro-tests and verbose repetitive tests for the same contract family into compact table-driven tests or local helpers, preserving one representative case per distinct branch, boundary, or error path, and hoist or drop repeated `defensive_boilerplate` checks of untouched unrelated state. Preserve changed `spec_or_bugfix` coverage (even when an overlap flag is present) and `architecture` invariants. Leave production lines untouched. If you change any file, run every verification command listed above with `run_oracle` before answering.".to_string(),
        ),
        Some(prev) => lines.push(format!(
            "First inspect the actual `git diff {diff_base}..HEAD` hunks for the test file(s) changed since branch trim #{prev} (including inline test files; do not stop at `git diff --stat`, and do not re-review unchanged files already trimmed in earlier passes). Never change, merge, or remove a `required_guard` test, whatever its kind or other flags. Check only the other new test hunks for duplication against existing tests in the branch, `layer_mirror` matrices, `characterization` or `one_off` leftovers, `preexisting_guard` tests that exclusively guard unchanged behavior, repeated `defensive_boilerplate` assertions, or verbose repetition that can be compacted to one representative case per distinct branch, boundary, or error path. Preserve changed `spec_or_bugfix` coverage (even when an overlap flag is present) and `architecture` invariants. Leave production lines untouched. If you change any file, run every verification command listed above with `run_oracle` before answering."
        )),
    }
    lines.join("\n")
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
    let prev_head = head_commit();
    match git_commit_trim(req.scope, req.commit_title, body, changed) {
        Ok(true) => {
            let new_head = head_commit();
            let harness_dir = project_harness_dir()?;
            run::advance_outline_commits(&harness_dir, &prev_head, &new_head)?;
            if let Some(target) = req.note_target {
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

fn lost_guards(project: &Path, pre_head: &str, changed: &[String]) -> Result<Vec<String>> {
    let guards = required_guards(&project_harness_dir()?)?;
    let mut lost = vec![];
    for file in changed {
        let before = git_show_at(pre_head, file).unwrap_or_default();
        let after = std::fs::read_to_string(project.join(file)).ok();
        lost.extend(changed_guards(&guards, file, &before, after.as_deref()));
    }
    Ok(lost)
}

async fn run_trim_session(
    config: &AppContext,
    req: TrimRequest<'_>,
    abort_signal: &AbortSignal,
) -> Result<TrimOutcome> {
    let _subject_guard = SubjectGuard::set(&req.log_subject);
    let project = config.project()?;
    let (pre_head, pre_untracked) = {
        let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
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
            let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
            if head_commit() == pre_head {
                let changed = working_tree_changed_files();
                revert_trim_edits(&project, &changed, &pre_untracked);
            }
            return Err(err);
        }
    };

    // Hold WORKTREE across verification, revert, commit, and HEAD capture so concurrent lanes cannot interleave.
    let _worktree = crate::infra::harness::board::lock::WORKTREE.write().await;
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
    let bad = disallowed_trim_paths(&project, &pre_head, &changed);
    if !bad.is_empty() {
        revert_trim_edits(&project, &changed, &pre_untracked);
        let msg = format!(
            "PenTrim reverted for {}: non-test code modified ({})",
            req.label,
            bad.join(", ")
        );
        say!(Warning, "{msg}");
        note(config, "trim_reverted", &msg);
        return Ok(TrimOutcome::Skipped);
    }

    let lost = lost_guards(&project, &pre_head, &changed)?;
    if !lost.is_empty() {
        revert_trim_edits(&project, &changed, &pre_untracked);
        let msg = format!(
            "PenTrim reverted for {}: required guard changed ({})",
            req.label,
            lost.join(", ")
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
    let changed_since_base = diff_status_since(&base).unwrap_or_default();
    let changed_tests = trim_target_files(&base, &changed_since_base);
    let changed_test_paths: Vec<String> = changed_tests.iter().map(|(p, _)| p.clone()).collect();
    let reported = collect_reported_tests(dir, Some(id));
    if !should_trim_deliverable(&reported, &changed_test_paths) {
        note(config, "trim_skipped", &format!("{id}: no tests to review"));
        return Ok(());
    }
    let prompt = with_numstat_budget(
        build_trim_prompt(deliverable, &base, &changed_tests, &reported),
        &base,
        config,
    );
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
) -> Option<(String, usize, Option<usize>, Vec<DiffEntry>)> {
    let (diff_base, pass, prev_pass) = {
        let saved = BranchTrimState::load(dir);
        match plan_branch_trim(saved.as_ref(), base, current_head) {
            BranchTrimPlan::AlreadyTrimmed => return None,
            BranchTrimPlan::Run {
                diff_base,
                pass,
                prev_pass,
            } => (diff_base, pass, prev_pass),
        }
    };
    match diff_status_since(&diff_base) {
        Some(files) => Some((diff_base, pass, prev_pass, files)),
        None if prev_pass.is_some() => {
            // Saved head may no longer be an ancestor (e.g. rebase): fall back to full base.
            let files = diff_status_since(base).unwrap_or_default();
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

/// Runs `PenTrim` across the whole branch at the end of the build (global deduplication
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
    let project = dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let dirty_files = working_tree_changed_files();
    let dirty_tests = working_tree_has_trim_changes(&project, &dirty_files);
    let changed_tests = trim_target_files(&diff_base, &changed_since_base);
    let changed_test_paths: Vec<String> = changed_tests.iter().map(|(p, _)| p.clone()).collect();
    if prev_pass.is_some() && changed_tests.is_empty() && !dirty_tests {
        if !current_head.is_empty()
            && let Some(mut state) = BranchTrimState::load(dir)
        {
            state.head = current_head;
            state.save(dir)?;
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
    if prev_pass.is_none() && !should_trim_deliverable(&reported, &changed_test_paths) {
        skip_branch_trim(config, 1, "branch: no tests to deduplicate or compress");
        return Ok(true);
    }
    let verify_deliverables = dedup_verify_deliverables(dir);
    let acceptance_commands = branch_acceptance_commands(&verify_deliverables);
    if acceptance_commands.is_empty() {
        skip_branch_trim(config, pass, "branch: no acceptance command available");
        return Ok(true);
    }
    let prompt = format_branch_trim_prompt(
        config,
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
                let state = BranchTrimState {
                    head: locked_head,
                    pass,
                };
                state.save(dir)?;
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
        use crate::infra::harness::board::run::TestFlag;

        assert!(!should_trim_deliverable(&[], &[]));
        assert!(should_trim_deliverable(&[], &["src/foo/tests.rs".into()]));
        let non_isolated_inline = vec![(
            "T-1".into(),
            ReportedTest {
                file: "src/foo.py".into(),
                name: "t".into(),
                kind: TestKind::Characterization,
                change: crate::infra::harness::board::run::TestChange::New,
                flags: Vec::new(),
                note: String::new(),
            },
        )];
        assert!(!should_trim_deliverable(&non_isolated_inline, &[]));
        let isolated_inline = vec![(
            "T-1".into(),
            ReportedTest {
                file: "src/foo.rs".into(),
                name: "t".into(),
                kind: TestKind::Characterization,
                change: crate::infra::harness::board::run::TestChange::New,
                flags: vec![TestFlag::PreexistingGuard],
                note: String::new(),
            },
        )];
        assert!(should_trim_deliverable(&isolated_inline, &[]));
        let test_file = vec![(
            "T-1".into(),
            ReportedTest {
                file: "src/foo/tests.rs".into(),
                name: "t".into(),
                kind: TestKind::Characterization,
                change: crate::infra::harness::board::run::TestChange::New,
                flags: Vec::new(),
                note: String::new(),
            },
        )];
        assert!(should_trim_deliverable(&test_file, &[]));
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
                    flags: Vec::new(),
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
                    flags: Vec::new(),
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
        use crate::infra::harness::board::run::TestFlag;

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
                    flags: vec![TestFlag::PreexistingGuard, TestFlag::DefensiveBoilerplate],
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
                    flags: Vec::new(),
                    note: String::new(),
                },
            ),
            (
                "T-4".into(),
                ReportedTest {
                    file: "src/app.py".into(),
                    name: "py_inline".into(),
                    kind: TestKind::Characterization,
                    change: crate::infra::harness::board::run::TestChange::New,
                    flags: Vec::new(),
                    note: String::new(),
                },
            ),
        ];
        let prompt = build_trim_prompt(
            &d,
            "abc123",
            &[
                ("src/ui/tui/input/tests/keys.rs".into(), false),
                ("src/ui/tui/terminal.rs".into(), true),
            ],
            &reported,
        );
        assert!(prompt.contains("Mode: deliverable (pure pruning)"));
        assert!(prompt.contains("abc123..HEAD"));
        assert!(prompt.contains("[T-2] `characterization`"));
        assert!(prompt.contains("src/ui/tui/input/tests/keys.rs::old_contract"));
        assert!(prompt.contains("flags: preexisting_guard, defensive_boilerplate"));
        assert!(prompt.contains("already passed on base"));
        assert!(prompt.contains("inline tests only — production lines are read-only"));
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
    fn parse_name_status_z_handles_renames_copies_deletes_and_modifications() {
        let raw = "M\0src/a.rs\0D\0src/deleted.rs\0R100\0src/old.rs\0src/new.rs\0C090\0src/orig.rs\0src/copy.rs\0";
        let parsed = parse_name_status_z(raw);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].path, "src/a.rs");
        assert!(!parsed[0].deleted);
        assert_eq!(parsed[0].old_path, None);
        assert_eq!(parsed[1].path, "src/deleted.rs");
        assert!(parsed[1].deleted);
        assert_eq!(parsed[2].path, "src/new.rs");
        assert_eq!(parsed[2].old_path.as_deref(), Some("src/old.rs"));
        assert_eq!(parsed[2].base_path(), "src/old.rs");
        assert_eq!(parsed[3].path, "src/copy.rs");
        assert_eq!(parsed[3].old_path, None);
    }

    #[test]
    fn build_branch_trim_prompt_sets_branch_mode_and_commands() {
        let prompt = build_branch_trim_prompt(
            "dev",
            &[
                ("src/ui/tui/input/tests.rs".into(), false),
                ("src/ui/tui/terminal.rs".into(), true),
            ],
            &["cargo test".into()],
            &[],
            None,
        );
        assert!(prompt.contains("Mode: branch (global deduplication and compression"));
        assert!(prompt.contains("`dev..HEAD`"));
        assert!(prompt.contains("- `cargo test`"));
        assert!(prompt.contains("src/ui/tui/input/tests.rs"));
        assert!(prompt.contains("`src/ui/tui/terminal.rs` [inline tests only"));
        assert!(prompt.contains("Deduplicate across deliverables and layers"));
        assert!(prompt.contains("one representative case per distinct branch, boundary, or error"));
        assert!(!prompt.contains("without dropping any asserted case"));

        let inc = build_branch_trim_prompt(
            "d392fdab",
            &[("src/ui/tui/view/tests.rs".into(), false)],
            &["cargo test".into()],
            &[],
            Some(1),
        );
        assert!(inc.contains("incremental follow-up after branch trim #1"));
        assert!(inc.contains("`d392fdab..HEAD`"));
        assert!(inc.contains("Changed test files since branch trim #1:"));
        assert!(inc.contains("do not re-review unchanged files"));
        assert!(!inc.contains("without dropping any asserted case"));
    }

    #[test]
    fn plan_branch_trim_skips_same_head_and_runs_incremental_after_new_commits() {
        assert_eq!(
            plan_branch_trim(None, "dev", "aaa"),
            BranchTrimPlan::Run {
                diff_base: "dev".into(),
                pass: 1,
                prev_pass: None,
            }
        );

        let saved = BranchTrimState {
            head: "aaa".into(),
            pass: 1,
        };
        assert_eq!(
            plan_branch_trim(Some(&saved), "dev", "aaa"),
            BranchTrimPlan::AlreadyTrimmed
        );
        assert_eq!(
            plan_branch_trim(Some(&saved), "dev", "bbb"),
            BranchTrimPlan::Run {
                diff_base: "aaa".into(),
                pass: 2,
                prev_pass: Some(1),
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

    #[test]
    fn numstat_budget_reports_configured_ratios_and_modules() {
        use crate::domain::config::settings::TestRatioSettings;

        let numstat = "100\t10\tsrc/ui/tui/input/keys.rs\0\
                       120\t0\tsrc/ui/tui/input/tests.rs\0\
                       20\t5\tsrc/ui/tui/runner/ui_loop.rs\0\
                       90\t0\tsrc/ui/tui/runner/tests.rs\0";
        let out = format_numstat_budget_from_z(
            numstat,
            TestRatioSettings {
                ratio_target: 1.0,
                ratio_max: 1.5,
            },
        );
        assert!(out.contains("target: 1.0x, max: 1.5x"), "out: {out}");
        assert!(
            out.contains("ratio: 1.75x — above 1.5x ceiling"),
            "out: {out}"
        );
        assert!(
            out.contains("`src/ui/tui/runner`: prod +20/-5, tests +90/-0 (4.50x)"),
            "out: {out}"
        );
        assert!(out.contains("Always prune dev-only"), "out: {out}");
    }

    #[test]
    fn test_ratio_settings_and_heavy_setup_flag_validate() {
        use crate::domain::config::settings::TestRatioSettings;
        use crate::infra::harness::board::run::TestFlag;

        assert!(TestRatioSettings::default().check().is_ok());
        assert!(
            TestRatioSettings {
                ratio_target: 2.0,
                ratio_max: 1.5,
            }
            .check()
            .is_err()
        );
        assert!(
            TestRatioSettings {
                ratio_target: -1.0,
                ratio_max: 1.5,
            }
            .check()
            .is_err()
        );
        assert_eq!(
            TestFlag::parse("heavy_setup").unwrap(),
            TestFlag::HeavySetup
        );
        assert_eq!(TestFlag::HeavySetup.as_str(), "heavy_setup");

        // Zero-production diff still flags ceiling breach.
        let test_only = "40\t0\tsrc/ui/tui/runner/tests.rs\0";
        let out = format_numstat_budget_from_z(test_only, TestRatioSettings::default());
        assert!(
            out.contains("(tests only — above 1.5x ceiling)"),
            "out: {out}"
        );
        assert!(
            out.contains("`src/ui/tui/runner`: prod +0/-0, tests +40/-0 (tests only)"),
            "out: {out}"
        );
    }
}
