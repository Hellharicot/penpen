use super::helpers::{approval, log_auto_approved, log_tool_event, str_argument};
use crate::base::AbortSignal;
use crate::domain::client::ToolCall;
use crate::domain::config::settings::AskBefore;
use crate::domain::harness::decision::Decision as CommitDecision;
use crate::domain::ui_port::say;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::control::parse_reported_tests;
use crate::infra::harness::agents::outline::check_scope;
use crate::infra::harness::board::backlog::{BacklogTask, read_task};
use crate::infra::harness::board::run::{ReportedTest, TestKind};
use crate::infra::harness::board::state::load_state;
use crate::infra::harness::runtime::approval::ask_commit;
use crate::infra::harness::sandbox::code_check::{CodeCheck, check_code_in};
use crate::infra::harness::sandbox::oracle::verify_task;
use crate::infra::harness::sandbox::test_scope::is_test_file;
use crate::infra::harness::workspace::commit::task_scope;
use crate::infra::harness::workspace::git::{CommitType, conventional_subject, repo_root};
use crate::infra::harness::workspace::project::project_harness_dir;
use anyhow::{Context, Result};
use serde_json::{Value, json};

/// The tests of the developer have the same blind spots as the code, and those that an agent
/// chooses to run may not be all of them. Returns why the review cannot approve it yet, if so.
pub(super) fn check_review(context: &AppContext, call: &ToolCall) -> Result<Option<Value>> {
    if call.name != "finish_review" || str_argument(call, "verdict") != "APPROVED" {
        return Ok(None);
    }
    // When a global review will run at the end, the tester requirement is enforced there;
    // when `merge_after = "deliverable"`, each deliverable review is the only review and
    // requires the tester to have run a test.
    let has_global_review = context.settings.harness.read().reviews_branch();
    let reviewing =
        crate::infra::harness::board::run::reviewing_deliverable(&project_harness_dir()?)?;
    if reviewing.is_some() && has_global_review {
        return Ok(None);
    }
    if load_state(&project_harness_dir()?)?.tester_ran_tests {
        return Ok(None);
    }
    Ok(Some(json!({
        "error": "not approved: the tester has run no test in this review. Ask it with \
                  `ask_pentest` to try what the existing tests do not, objective by objective, \
                  then decide from its report."
    })))
}

/// Any oracle run by the tester counts, listed in `test_commands` or not: the allowlist only
/// spares the user from approving each command. A test that fails is a result: the reviewer
/// decides. One that ran no test is none.
pub(super) fn is_test_run(tool: &str, output: &Value) -> bool {
    tool == "run_oracle" && output["exit_code"].is_number() && output["no_tests_ran"].is_null()
}

/// Line-count split between production and test files for a task diff.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct TaskDiffStats {
    pub prod_added: usize,
    pub prod_deleted: usize,
    pub test_added: usize,
    pub test_deleted: usize,
}

impl TaskDiffStats {
    pub(super) fn is_empty(&self) -> bool {
        self.prod_added == 0
            && self.prod_deleted == 0
            && self.test_added == 0
            && self.test_deleted == 0
    }
}

const MAX_UNTRACKED_TELEMETRY_BYTES: u64 = 2 * 1024 * 1024;

pub(super) fn classify_numstat_z(
    numstat: &str,
    untracked_line_counts: &[(String, usize)],
) -> TaskDiffStats {
    let mut stats = TaskDiffStats::default();
    let mut add = |path: &str, added: usize, deleted: usize| {
        if is_test_file(path) {
            stats.test_added += added;
            stats.test_deleted += deleted;
        } else {
            stats.prod_added += added;
            stats.prod_deleted += deleted;
        }
    };
    for entry in numstat.split('\0').filter(|e| !e.is_empty()) {
        let mut parts = entry.splitn(3, '\t');
        let (Some(a), Some(d), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(added), Ok(deleted)) = (a.parse::<usize>(), d.parse::<usize>()) else {
            continue;
        };
        add(path, added, deleted);
    }
    for (path, lines) in untracked_line_counts {
        add(path, *lines, 0);
    }
    stats
}

pub(super) fn task_diff_warnings(stats: &TaskDiffStats, commit_type: CommitType) -> Vec<String> {
    let mut warnings = Vec::new();
    if stats.prod_added == 0
        && stats.prod_deleted == 0
        && stats.test_added > 0
        && commit_type != CommitType::Test
    {
        warnings.push(format!(
            "Task diff changes only test files (+{}/-{}) with commit type `{}`.",
            stats.test_added,
            stats.test_deleted,
            commit_type.as_str()
        ));
    }
    if stats.test_deleted > stats.test_added {
        warnings.push(format!(
            "Net test lines deleted: +{} / -{} test lines.",
            stats.test_added, stats.test_deleted
        ));
    }
    warnings
}

fn count_text_lines(path: &std::path::Path) -> Option<usize> {
    use std::io::Read;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_UNTRACKED_TELEMETRY_BYTES {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 8192];
    let mut lines = 0usize;
    let mut saw_byte = false;
    let mut last_byte = b'\n';
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        if buf[..n].contains(&0) {
            return None;
        }
        saw_byte = true;
        lines += buf[..n].iter().filter(|&&b| b == b'\n').count();
        last_byte = buf[n - 1];
    }
    if saw_byte && last_byte != b'\n' {
        lines += 1;
    }
    Some(lines)
}

fn collect_task_diff_stats() -> Result<Option<TaskDiffStats>> {
    let (ok, numstat, _) =
        crate::infra::sys::git::git(&["diff", "--numstat", "--no-renames", "-z", "HEAD"])?;
    if !ok {
        return Ok(None);
    }
    let mut untracked = Vec::new();
    let (ok_u, list, _) =
        crate::infra::sys::git::git(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    if ok_u {
        let root = repo_root()?;
        for rel in list.split('\0').filter(|l| !l.is_empty()) {
            if let Some(lines) = count_text_lines(&root.join(rel)) {
                untracked.push((rel.to_string(), lines));
            }
        }
    }
    let stats = classify_numstat_z(&numstat, &untracked);
    if stats.is_empty() {
        return Ok(None);
    }
    Ok(Some(stats))
}

fn record_task_diff_telemetry(
    context: &AppContext,
    call: &ToolCall,
    task_id: &str,
    commit_type: CommitType,
    reported_tests: &[ReportedTest],
) -> Vec<String> {
    let mut warnings = Vec::new();
    let one_off_count = reported_tests
        .iter()
        .filter(|t| t.kind == TestKind::OneOff)
        .count();
    if one_off_count > 0 {
        warnings.push(format!(
            "Reported {one_off_count} `one_off` test(s): transient checks belong in the oracle and should be removed before merge."
        ));
    }
    if let Ok(Some(stats)) = collect_task_diff_stats() {
        let mut detail = json!({
            "task_id": task_id,
            "type": commit_type.as_str(),
            "prod_added": stats.prod_added,
            "prod_deleted": stats.prod_deleted,
            "test_added": stats.test_added,
            "test_deleted": stats.test_deleted,
        });
        if !reported_tests.is_empty() {
            let count = |kind: TestKind| reported_tests.iter().filter(|t| t.kind == kind).count();
            detail["classified_tests"] = json!({
                "spec_or_bugfix": count(TestKind::SpecOrBugfix),
                "characterization": count(TestKind::Characterization),
                "architecture": count(TestKind::Architecture),
                "one_off": one_off_count,
            });
        }
        log_tool_event(context, "task_diff_stats", call, &detail.to_string());
        warnings.extend(task_diff_warnings(&stats, commit_type));
    }
    for warning in &warnings {
        say!(Warning, "{task_id}: {warning}");
        log_tool_event(context, "test_bloat_warning", call, warning);
    }
    warnings
}

/// Its row in the log says how long the developer waited.
async fn logged_check(
    context: &AppContext,
    call: &ToolCall,
    project: &std::path::Path,
    env: Vec<(String, String)>,
    abort_signal: Option<AbortSignal>,
) -> Result<CodeCheck> {
    let start = std::time::Instant::now();
    let check = check_code_in(&context.settings, project, env, abort_signal).await?;
    if !check.commands.is_empty() {
        let event = match check.failure {
            Some(_) => "code_check_failed",
            None => "code_check_passed",
        };
        let elapsed = start.elapsed().as_millis();
        let detail = format!("{elapsed}ms: {}", check.commands.join(", "));
        log_tool_event(context, event, call, &detail);
    }
    Ok(check)
}

/// Why the task cannot be committed, if so: the code check first, as it is faster, then the
/// success command, unless it runs later.
async fn verify_code(
    context: &AppContext,
    call: &ToolCall,
    task: &BacklogTask,
    can_defer: bool,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    let project = std::env::current_dir().context("Unable to read current directory")?;
    let check = logged_check(context, call, &project, vec![], abort_signal.clone()).await?;
    if check.failure.is_some() {
        return Ok(Some(refuse_broken_code(&task.id, &check)));
    }
    if can_defer {
        return Ok(None);
    }
    verify_task(&context.settings, &project, task, abort_signal).await
}

fn refuse_broken_code(task_id: &str, check: &CodeCheck) -> Value {
    let mut refusal = check.describe();
    let command = refusal["command"].as_str().unwrap_or_default();
    let error = format!(
        "{task_id} is not done, and nothing is committed: `{command}` fails. Fix what it reports, \
         then report again. If the cause is not in your changes, report the task as `blocked` \
         with that cause."
    );
    refusal["error"] = error.into();
    refusal
}

/// Serializes compile checks and oracle runs across concurrent `PenTest` copies so parallel
/// test authoring never spawns multiple `rustc`/test suites at once.
pub(super) static TESTER_BUILD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The tool of the developer before it reports, or of a tester inside its copy before running
/// its test suite once.
pub(super) async fn run_check(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    let copy = crate::infra::harness::agents::tester_turn::current_copy(context)?;
    if copy.as_ref().is_some_and(|v| v.author_only()) {
        return Ok(Some(json!({
            "exit_code": 1,
            "error": "Author-only pass: do not compile or run tests during Build. Finish writing your tests and report what you wrote."
        })));
    }
    let _tester_build_guard = if copy.is_some() {
        Some(TESTER_BUILD_LOCK.lock().await)
    } else {
        None
    };
    let (project, env) = match &copy {
        Some(copy) => (copy.root().to_path_buf(), copy.env()),
        None => (
            std::env::current_dir().context("Unable to read current directory")?,
            vec![],
        ),
    };
    let check = logged_check(context, call, &project, env, abort_signal).await?;
    Ok(Some(check.describe()))
}

fn can_defer_oracle(
    settings: &crate::domain::config::settings::Settings,
    project: &std::path::Path,
    task: &BacklogTask,
) -> bool {
    let harness = settings.harness.read();
    harness.async_oracle
        && !task.validation_only
        && !task.success_command().trim().is_empty()
        && crate::infra::tools::command_policy::CommandPolicy::new(&harness, project)
            .and_then(|v| v.with_dotfiles().check(task.success_command()))
            .is_ok()
}

/// An agent saying that a task is done is not enough. Returns `(refusal, warnings)`.
pub(super) async fn check_report(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<(Option<Value>, Vec<String>)> {
    if call.name != "report_task" || str_argument(call, "status") != "done" {
        return Ok((None, Vec::new()));
    }
    // Before running the tests for nothing.
    let commit_type = CommitType::parse(str_argument(call, "type"))?;
    let reported_tests = parse_reported_tests(&call.arguments, false)?;
    let task = read_task(&project_harness_dir()?, str_argument(call, "task_id"))?;
    if let Some(refusal) = check_scope(&task)? {
        let files = refusal["outside_outline"].to_string();
        say!(
            Failed,
            "{} changed files outside its outline: {files}",
            task.id
        );
        log_tool_event(context, "outside_outline", call, &files);
        return Ok((Some(refusal), Vec::new()));
    }
    let project = std::env::current_dir().context("Unable to read current directory")?;
    let settings = &context.settings;
    let can_defer = can_defer_oracle(settings, &project, &task);
    let refusal = verify_code(context, call, &task, can_defer, abort_signal.clone()).await?;
    if refusal.is_some() {
        return Ok((refusal, Vec::new()));
    }
    let warnings =
        record_task_diff_telemetry(context, call, &task.id, commit_type, &reported_tests);
    if approval(context) == AskBefore::Merge {
        return Ok((None, warnings));
    }
    if !crate::infra::harness::workspace::git::is_git_dirty()? {
        return Ok((None, warnings));
    }
    let mode = context.settings.auto_mode();
    if mode.auto_approves_commits() {
        say!(Dim, "Auto-approved ({}): commit {}.", mode.badge(), task.id);
        log_auto_approved(context, "commit", &task.id, mode);
        return Ok((None, warnings));
    }
    let title = match str_argument(call, "title").trim() {
        "" => &task.title,
        title => title,
    };
    let dir = project_harness_dir()?;
    let message = conventional_subject(commit_type, &task_scope(&dir, &task), title);
    let decision = ask_commit(&context.settings, &repo_root()?, &message, true).await?;
    crate::infra::harness::workspace::stamp::record_approval(
        &dir,
        &task.id,
        approval(context),
        &decision,
    )?;
    match decision {
        CommitDecision::Commit {
            is_changed: false, ..
        } => Ok((None, warnings)),
        CommitDecision::Commit {
            is_changed: true, ..
        } => {
            say!(Next, "You changed files: checking again.");
            let refusal = verify_code(context, call, &task, false, abort_signal).await?;
            let warnings = if refusal.is_none() {
                record_task_diff_telemetry(context, call, &task.id, commit_type, &reported_tests)
            } else {
                warnings
            };
            Ok((
                refusal.map(|mut refusal| {
                    refusal["user"] = "The user also changed files: keep their changes.".into();
                    refusal
                }),
                warnings,
            ))
        }
        CommitDecision::SendBack(text) => Ok((
            Some(json!({
                "error": "not committed: the user wants changes. Make them, then report again",
                "user_feedback": text,
            })),
            Vec::new(),
        )),
        CommitDecision::Stop => {
            if let Some(signal) = abort_signal {
                signal.set_ctrlc();
            }
            Ok((
                Some(json!({"error": "not committed: the user stopped here"})),
                Vec::new(),
            ))
        }
    }
}
