use super::checks::is_test_run;
use super::helpers::{
    approval, base_branch, can_use_run_write, current_pilot, danger_banner, error_output,
    log_auto_approved, log_tool_event, print_intervention_banner, rewrite_dotfile_error,
    str_argument, to_output,
};
use crate::base::icons::{ACCEPT, COMMENT, REFUSE, WARNING};
use crate::base::{AbortSignal, IS_STDIN_TERMINAL, create_abort_signal};
use crate::domain::client::ToolCall;
use crate::domain::config::settings::AskBefore;
use crate::domain::conversation::editor::{Proposal, ask_editor};
use crate::domain::ui_port::{choose, say};
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::control::eval_control_tool_in;
use crate::infra::harness::agents::delegate::eval_delegate_tool;
use crate::infra::harness::agents::tester_turn::current_copy;
use crate::infra::harness::board::state::set_tester_ran_tests;
use crate::infra::harness::runtime::approval::{
    MAX_DIFF_LINES, REFUSED, ReplPrompter, UserPrompter, ask_comment, ask_edit, print_diff,
    printable, tell_refused,
};
use crate::infra::harness::runtime::routing::Caller;
use crate::infra::harness::sandbox::test_guard::refuse_guard_changes;
use crate::infra::harness::sandbox::test_scope::{edit_adds_tests, undo_changes};
use crate::infra::harness::sandbox::tester::TesterCopy;
use crate::infra::harness::workspace::git::BranchGuard;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::tools::checking::run_checking_command;
use crate::infra::tools::command_runner::Job;
use crate::infra::tools::edit::{Edit, is_ignored, risk};
use crate::infra::tools::lsp::prepare_rename;
use crate::infra::tools::shell::{Decision, decide, names_branch, run_command, touches_git_branch};
use crate::infra::tools::snapshot::Snapshot;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::Path;
use tokio::task::spawn_blocking;

pub(super) async fn edit(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    if let Some(copy) = current_copy(context)? {
        return edit_copy(&copy, call);
    }
    let project = context.project()?;
    let edit = Edit::prepare(&project, &call.name, &call.arguments)?;
    if current_pilot(context).as_deref() == Some("PenTrim") && !trim_edit_allowed(&project, &edit) {
        bail!(
            "PenTrim may only edit or delete test files, or edit existing isolated inline test sections without changing production code."
        );
    }
    if current_pilot(context).as_deref() == Some("PenTrim") {
        refuse_guard_changes(&project_harness_dir()?, &project, &edit)?;
    }
    let refusal = match &context.editor {
        Some(editor) => ask_editor(editor, edit.proposal(), abort_signal.as_ref()).await,
        None => {
            let diff = edit.describe()?;
            let danger = edit.danger();
            let sensitive = edit.sensitive_risk();
            ask_change(context, &diff, danger, sensitive).await
        }
    };
    if let Some(refusal) = refusal {
        return Ok(refusal);
    }
    Ok(json!({"output": edit.apply()?}))
}

/// Whether `PenTrim` is allowed to apply `edit`: existing dedicated test files may be edited or
/// deleted, and existing source files with isolated inline test sections may be edited only inside
/// those sections. New files may never be created.
fn trim_edit_allowed(project: &Path, edit: &Edit) -> bool {
    use crate::infra::harness::sandbox::test_scope::{is_test_file, only_changes_tests};

    match edit.proposed_text() {
        Some((rel_path, after)) => {
            let Ok(original) = std::fs::read_to_string(project.join(rel_path)) else {
                return false;
            };
            only_changes_tests(rel_path, Some(&original), after)
        }
        None => edit.target_paths().into_iter().all(is_test_file),
    }
}

/// Nothing to ask: nothing of the user's is there.
fn edit_copy(copy: &TesterCopy, call: &ToolCall) -> Result<Value> {
    let edit = Edit::prepare(copy.root(), &call.name, &call.arguments)?;
    if !edit_adds_tests(&edit, copy.original())? {
        bail!(
            "You may only add tests: no line of the branch changes, nor of its tests. Add a file \
             or a test next to them. If the program or a test is wrong, do not fix it: report it, \
             with a test that fails if possible"
        );
    }
    let warning = tester_rust_harness_warning(copy, &edit);
    print_diff(&edit.describe()?, MAX_DIFF_LINES);
    let mut output = json!({"output": edit.apply()?});
    if matches!(call.name.as_str(), "write_file" | "edit_file")
        && let Some(path) = call.arguments.get("path").and_then(Value::as_str)
    {
        copy.record_authored_path(Path::new(path));
    }
    if let Some(warning) = warning {
        output["warning"] = warning.into();
    }
    Ok(output)
}

fn tester_rust_harness_warning(copy: &TesterCopy, edit: &Edit) -> Option<String> {
    let (name, after) = edit.proposed_text()?;
    if !name.ends_with(".rs") {
        return None;
    }
    let before = copy
        .original()
        .read(name)
        .ok()
        .flatten()
        .unwrap_or_default();
    rust_harness_warning_for(copy.root(), name, &before, after)
}

fn rust_harness_warning_for(root: &Path, name: &str, before: &str, after: &str) -> Option<String> {
    let existing: std::collections::HashSet<&str> = before.lines().map(str::trim).collect();
    let mut has_path_shim = false;
    let mut has_unsafe = false;
    for line in after.lines().map(str::trim) {
        if line.is_empty() || line.starts_with("//") || existing.contains(line) {
            continue;
        }
        if is_path_attribute(line) {
            has_path_shim = true;
        }
        if contains_unsafe_keyword(line) {
            has_unsafe = true;
        }
    }
    let mut notes = Vec::new();
    if has_path_shim {
        notes.push(
            "avoid `#[path = \"../src/...\"]` shims; prefer normal unit/integration tests using the crate's own API",
        );
    }
    if has_unsafe && cargo_denies_unsafe(root, name) {
        notes.push(
            "`Cargo.toml` denies `unsafe_code`; avoid `unsafe` test harnesses (e.g. `forkpty`) and report terminal-only checks as manual verification",
        );
    }
    (!notes.is_empty()).then(|| notes.join("; "))
}

fn is_path_attribute(line: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains("#[path=") || compact.contains("#![path=")
}

fn contains_unsafe_keyword(line: &str) -> bool {
    line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| word == "unsafe")
}

fn cargo_denies_unsafe(root: &Path, rel_file: &str) -> bool {
    let start = root.join(rel_file);
    let mut dir = start.parent();
    while let Some(current) = dir {
        if !current.starts_with(root) {
            break;
        }
        if manifest_denies_unsafe(&current.join("Cargo.toml")) {
            return true;
        }
        if current == root {
            break;
        }
        dir = current.parent();
    }
    false
}

fn manifest_denies_unsafe(path: &Path) -> bool {
    let Ok(toml) = std::fs::read_to_string(path) else {
        return false;
    };
    toml.lines().any(|line| {
        let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        compact.starts_with("unsafe_code=\"deny\"")
            || compact.starts_with("unsafe_code=\"forbid\"")
            || compact.starts_with("unsafe_code='deny'")
            || compact.starts_with("unsafe_code='forbid'")
    })
}

/// Shows a change. Asks too if the user wants to check each of them, or if Git could not undo
/// it. Returns the refusal, if any.
async fn ask_change(
    context: &AppContext,
    diff: &[String],
    danger: Option<String>,
    sensitive: Option<String>,
) -> Option<Value> {
    let mode = context.settings.auto_mode();
    if mode.auto_approves_dangerous() {
        print_diff(diff, MAX_DIFF_LINES);
        if let Some(why) = &sensitive {
            say!(
                Warning,
                "Auto-approved ({} — sensitive path): {}.",
                mode.badge(),
                printable(why)
            );
            log_auto_approved(context, "edit", why, mode);
        } else {
            say!(Dim, "Auto-approved ({}): file change.", mode.badge());
            log_auto_approved(context, "edit", "file change", mode);
        }
        return None;
    }
    if mode.auto_approves_edits() && sensitive.is_none() {
        print_diff(diff, MAX_DIFF_LINES);
        say!(Dim, "Auto-approved ({}): file change.", mode.badge());
        log_auto_approved(context, "edit", "file change", mode);
        return None;
    }
    if danger.is_none() && approval(context) != AskBefore::Edit {
        print_diff(diff, MAX_DIFF_LINES);
        return None;
    }
    let danger = danger.map(|v| danger_banner(&printable(&v)));
    let message = format!("wants to change files.{}", danger.unwrap_or_default());
    let Some(_turn) = crate::infra::harness::runtime::turns::turn_async("A change to files").await
    else {
        return Some(json!({"error": REFUSED}));
    };
    print_intervention_banner(context, &message);
    ask_edit(diff).await
}

pub(super) async fn rename(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let project = context.project()?;
    let signal = abort_signal.clone();
    let has_run_write = can_use_run_write(context);
    let rename = prepare_rename(&context.settings, &project, &call.arguments, signal)
        .await
        .map_err(|err| rewrite_dotfile_error(err, has_run_write))?;
    let ignored = rename.files().into_iter().find(|v| is_ignored(&project, v));
    let danger = ignored.map(|v| format!("Git does not track {v:?}, and cannot undo this"));
    let lines: Vec<_> = rename.describe().lines().map(|v| v.to_string()).collect();
    let refusal = match &context.editor {
        Some(editor) => {
            let root = project.canonicalize()?;
            let proposal = Proposal::Change {
                details: rename.describe(),
                paths: rename.files().into_iter().map(Path::to_path_buf).collect(),
                risk: danger.or_else(|| risk(&root, &rename.files())),
            };
            ask_editor(editor, proposal, abort_signal.as_ref()).await
        }
        None => {
            let root = project.canonicalize()?;
            let sensitive = danger.clone().or_else(|| risk(&root, &rename.files()));
            ask_change(context, &lines, danger, sensitive).await
        }
    };
    if let Some(refusal) = refusal {
        return Ok(refusal);
    }
    Ok(json!({"output": rename.apply()?}))
}

pub(super) fn eval_control(call: &ToolCall) -> Value {
    let Ok(dir) = project_harness_dir() else {
        return json!({"error": format!("Unable to evaluate control tool `{}`", call.name)});
    };
    eval_control_tool_in(&dir, &mut ReplPrompter, &call.name, &call.arguments)
        .unwrap_or_else(|err| error_output(&err))
}

/// CTRL+C stops the sub-agent only, so it gets a signal of its own. The user then tells
/// the pilot how to go on, or stops it too.
pub(super) async fn delegate(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Value {
    let signal = create_abort_signal();
    let result = crate::infra::harness::runtime::routing::scope_caller(async {
        let caller = Caller::listen();
        let forward_abort = async {
            if let Some(ref outer) = abort_signal {
                crate::base::wait_abort_signal(outer).await;
                signal.set_ctrlc();
            }
            std::future::pending::<()>().await
        };
        let result = tokio::select! {
            res = eval_delegate_tool(context, &call.name, &call.arguments, Some(signal.clone())) => res,
            _ = forward_abort => unreachable!(),
        };
        let question = caller.take_question();
        (result, question)
    })
    .await;
    let (result, question) = result;
    if let (Ok(Some(output)), Some(question)) = (&result, question) {
        return json!({
            "agent": output["agent"],
            "question": question,
            "next": format!(
                "It waits for your answer: find it, then call `{}` again with the same \
                 arguments and `answer`.",
                call.name
            ),
        });
    }
    if abort_signal.as_ref().is_some_and(|s| s.aborted()) {
        return json!({"interrupted": "The user interrupted the turn."});
    }
    if result.is_ok() || !signal.aborted_ctrlc() {
        return to_output(result);
    }
    // Serialize interrupt prompts across concurrent delegates; if the first aborts the parent,
    // waiting siblings exit immediately instead of spawning duplicate blocking prompts.
    static INTERRUPT_PROMPT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let wait_abort = async {
        if let Some(ref outer) = abort_signal {
            crate::base::wait_abort_signal(outer).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let _prompt_guard = tokio::select! {
        guard = INTERRUPT_PROMPT.lock() => guard,
        () = wait_abort => return json!({"interrupted": "The user interrupted the turn."}),
    };
    if abort_signal.as_ref().is_some_and(|s| s.aborted()) {
        return json!({"interrupted": "The user interrupted the turn."});
    }
    let pilot = current_pilot(context).unwrap_or_default();
    crate::domain::ui_port::start_line();
    // Only those that work on a task keep a session.
    let is_kept = call.arguments["task_id"].is_string();
    let (kept, again) = match is_kept {
        true => ("its session is kept", "resumes its session"),
        false => ("nothing of it is kept", "starts over"),
    };
    say!(Paused, "sub-agent interrupted ({}), {kept}.", call.name);
    let question = format!("Message for {pilot} (Enter to stop it too):");
    let message = spawn_blocking(move || ReplPrompter.prompt(&question)).await;
    let mut output = json!({
        "interrupted": format!(
            "The user stopped the sub-agent. Calling `{}` again {again}.",
            call.name
        ),
    });
    match message {
        Ok(Ok(text)) if !text.trim().is_empty() => output["user_message"] = text.trim().into(),
        _ => {
            if let Some(signal) = abort_signal {
                signal.set_ctrlc();
            }
        }
    }
    output
}

fn author_only_shell_refusal(
    context: &AppContext,
    call: &ToolCall,
    copy: Option<&TesterCopy>,
    line: &str,
) -> Option<Value> {
    if !copy.is_some_and(TesterCopy::author_only) {
        return None;
    }
    if call.name != "run_oracle"
        && !matches_configured_test_command(&context.settings.harness.read().test_commands, line)
    {
        return None;
    }
    Some(json!({
        "exit_code": 1,
        "error": "Author-only pass: do not compile or run tests during Build. Finish writing your tests and report what you wrote."
    }))
}

fn matches_configured_test_command(test_commands: &[String], line: &str) -> bool {
    let trimmed = line.trim();
    test_commands.iter().any(|cmd| {
        let prefix = cmd.trim();
        !prefix.is_empty()
            && (trimmed == prefix
                || trimmed.starts_with(&format!("{prefix} "))
                || trimmed.contains(&format!("&& {prefix}"))
                || trimmed.contains(&format!("|| {prefix}"))
                || trimmed.contains(&format!("; {prefix}")))
    })
}

fn undo_tester_copy_changes(
    context: &AppContext,
    call: &ToolCall,
    copy: Option<&TesterCopy>,
) -> Result<Option<String>> {
    let undone = match copy {
        Some(copy) if call.name != "run_read" => Some(undo_changes(
            copy.original(),
            &Snapshot::take(copy.root())?,
        )?),
        _ => None,
    };
    let undone = undone.filter(|v| !v.is_empty()).map(|v| v.join(", "));
    if let Some(files) = &undone {
        say!(
            Warning,
            "PenTest may only add tests. Put back in its copy: {files}"
        );
        log_tool_event(context, "outside_tests", call, files);
    }
    Ok(undone)
}

fn record_shell_copy_output(
    call: &ToolCall,
    line: &str,
    copy: Option<&TesterCopy>,
    undone: Option<String>,
    output: &mut Value,
) -> Result<()> {
    if let Some(files) = undone {
        output["undone"] = format!(
            "{files}: put back as before, as you may only add tests. If the program is wrong \
             or incomplete, do not fix it: report it, with a test that fails if possible."
        )
        .into();
    }
    if let Some(copy) = copy
        && call.name == "run_oracle"
    {
        copy.record_run(line, output);
        if is_test_run(&call.name, output) {
            set_tester_ran_tests(&project_harness_dir()?, true)?;
        }
    }
    Ok(())
}

/// Serializes compile checks and oracle runs across concurrent `PenTest` copies so parallel
/// test authoring never spawns multiple `rustc`/test suites at once.
pub(super) static TESTER_BUILD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn eval_shell_command(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let line = str_argument(call, "command").to_string();
    let copy = current_copy(context)?;
    if let Some(refusal) = author_only_shell_refusal(context, call, copy.as_deref(), &line) {
        return Ok(refusal);
    }
    let project = context.project()?;
    let cwd = match &copy {
        Some(copy) => copy.root().to_path_buf(),
        None => project.clone(),
    };
    let env = copy.as_ref().map(|v| v.env()).unwrap_or_default();
    let decision = decide(&context.settings.harness.read(), &cwd, &call.name, &line);
    let mut warning = None;
    let (job, reason) = match decision {
        Decision::Run(plan) => (Ok(plan), None),
        Decision::Refuse(reason) => {
            let reason = if call.name == "run_read" {
                crate::infra::tools::dotfiles::read_refusal_message(
                    &reason,
                    can_use_run_write(context),
                )
            } else {
                reason
            };
            bail!("Command not run: {reason}");
        }
        Decision::Ask(reason) => {
            if call.name == "run_oracle" && line.contains(['|', ';']) {
                warning = Some(
                    "`|`, `||` and `;` can hide a failure: check the output, not only `exit_code`",
                );
            }
            (Err((line.clone(), cwd.clone())), Some(reason))
        }
    };
    if let Some(reason) = &reason {
        let refusal = match &context.editor {
            Some(editor) => {
                let proposal = Proposal::Command {
                    line: line.clone(),
                    cwd: cwd.clone(),
                    reason: reason.clone(),
                };
                ask_editor(editor, proposal, abort_signal.as_ref()).await
            }
            None => ask_authorization(context, call, &line, reason).await,
        };
        if let Some(refusal) = refusal {
            return Ok(refusal);
        }
    }
    let timeout_secs = call.arguments.get("timeout_secs").and_then(|v| v.as_u64());
    let guard = match call.name.as_str() {
        "run_read" => None,
        _ => base_branch(context).and_then(|base| BranchGuard::new(&project, &base)),
    };
    let settings = &context.settings;
    let job = match job {
        Ok(mut plan) => {
            plan.env = env;
            Job::Plan(plan)
        }
        Err((line, cwd)) => match context.editor {
            Some(_) => Job::unattended(line, cwd),
            None => Job::Approved { line, cwd, env },
        },
    };
    let _tester_build_guard = if copy.is_some() && call.name == "run_oracle" {
        Some(TESTER_BUILD_LOCK.lock().await)
    } else {
        None
    };
    let result = match call.name.as_str() {
        "run_oracle" => run_checking_command(settings, job, timeout_secs, abort_signal).await,
        _ => run_command(settings, job, timeout_secs, abort_signal).await,
    };
    let problem = guard.map(|v| v.restore()).transpose()?.flatten();
    if let Some(problem) = &problem {
        say!(Warning, "{problem}.");
    }
    let undone = undo_tester_copy_changes(context, call, copy.as_deref())?;
    let mut output = result?;
    record_shell_copy_output(call, &line, copy.as_deref(), undone, &mut output)?;
    if let Some(problem) = problem {
        output["error"] = problem.into();
    }
    if let Some(warning) = warning {
        output["warning"] = warning.into();
    }
    Ok(output)
}

/// Returns the refusal, if any. Only an explicit yes allows the command: without a TTY,
/// or if the menu is cancelled, the answer is no.
async fn ask_authorization(
    context: &AppContext,
    call: &ToolCall,
    line: &str,
    reason: &str,
) -> Option<Value> {
    let mode = context.settings.auto_mode();
    let base = base_branch(context);
    let touches_branch = touches_git_branch(line, base.as_deref());
    if mode.auto_approves_dangerous() {
        if touches_branch {
            say!(
                Warning,
                "Auto-approved ({} — branch command): `{}`",
                mode.badge(),
                printable(line)
            );
        } else {
            say!(
                Dim,
                "Auto-approved ({}): `{}`",
                mode.badge(),
                printable(line)
            );
        }
        log_auto_approved(context, &call.name, &printable(line), mode);
        return None;
    }
    let auto_allowed = !touches_branch
        && match call.name.as_str() {
            "run_oracle" => mode.auto_approves_tests(),
            _ => mode.auto_approves_writes(),
        };
    if auto_allowed {
        say!(
            Dim,
            "Auto-approved ({}): `{}`",
            mode.badge(),
            printable(line)
        );
        log_auto_approved(context, &call.name, &printable(line), mode);
        return None;
    }
    if !*IS_STDIN_TERMINAL {
        tell_refused(&format!("`{}` did not run", printable(line)));
        return Some(json!({"error": REFUSED, "reason": reason}));
    }
    let Some(_turn) =
        crate::infra::harness::runtime::turns::turn_async(&format!("Run `{line}`?")).await
    else {
        return Some(json!({"error": REFUSED}));
    };
    let tool = call.name.clone();
    let warning = base
        .filter(|v| names_branch(line, v))
        .map(|v| format!("\n{WARNING} It names `{v}`, your branch."))
        .or_else(|| {
            touches_branch
                .then(|| format!("\n{WARNING} It touches a git branch (not auto-approved)."))
        })
        .unwrap_or_default();
    print_intervention_banner(
        context,
        &format!(
            "wants to run ({tool}):\n\n{}\n\nNot automatic: {reason}.{warning}",
            printable(line)
        ),
    );
    let decision = spawn_blocking(move || {
        choose(
            &format!("{tool}: allow this command to run?"),
            &[
                // First, as Enter picks it.
                format!("{REFUSE} Refuse"),
                format!("{ACCEPT} Run it"),
                format!("{COMMENT} Refuse with a comment"),
            ],
        )
    })
    .await;
    match decision {
        Ok(Some(1)) => None,
        Ok(Some(2)) => Some(ask_comment().await),
        _ => Some(json!({"error": REFUSED})),
    }
}

#[cfg(test)]
mod tests {
    use super::rust_harness_warning_for;
    use std::fs;

    #[test]
    fn warns_on_new_path_shim_and_denied_unsafe_only() {
        let dir = std::env::temp_dir().join(format!("penpen-tester-warn-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("member/tests")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[lints.rust]\nunsafe_code = \"deny\"\n",
        )
        .unwrap();

        let warn = rust_harness_warning_for(
            &dir,
            "tests/review.rs",
            "",
            "#[ path = \"../src/foo.rs\"]\nmod foo;\nunsafe { fork(); }\n",
        )
        .unwrap();
        assert!(warn.contains("#[path"), "{warn}");
        assert!(warn.contains("unsafe_code"), "{warn}");

        assert!(
            rust_harness_warning_for(
                &dir,
                "tests/review.rs",
                "unsafe { existing(); }\n",
                "unsafe { existing(); }\n"
            )
            .is_none()
        );
        assert!(
            rust_harness_warning_for(
                &dir,
                "tests/review.rs",
                "",
                "// unsafe comment\nfn ok() {}\n"
            )
            .is_none()
        );

        fs::write(
            dir.join("Cargo.toml"),
            "[workspace]\nmembers = [\"member\"]\n",
        )
        .unwrap();
        assert!(
            rust_harness_warning_for(&dir, "member/tests/t.rs", "", "unsafe { allowed(); }\n")
                .is_none()
        );
        fs::write(
            dir.join("member/Cargo.toml"),
            "[lints.rust]\nunsafe_code = \"forbid\"\n",
        )
        .unwrap();
        let member_warn =
            rust_harness_warning_for(&dir, "member/tests/t.rs", "", "unsafe { denied(); }\n")
                .unwrap();
        assert!(member_warn.contains("unsafe_code"), "{member_warn}");
        let _ = fs::remove_dir_all(&dir);
    }
}
