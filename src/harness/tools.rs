//! The harness side of the `NativeTools` socket: pilot logging, role caps and the
//! dispatch of every harness tool.
use crate::chat::{AppContext, NativeToolkit, NativeTools};
use crate::client::{FunctionDeclaration, Message, MessageContent, ToolCall, ToolResult};
use crate::config::settings::Settings;
use crate::function::Toolkit;
use crate::harness::activity::log_event;
use crate::harness::assets::{HARNESS_TOOLS, harness_role_tool_cap, harness_tool_schema};
use crate::harness::backlog::{BacklogStatus, read_task};
use crate::harness::blackboard::{eval_blackboard_tool, is_blackboard_tool};
use crate::harness::command_runner::Job;
use crate::harness::control::{ReplPrompter, UserPrompter, eval_control_tool_in, is_control_tool};
use crate::harness::delegate::{eval_delegate_tool, is_delegate_tool};
use crate::harness::dev_state::dev_state;
use crate::harness::lsp::{
    CODE_TOOLS, describe_code_tools, eval_code_tool, is_code_tool, prepare_rename,
};
use crate::harness::oracle::{
    Decision, SANDBOX_LIMITS, decide, describe_listed_commands, eval_git_diff, is_listed_check,
    is_oracle_tool, run_command, run_listed, verify_branch, verify_task,
};
use crate::harness::outline::check_scope;
use crate::harness::pilot_session::load_subagent_session;
use crate::harness::routing::{Caller, ask_caller};
use crate::harness::sandbox::{self, Changes, Sandbox, is_available};
use crate::harness::state::{Status, simple_state, spec_state};
use crate::harness::test_scope::TestsGuard;
use crate::harness::{BranchGuard, CommitType, git_commit_task, project_harness_dir, repo_root};
use crate::utils::{
    AbortSignal, IS_STDIN_TERMINAL, color_text, confirm, create_abort_signal, dimmed_text,
    ensure_newline_if_needed, select_menu,
};

use anstyle::{AnsiColor, Color};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use std::path::Path;
use std::sync::Once;

const REFUSED: &str = "denied by the user. Do not try to get the same result with another \
                       command or tool: go on without it, or say that you are blocked";

const MAX_DIFF_LINES: usize = 120;
const MAX_LISTED_FILES: usize = 50;
const MAX_SHOWN_IGNORED: usize = 10;

/// What roles and agents can use outside of CODE mode. `run_read` is in `shell` too, as the
/// others refuse what it can run.
const SHARED_TOOLKITS: [(&str, &str, &[&str]); 3] = [
    (
        "read",
        "Read the files of the project and its git history.",
        &["run_read"],
    ),
    (
        "shell",
        "Run commands: tests, and any other that the user allows.",
        &["run_read", "run_oracle", "run_write"],
    ),
    (
        "code",
        "Find code by symbol: definitions, uses and calls. Rename it.",
        &CODE_TOOLS,
    ),
];

#[derive(Debug, Clone, Copy)]
pub struct HarnessTools;

#[async_trait::async_trait]
impl NativeTools for HarnessTools {
    fn toolkits(&self, settings: &Settings) -> Vec<NativeToolkit> {
        let has_servers = !settings.harness.read().language_servers.is_empty();
        let shared = SHARED_TOOLKITS.iter();
        let shared = shared.filter(|(name, ..)| *name != "code" || has_servers);
        shared
            .map(|(name, description, tools)| {
                let toolkit = Toolkit {
                    description: description.to_string(),
                    tools: tools.iter().map(|v| v.to_string()).collect(),
                };
                let schemas = tools.iter().filter_map(|v| harness_tool_schema(v));
                let declarations = schemas
                    .map(|v| serde_yaml_ng::from_str(v).expect("a valid declaration"))
                    .collect();
                (*name, toolkit, declarations)
            })
            .collect()
    }

    fn describe(&self, functions: &mut Vec<FunctionDeclaration>, settings: &Settings) {
        describe_listed_commands(functions, &settings.harness.read());
        describe_code_tools(functions, &settings.harness.read());
    }

    async fn try_eval(
        &self,
        context: &AppContext,
        call: &ToolCall,
        abort_signal: Option<AbortSignal>,
    ) -> Option<Value> {
        if abort_signal.as_ref().is_some_and(|v| v.aborted()) {
            return Some(json!({"error": "not run: the user interrupted"}));
        }
        log_tool_event(context, "tool_call", call, &preview(&call.arguments, 120));
        if let Some(output) = refuse_outside_role_cap(context, call) {
            return Some(output);
        }
        if let Some(change) = backlog_change(call)
            && !ask_backlog_change(context, &change).await
        {
            return Some(json!({"error": "refused by the user: the backlog is approved"}));
        }
        if call.name == "request_info" && ask_caller(str_argument(call, "question")) {
            return Some(json!({"status": "asked: the answer will be your next message"}));
        }
        if is_question(call) {
            print_intervention_banner(context, "has a question for you.");
        }
        match check_review(context, call, abort_signal.clone()).await {
            Ok(None) => {}
            Ok(Some(refusal)) => return Some(refusal),
            Err(err) => return Some(json!({"error": err.to_string()})),
        }
        if is_control_tool(&call.name) {
            return Some(match check_report(context, call, abort_signal).await {
                Ok(None) => eval_control(call),
                Ok(Some(refusal)) => refusal,
                Err(err) => json!({"error": err.to_string()}),
            });
        }
        if is_blackboard_tool(&call.name) {
            return Some(to_output(eval_blackboard_tool(&call.name, &call.arguments)));
        }
        if is_oracle_tool(&call.name) {
            let result = match call.name.as_str() {
                "get_git_diff" => eval_git_diff(&context.settings, &call.arguments),
                _ => eval_shell_command(context, call, abort_signal).await,
            };
            return Some(to_output(result.map(Some)));
        }
        if call.name == "rename_symbol" {
            return Some(to_output(
                rename(context, call, abort_signal).await.map(Some),
            ));
        }
        if is_code_tool(&call.name) {
            let settings = &context.settings;
            let result = eval_code_tool(settings, &call.name, &call.arguments, abort_signal).await;
            return Some(to_output(result.map(Some)));
        }
        if is_delegate_tool(&call.name) {
            return Some(delegate(context, call, abort_signal).await);
        }
        None
    }

    fn after_calls(&self, context: &AppContext, results: &[ToolResult]) {
        for result in results {
            let detail = preview(&result.output, 200);
            log_tool_event(context, "tool_result", &result.call, &detail);
        }
    }
}

fn current_pilot(context: &AppContext) -> Option<String> {
    dev_state(&context.conversation.read()).pilot.clone()
}

/// In a chat, nothing is recorded, and the branch of the user is theirs to change.
fn is_code_mode(context: &AppContext) -> bool {
    context.conversation.read().working_mode.is_dev() || current_pilot(context).is_some()
}

/// Only for what changes the files of the project: never for a command outside of the sandbox,
/// an approved backlog or a question.
fn is_yes_man(context: &AppContext) -> bool {
    let is_code_mode = is_code_mode(context);
    let conversation = context.conversation.read();
    match is_code_mode {
        true => dev_state(&conversation).is_yes_man,
        false => conversation.agent.as_ref().is_some_and(|v| v.is_yes_man()),
    }
}

/// Who is asking something of the user.
fn speaker(context: &AppContext) -> String {
    if is_code_mode(context) {
        return current_pilot(context).unwrap_or_else(|| "%lead%".to_string());
    }
    let conversation = context.conversation.read();
    let agent = conversation.agent.as_ref().map(|v| v.name().to_string());
    agent.unwrap_or_else(|| "The model".to_string())
}

fn preview(value: &Value, max_chars: usize) -> String {
    let raw = value.to_string();
    match raw.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &raw[..end]),
        None => raw,
    }
}

fn log_tool_event(context: &AppContext, event: &str, call: &ToolCall, detail: &str) {
    if !is_code_mode(context) {
        return;
    }
    let pilot = current_pilot(context).unwrap_or_default();
    log_event(
        &context.settings.harness,
        pilot.trim_matches('%'),
        event,
        &call.name,
        detail,
        "",
        0,
        0,
        0,
        0.0,
    );
}

fn to_output(result: Result<Option<Value>>) -> Value {
    match result {
        Ok(output) => output.unwrap_or(Value::Null),
        Err(err) => json!({"error": err.to_string()}),
    }
}

fn str_argument<'a>(call: &'a ToolCall, name: &str) -> &'a str {
    call.arguments
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

fn is_question(call: &ToolCall) -> bool {
    call.name == "request_info" || call.name == "escalate_user"
}

fn print_intervention_banner(context: &AppContext, message: &str) {
    let speaker = speaker(context);
    println!("\n───── INTERVENTION REQUIRED ─────");
    println!("{speaker} {message}");
    println!("────────────────────────────────");
}

/// Fail-closed: with an active pilot, a harness tool must be in that role's cap.
fn refuse_outside_role_cap(context: &AppContext, call: &ToolCall) -> Option<Value> {
    let name = call.name.as_str();
    if !HARNESS_TOOLS.contains(&name) {
        return None;
    }
    let pilot = current_pilot(context)?;
    if harness_role_tool_cap(pilot.trim_matches('%')).contains(&name) {
        return None;
    }
    Some(json!({"error": format!(
        "Tool `{name}` is not declared for the current role `{pilot}` (role cap enforced, fail-closed)"
    )}))
}

/// What an agent wants to change in an approved backlog, when it could make a task easier
/// to finish than what the user accepted.
fn backlog_change(call: &ToolCall) -> Option<String> {
    let dir = project_harness_dir().ok()?;
    let backlog = simple_state(&dir, "backlog.yaml").ok()?;
    (backlog.status == Some(Status::Approved))
        .then(|| describe_backlog_change(&dir, call))
        .flatten()
}

fn describe_backlog_change(dir: &Path, call: &ToolCall) -> Option<String> {
    let id = str_argument(call, "task_id");
    let oracle = str_argument(call, "oracle").trim();
    match call.name.as_str() {
        "add_task" => {
            let title = str_argument(call, "title");
            Some(format!("add a task: {title}\n  success command: {oracle}"))
        }
        "remove_task" => Some(format!("remove {id}")),
        "update_task" => {
            let task = read_task(dir, id).ok()?;
            let mut changes = vec![];
            if !oracle.is_empty() && oracle != task.oracle {
                changes.push(format!(
                    "change the success command of {id}\n  from: {}\n  to:   {oracle}",
                    task.oracle
                ));
            }
            if str_argument(call, "status") == "done" && task.status != BacklogStatus::Done {
                changes.push(format!("mark {id} as done, without checking it"));
            }
            (!changes.is_empty()).then(|| changes.join("\n"))
        }
        _ => None,
    }
}

async fn ask_backlog_change(context: &AppContext, change: &str) -> bool {
    if !*IS_STDIN_TERMINAL {
        return false;
    }
    print_intervention_banner(context, &format!("wants to {}", printable(change)));
    let answer = spawn_blocking(|| confirm("Accept this change to the backlog?", false)).await;
    matches!(answer, Ok(Some(true)))
}

/// The tests of the developer have the same blind spots as the code, and those that an agent
/// chooses to run may not be all of them. Returns why the review cannot approve it yet, if so.
async fn check_review(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    if call.name != "finish_review" || str_argument(call, "verdict") != "APPROVED" {
        return Ok(None);
    }
    let tester = load_subagent_session(&project_harness_dir()?, "review", "tester");
    let project = std::env::current_dir().context("Unable to read current directory")?;
    let has_run = tester.is_some_and(|v| {
        let settings = context.settings.harness.read();
        has_run_tests(v.messages(), |line| {
            is_listed_check(&settings, &project, line)
        })
    });
    if has_run {
        return verify_branch(&context.settings, &project, abort_signal).await;
    }
    Ok(Some(json!({
        "error": "not approved: the tester has run no listed test in this review. Ask it with \
                  `ask_tester` to try what the existing tests do not, objective by objective, \
                  then decide from its report."
    })))
}

/// Any other command proves nothing, as `bash -c true` runs without asking too.
fn has_run_tests(messages: &[Message], is_check: impl Fn(&str) -> bool) -> bool {
    messages.iter().any(|message| match &message.content {
        MessageContent::ToolCalls(calls) => calls.tool_results.iter().any(|v| {
            v.call.name == "run_oracle"
                && v.output["exit_code"].is_number()
                && is_check(str_argument(&v.call, "command"))
        }),
        _ => false,
    })
}

/// An agent saying that a task is done is not enough. Returns why it is refused, if so.
async fn check_report(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    if call.name != "report_task" || str_argument(call, "status") != "done" {
        return Ok(None);
    }
    // Before running the tests for nothing.
    CommitType::parse(str_argument(call, "type"))?;
    let task = read_task(&project_harness_dir()?, str_argument(call, "task_id"))?;
    if let Some(refusal) = check_scope(&task)? {
        let files = refusal["outside_outline"].to_string();
        println!("✗ {} changed files outside its outline: {files}", task.id);
        log_tool_event(context, "outside_outline", call, &files);
        return Ok(Some(refusal));
    }
    let project = std::env::current_dir().context("Unable to read current directory")?;
    verify_task(&context.settings, &project, &task, abort_signal).await
}

async fn rename(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let rename = prepare_rename(&context.settings, &call.arguments, abort_signal).await?;
    let reason = "it writes files";
    if is_yes_man(context) {
        println!("{}", rename.describe());
        println!("✓ accepted (yes_man)");
    } else if let Some(refusal) = ask_authorization(context, call, &rename.describe(), reason).await
    {
        return Ok(refusal);
    }
    Ok(json!({"output": rename.apply()?}))
}

fn eval_control(call: &ToolCall) -> Value {
    let Ok(dir) = project_harness_dir() else {
        return json!({"error": format!("Unable to evaluate control tool `{}`", call.name)});
    };
    eval_control_tool_in(&dir, &mut ReplPrompter, &call.name, &call.arguments)
        .unwrap_or_else(|err| json!({"error": err.to_string()}))
}

/// CTRL+C stops the sub-agent only, so it gets a signal of its own. The user then tells
/// the pilot how to go on, or stops it too.
async fn delegate(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Value {
    let signal = create_abort_signal();
    let caller = Caller::listen();
    let result =
        eval_delegate_tool(context, &call.name, &call.arguments, Some(signal.clone())).await;
    let question = caller.take_question();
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
    if result.is_ok() || !signal.aborted_ctrlc() {
        if call.name == "ask_tester" {
            // So that they are in the diff, and stay with the code.
            let title = "add the checks of the review";
            if let Err(err) = git_commit_task("review", CommitType::Test, title, "") {
                println!("⚠ The tests of the review are not committed: {err}");
            }
        }
        return to_output(result);
    }
    let pilot = current_pilot(context).unwrap_or_default();
    print!("{}", ensure_newline_if_needed());
    println!(
        "⏸ sub-agent interrupted ({}), its session is kept.",
        call.name
    );
    let question = format!("Message for {pilot} (Enter to stop it too):");
    let message = spawn_blocking(move || ReplPrompter.prompt(&question)).await;
    let mut output = json!({
        "interrupted": format!(
            "The user stopped the sub-agent. Calling `{}` again resumes its session.",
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

async fn eval_shell_command(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let line = str_argument(call, "command").to_string();
    let cwd = std::env::current_dir().context("Unable to read current directory")?;
    let decision = decide(
        &context.settings.harness.read(),
        &cwd,
        &call.name,
        &line,
        is_available(),
    );
    let mut warning = None;
    let mut sandbox = None;
    let mut is_listed = false;
    let is_outside = call.arguments["outside_sandbox"] == true;
    let job = match decision {
        Decision::Run(plan) if is_outside && is_available() && plan.needs_sandbox() => {
            let reason = "it asks to run outside of the sandbox";
            if let Some(refusal) = ask_authorization(context, call, &line, reason).await {
                return Ok(refusal);
            }
            Job::Plan(plan)
        }
        Decision::Run(plan) => {
            is_listed = plan.has_oracle();
            Job::Plan(plan)
        }
        Decision::Refuse(reason) => bail!("Command not run: {reason}"),
        Decision::Ask(reason) => {
            if !is_outside {
                sandbox = Sandbox::new(&cwd)?;
            }
            let reason = match is_outside && is_available() {
                true => format!("{reason}. It asks to run outside of the sandbox"),
                false => reason,
            };
            if sandbox.is_none()
                && let Some(refusal) = ask_authorization(context, call, &line, &reason).await
            {
                return Ok(refusal);
            }
            if call.name == "run_oracle" && line.contains(['|', ';']) {
                warning = Some(
                    "`|`, `||` and `;` can hide a failure: check the output, not only `exit_code`",
                );
            }
            match &sandbox {
                Some(sandbox) => Job::Plan(sandbox.plan(&line, &cwd)),
                None => Job::Approved {
                    line,
                    cwd: cwd.clone(),
                },
            }
        }
    };
    let timeout_secs = call.arguments.get("timeout_secs").and_then(|v| v.as_u64());
    let guard = match call.name.as_str() {
        "run_read" => None,
        _ => base_branch(context).and_then(|base| BranchGuard::new(&cwd, &base)),
    };
    let is_tester = current_pilot(context).as_deref() == Some("%tester%");
    let tests_guard = match repo_root() {
        Ok(repo) if is_tester && call.name != "run_read" => Some(TestsGuard::new(repo)?),
        _ => None,
    };
    let settings = &context.settings;
    let mut result = match job {
        Job::Plan(plan) if is_listed => {
            run_listed(settings, &cwd, plan, timeout_secs, abort_signal).await
        }
        job => run_command(settings, job, timeout_secs, abort_signal).await,
    };
    if let Ok(output) = &mut result
        && (output["sandbox"].is_string() || sandbox.is_some() && output["exit_code"] != 0)
    {
        output["sandbox"] = format!(
            "{SANDBOX_LIMITS} Only if that is why it failed, call it again with `outside_sandbox`."
        )
        .into();
    }
    if let (Ok(output), Some(sandbox)) = (&result, sandbox) {
        result = accept_changes(context, call, sandbox, output.clone()).await;
    }
    let problem = guard.map(|v| v.restore()).transpose()?.flatten();
    if let Some(problem) = &problem {
        println!("⚠ {problem}.");
    }
    let undone = tests_guard.map(|v| v.restore()).transpose()?;
    let undone = undone.filter(|v| !v.is_empty()).map(|v| v.join(", "));
    if let Some(files) = &undone {
        println!("⚠ %tester% may only change tests. Put back as before: {files}");
        log_tool_event(context, "outside_tests", call, files);
    }
    let mut output = result?;
    if let Some(files) = undone {
        output["undone"] = format!(
            "{files}: put back as before, as you may only change tests. If the program is wrong \
             or incomplete, do not fix it: report it, with a test that fails if possible."
        )
        .into();
    }
    if let Some(problem) = problem {
        output["error"] = problem.into();
    }
    if let Some(warning) = warning {
        output["warning"] = warning.into();
    }
    Ok(output)
}

/// Writes in the project what the command did in the sandbox, if the user accepts it. Returns
/// what to tell the agent. What a check writes is only for itself.
async fn accept_changes(
    context: &AppContext,
    call: &ToolCall,
    sandbox: Sandbox,
    mut output: Value,
) -> Result<Value> {
    if call.name == "run_oracle" {
        return Ok(output);
    }
    if output["timed_out"] == true {
        output["changes"] = "thrown away, as it did not end in time".into();
        return Ok(output);
    }
    let (changes, diff) = spawn_blocking(move || {
        let changes = sandbox.changes()?;
        let diff = changes.diff()?;
        anyhow::Ok((changes, diff))
    })
    .await??;
    if changes.is_empty() {
        output["changes"] = "none".into();
        return Ok(output);
    }
    let with_ignored = if is_yes_man(context) {
        // No one looks at what Git ignores, such as `.env` or a program in `target`.
        print_diff(&diff, MAX_DIFF_LINES);
        if changes.has_shown() {
            println!("✓ accepted (yes_man)");
        }
        false
    } else {
        match ask_changes(context, call, &output, &changes, &diff).await {
            Answer::Accept { with_ignored } => with_ignored,
            Answer::Refuse(mut refusal) => {
                // It ran: what it said can help to do better.
                refusal["changes"] = "thrown away".into();
                refusal["exit_code"] = output["exit_code"].take();
                refusal["output"] = output["output"].take();
                return Ok(refusal);
            }
        }
    };
    let mut files = changes.files();
    let ignored = changes.ignored_files();
    if with_ignored {
        files.extend(ignored);
    } else if let Some(first) = ignored.first() {
        println!(
            "{}",
            dimmed_text(&printable(&format!(
                "{} files that Git ignores were left out, such as {first}",
                ignored.len()
            )))
        );
        output["not_written"] = format!(
            "{} files that Git ignores, such as {first}. If the project needs them, use \
             `outside_sandbox`.",
            ignored.len()
        )
        .into();
    }
    spawn_blocking(move || changes.apply(with_ignored)).await??;
    output["changes"] = match files.len() {
        0 => "none".into(),
        _ => json!(files.iter().take(MAX_LISTED_FILES).collect::<Vec<_>>()),
    };
    Ok(output)
}

enum Answer {
    Accept { with_ignored: bool },
    Refuse(Value),
}

/// What Git ignores is only written when the user picks it.
async fn ask_changes(
    context: &AppContext,
    call: &ToolCall,
    output: &Value,
    changes: &Changes,
    diff: &[String],
) -> Answer {
    if !*IS_STDIN_TERMINAL {
        return Answer::Refuse(json!({"error": REFUSED, "reason": "it changes files"}));
    }
    let line = printable(str_argument(call, "command"));
    let failed = match output["exit_code"].as_i64() {
        Some(0) | None => String::new(),
        Some(code) => format!("\n\n⚠ It failed (exit code {code})."),
    };
    let message = format!("wants to change files, with:\n\n{line}{failed}\n");
    print_intervention_banner(context, &message);
    print_diff(diff, MAX_DIFF_LINES);
    let ignored = changes.ignored_files();
    if !ignored.is_empty() {
        println!("● {} files that Git ignores:", ignored.len());
        for file in ignored.iter().take(MAX_SHOWN_IGNORED) {
            println!("  {}", printable(file));
        }
        if ignored.len() > MAX_SHOWN_IGNORED {
            println!("  …");
        }
    }
    let mut is_cut = diff.len() > MAX_DIFF_LINES;
    let mut is_ignored_hidden = !ignored.is_empty();
    loop {
        let choices = choices(
            changes.has_shown(),
            !ignored.is_empty(),
            is_cut,
            is_ignored_hidden,
        );
        let options = choices.iter().map(|v| v.label().to_string()).collect();
        let title = "Write these changes to the project?";
        let picked = spawn_blocking(move || select_menu(title, options)).await;
        let picked = picked.ok().flatten().and_then(|v| choices.get(v));
        match picked {
            Some(Choice::Accept) => {
                return Answer::Accept {
                    with_ignored: false,
                };
            }
            Some(Choice::AcceptAll) => return Answer::Accept { with_ignored: true },
            Some(Choice::Clarify) => return Answer::Refuse(ask_clarification().await),
            Some(Choice::ShowDiff) => {
                print_diff(diff, usize::MAX);
                is_cut = false;
            }
            Some(Choice::ShowIgnored) => {
                match changes.ignored_diff() {
                    Ok(diff) => print_diff(&diff, usize::MAX),
                    Err(err) => println!("⚠ {err}"),
                }
                is_ignored_hidden = false;
            }
            Some(Choice::Deny) | None => return Answer::Refuse(json!({"error": REFUSED})),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Choice {
    Deny,
    Accept,
    AcceptAll,
    Clarify,
    ShowDiff,
    ShowIgnored,
}

impl Choice {
    fn label(self) -> &'static str {
        match self {
            Self::Deny => "❌ deny  [default]",
            Self::Accept => "✅ accept",
            Self::AcceptAll => "✅ accept, with the files that Git ignores",
            Self::Clarify => "✏️ clarify",
            Self::ShowDiff => "📄 show the whole diff",
            Self::ShowIgnored => "📄 show the changes of the files that Git ignores",
        }
    }
}

/// `Deny` is first, as Enter picks it.
fn choices(
    has_shown: bool,
    has_ignored: bool,
    is_cut: bool,
    is_ignored_hidden: bool,
) -> Vec<Choice> {
    let all = [
        (Choice::Deny, true),
        (Choice::Accept, has_shown),
        (Choice::AcceptAll, has_ignored),
        (Choice::Clarify, true),
        (Choice::ShowDiff, is_cut),
        (Choice::ShowIgnored, is_ignored_hidden),
    ];
    let offered = all.into_iter().filter(|(_, is_offered)| *is_offered);
    offered.map(|(choice, _)| choice).collect()
}

fn print_diff(diff: &[String], max_lines: usize) {
    print!("{}", ensure_newline_if_needed());
    for line in diff.iter().take(max_lines) {
        let color = match line.chars().next() {
            Some('+') => AnsiColor::Green,
            Some('-') => AnsiColor::Red,
            Some('●') => AnsiColor::Yellow,
            Some('@') => {
                println!("{}", dimmed_text(&printable(line)));
                continue;
            }
            _ => {
                println!("{}", printable(line));
                continue;
            }
        };
        println!("{}", color_text(&printable(line), Color::Ansi(color)));
    }
    if diff.len() > max_lines {
        println!(
            "{}",
            dimmed_text(&format!("… {} more lines", diff.len() - max_lines))
        );
    }
}

/// The branch of the user, which gets the work at the end.
fn base_branch(context: &AppContext) -> Option<String> {
    if !is_code_mode(context) {
        return None;
    }
    spec_state(&project_harness_dir().ok()?).ok()?.base_branch
}

fn names_branch(line: &str, branch: &str) -> bool {
    let is_separator = |c: char| !(c.is_alphanumeric() || "-_./".contains(c));
    line.contains("git") && line.split(is_separator).any(|v| v == branch)
}

/// Control characters could hide a part of the command from the user.
fn printable(line: &str) -> String {
    line.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '\u{fffd}'
            } else {
                c
            }
        })
        .collect()
}

async fn ask_clarification() -> Value {
    let feedback =
        spawn_blocking(|| ReplPrompter.prompt("Clarification to send to the model:")).await;
    match feedback {
        Ok(Ok(text)) if !text.trim().is_empty() => json!({
            "error": "command denied",
            "user_feedback": text.trim(),
        }),
        _ => json!({"error": REFUSED}),
    }
}

/// Returns the refusal, if any. Only an explicit yes allows the command: without a TTY,
/// or if the menu is cancelled, the answer is no.
async fn ask_authorization(
    context: &AppContext,
    call: &ToolCall,
    line: &str,
    reason: &str,
) -> Option<Value> {
    if !*IS_STDIN_TERMINAL {
        return Some(json!({"error": REFUSED, "reason": reason}));
    }
    let tool = call.name.clone();
    if let Some(problem) = sandbox::problem().filter(|_| is_oracle_tool(&call.name)) {
        static IS_TOLD: Once = Once::new();
        IS_TOLD.call_once(|| println!("\n⚠ No sandbox, so you are asked each time: {problem}."));
    }
    let warning = base_branch(context)
        .filter(|v| names_branch(line, v))
        .map(|v| format!("\n⚠ It names `{v}`, your branch."))
        .unwrap_or_default();
    print_intervention_banner(
        context,
        &format!(
            "wants to run ({tool}):\n\n{}\n\nNot automatic: {reason}.{warning}",
            printable(line)
        ),
    );
    let decision = spawn_blocking(move || {
        select_menu(
            &format!("{tool}: allow this command to run?"),
            vec![
                // First, as Enter picks it.
                "❌ deny  [default]".to_string(),
                "✅ allow".to_string(),
                "✏️ clarify".to_string(),
            ],
        )
    })
    .await;
    match decision {
        Ok(Some(1)) => None,
        Ok(Some(2)) => Some(ask_clarification().await),
        _ => Some(json!({"error": REFUSED})),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Caller, HarnessTools, describe_backlog_change, has_run_tests, is_listed_check, names_branch,
    };
    use crate::chat::{AppContext, Input, NativeTools, eval_input_calls, eval_tool_calls};
    use crate::client::{
        Message, MessageContent, MessageContentToolCalls, MessageRole, ToolCall, ToolResult,
    };
    use crate::config::settings::{HarnessSettings, Settings};
    use crate::harness::CWD_TEST_LOCK;
    use crate::harness::dev_state::dev_state_mut;
    use crate::harness::routing::is_caller_asked;
    #[cfg(target_os = "linux")]
    use crate::harness::sandbox::is_available;
    use crate::utils::{create_abort_signal, git};

    use serde_json::{Value, json};

    use std::sync::Arc;

    fn test_config() -> AppContext {
        AppContext::default().with_native_tools(Arc::new(HarnessTools))
    }

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall::new(name.to_string(), args, Some(format!("id-{name}")))
    }

    #[tokio::test]
    async fn harness_tool_outside_role_cap_is_refused() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("ask_explorer", json!({"question": "x"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        let err = results[0].output["error"].as_str().unwrap();
        assert!(
            err.contains("not declared for the current role"),
            "err: {err}"
        );
        assert!(err.contains("ask_explorer"), "err: {err}");
        assert!(err.contains("%dev%"), "err: {err}");
        assert!(err.contains("fail-closed"), "err: {err}");
    }

    #[tokio::test]
    async fn what_leaves_the_sandbox_always_needs_the_user() {
        let config = test_config();
        for is_yes_man in [false, true] {
            {
                let mut conversation = config.conversation.write();
                let state = dev_state_mut(&mut conversation);
                state.pilot = Some("%dev%".to_string());
                state.is_yes_man = is_yes_man;
            }
            for tool in ["run_write", "run_oracle"] {
                let line = "echo x | tee /tmp/penpen-teeT > /dev/null && echo done &";
                let arguments = json!({"command": line, "outside_sandbox": true});
                let calls = vec![call(tool, arguments)];
                let results = eval_tool_calls(&config, calls, None).await.unwrap();
                assert_eq!(results[0].output["error"], super::REFUSED, "{tool}");
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn changes_are_written_once_accepted() {
        if !is_available() {
            return;
        }
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let dir = std::env::temp_dir().join(format!("penpen-accept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        assert!(git(&["init", "-q"]).unwrap().0);
        let config = test_config();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let run = |tool: &str, line: &str, is_yes_man: bool| {
            {
                let mut conversation = config.conversation.write();
                let state = dev_state_mut(&mut conversation);
                state.pilot = Some("%dev%".to_string());
                state.is_yes_man = is_yes_man;
            }
            let calls = vec![call(tool, json!({"command": line}))];
            let results = runtime.block_on(eval_tool_calls(&config, calls, None));
            results.unwrap().remove(0).output
        };
        // Tests have no terminal, so no one to accept.
        let refused = run("run_write", "echo x > a.txt", false);
        let exists = [dir.join("a.txt").exists()];
        let accepted = run("run_write", "echo x > a.txt", true);
        let exists = [exists[0], dir.join("a.txt").exists()];
        let nothing = run("run_write", "touch a.txt; env > /dev/null", false);
        std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
        let ignored = run("run_write", "echo KEY=x > .env; echo z > z.txt", true);
        let has_written = [".env", "z.txt"].map(|v| dir.join(v).exists());
        let talkative = run("run_write", "echo why; echo x > c.txt", false);
        let check = run("run_oracle", "echo y > b.txt; cat b.txt; exit 3", false);
        let has_kept = dir.join("b.txt").exists();
        std::env::set_current_dir(previous).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(refused["error"], super::REFUSED);
        assert_eq!(exists, [false, true]);
        assert_eq!(accepted["changes"], json!(["a.txt"]));
        assert_eq!(nothing["changes"], "none");
        assert_eq!(has_written, [false, true]);
        assert_eq!(ignored["changes"], json!(["z.txt"]));
        let left_out = ignored["not_written"].as_str().unwrap();
        assert!(left_out.contains(".env"), "{left_out}");
        assert_eq!(talkative["error"], super::REFUSED);
        assert_eq!(talkative["output"], "why\n");
        assert_eq!(
            (&check["output"], &check["exit_code"]),
            (&json!("y\n"), &json!(3))
        );
        assert!(
            check["sandbox"]
                .as_str()
                .unwrap()
                .contains("`outside_sandbox`")
        );
        assert!(!has_kept);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn listed_commands_run_in_the_sandbox_too() {
        if !is_available() {
            return;
        }
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let dir = std::env::temp_dir().join(format!("penpen-listed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        assert!(git(&["init", "-q"]).unwrap().0);
        let outside = dir.with_extension("outside");
        let script = format!("echo x > {}; echo s > snap.txt; exit 3", outside.display());
        std::fs::write(dir.join("check.sh"), script).unwrap();
        let config = test_config();
        config.settings.harness.write().test_commands = vec!["sh check.sh".into()];
        {
            let mut conversation = config.conversation.write();
            let state = dev_state_mut(&mut conversation);
            state.pilot = Some("%dev%".to_string());
            state.is_yes_man = true;
        }
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let run = |tool: &str, is_outside: bool| {
            let arguments = json!({"command": "sh check.sh", "outside_sandbox": is_outside});
            let calls = vec![call(tool, arguments)];
            let results = runtime.block_on(eval_tool_calls(&config, calls, None));
            results.unwrap().remove(0).output
        };
        let check = run("run_oracle", false);
        let has_written = [dir.join("snap.txt").exists(), outside.exists()];
        // No one is there to allow it, and `yes_man` does not.
        let refused = run("run_oracle", true);
        let kept = run("run_write", false);
        let has_kept = [dir.join("snap.txt").exists(), outside.exists()];
        std::env::set_current_dir(previous).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(check["exit_code"], 3, "{check}");
        assert_eq!(check["thrown_away"]["files"], json!(["snap.txt"]));
        let hint = check["sandbox"].as_str().unwrap();
        assert!(hint.contains("`outside_sandbox`"), "{hint}");
        assert_eq!(has_written, [false, false]);
        assert_eq!(refused["error"], super::REFUSED);
        assert_eq!(kept["changes"], json!(["snap.txt"]));
        assert_eq!(has_kept, [true, false]);
    }

    #[test]
    fn what_git_ignores_is_accepted_apart() {
        use super::{Choice, choices};
        let plain = choices(true, false, false, false);
        assert_eq!(plain, [Choice::Deny, Choice::Accept, Choice::Clarify]);
        let only_ignored = choices(false, true, false, true);
        assert_eq!(only_ignored[0], Choice::Deny);
        assert!(!only_ignored.contains(&Choice::Accept));
        assert!(only_ignored.contains(&Choice::AcceptAll));
        assert!(only_ignored.contains(&Choice::ShowIgnored));
    }

    /// Git reads the settings of any folder that looks like a repository, and runs what they say.
    #[cfg(unix)]
    #[test]
    fn git_ignores_the_settings_of_a_folder_made_to_look_like_a_repository() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let dir = std::env::temp_dir().join(format!("penpen-bare-{}", std::process::id()));
        for folder in ["objects", "refs", "wt"] {
            std::fs::create_dir_all(dir.join("sub").join(folder)).unwrap();
        }
        let marker = dir.join("escaped");
        let settings = format!(
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = wt\n\
             \tfsmonitor = \"touch {}; false\"\n",
            marker.display()
        );
        std::fs::write(dir.join("sub/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(dir.join("sub/config"), settings).unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let calls = vec![call("run_read", json!({"command": "cd sub && git status"}))];
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let results = runtime.block_on(eval_tool_calls(&test_config(), calls, None));
        std::env::set_current_dir(previous).unwrap();
        let has_escaped = marker.exists();
        let _ = std::fs::remove_dir_all(&dir);
        let output = results.unwrap().remove(0).output;
        assert!(!has_escaped, "{output}");
        assert_ne!(output["exit_code"], 0, "{output}");
    }

    #[tokio::test]
    async fn a_command_runs_or_says_why_not() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%dev%".to_string());
        for (line, key, expected) in [
            ("echo ok | cat", "output", "ok\n"),
            (
                "echo $(echo no)",
                "error",
                "Command not run: it runs a command inside another one",
            ),
        ] {
            let calls = vec![call("run_read", json!({"command": line}))];
            let results = eval_tool_calls(&config, calls, None).await.unwrap();
            assert_eq!(results[0].output[key], expected, "{line}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_tester_only_changes_tests() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let dir = std::env::temp_dir().join(format!("penpen-tester-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        assert!(git(&["init", "-q"]).unwrap().0);
        let config = test_config();
        config.settings.harness.write().test_commands = vec!["sh -c".into()];
        config.settings.harness.write().outside_sandbox = vec!["sh -c".into()];
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut seen = vec![];
        for pilot in ["%tester%", "%dev%"] {
            dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
            let line = "sh -c 'echo x > a.py; echo x > test_a.py'";
            let calls = vec![call("run_oracle", json!({"command": line}))];
            let results = runtime
                .block_on(eval_tool_calls(&config, calls, None))
                .unwrap();
            let is_told = results[0].output["undone"].is_string();
            let exists = |v: &str| dir.join(v).exists();
            seen.push((pilot, is_told, exists("a.py"), exists("test_a.py")));
        }
        std::env::set_current_dir(previous).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let expected = [
            ("%tester%", true, false, true),
            ("%dev%", false, true, true),
        ];
        assert_eq!(seen, expected);
    }

    #[tokio::test]
    async fn code_tools_are_for_the_roles_that_look_for_code() {
        let config = test_config();
        for (pilot, expected) in [
            ("%explorer%", "No language server is listed"),
            ("%dev%", "not declared for the current role"),
        ] {
            dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
            let calls = vec![call("find_symbol", json!({"symbol": "x"}))];
            let results = eval_tool_calls(&config, calls, None).await.unwrap();
            let error = results[0].output["error"].as_str().unwrap();
            assert!(error.contains(expected), "{pilot}: {error}");
        }
    }

    #[test]
    fn roles_and_agents_can_use_the_shared_toolkits() {
        let names = |settings: &Settings| {
            let toolkits = HarnessTools.toolkits(settings).into_iter();
            let names = toolkits.map(|(name, toolkit, declarations)| {
                let declared: Vec<_> = declarations.into_iter().map(|v| v.name).collect();
                assert_eq!(declared, toolkit.tools, "{name}");
                name
            });
            names.collect::<Vec<_>>()
        };
        let settings = Settings::default();
        assert_eq!(names(&settings), ["read", "shell"]);
        let server = serde_json::from_value(json!({"command": "x", "languages": {"rs": "rust"}}));
        settings.harness.write().language_servers = vec![server.unwrap()];
        assert_eq!(names(&settings), ["read", "shell", "code"]);
    }

    #[tokio::test]
    async fn a_chat_only_has_the_tools_of_its_role() {
        let config = test_config();
        config.conversation.write().use_tools = Some("read".into());
        let input = Input::from_str(&config, "hello", None);
        let run = async |name: &str, line: &str| {
            let calls = vec![call(name, json!({"command": line}))];
            let results = eval_input_calls(&input, calls, create_abort_signal()).await;
            results.unwrap().remove(0).output
        };
        assert_eq!(run("run_read", "echo ok").await["output"], "ok\n");
        for name in ["run_write", "read_specs", "finish_review"] {
            let error = run(name, "touch x").await["error"].to_string();
            assert!(error.contains("you have no tool"), "{name}: {error}");
        }
    }

    #[tokio::test]
    async fn nothing_more_runs_after_an_interruption() {
        let signal = create_abort_signal();
        signal.set_ctrlc();
        let calls = vec![call("run_read", json!({"command": "echo no"}))];
        let results = eval_tool_calls(&test_config(), calls, Some(signal))
            .await
            .unwrap();
        assert_eq!(results[0].output["error"], "not run: the user interrupted");
    }

    #[test]
    fn what_makes_a_task_easier_to_finish_needs_approval() {
        let dir = std::env::temp_dir().join(format!("penpen-approval-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let task =
            json!({"id": "T-1", "title": "t", "status": "pending", "oracle": "cargo test a b"});
        let tasks = [serde_json::from_value(task).unwrap()];
        crate::harness::backlog::save_backlog(&dir, &tasks).unwrap();
        let change = |tool, mut args: Value| {
            args["task_id"] = "T-1".into();
            describe_backlog_change(&dir, &call(tool, args))
        };
        let reworded = change("update_task", json!({"oracle": "cargo test -- a b"})).unwrap();
        assert!(reworded.contains("from: cargo test a b"), "{reworded}");
        assert!(reworded.contains("to:   cargo test -- a b"), "{reworded}");
        assert!(change("update_task", json!({"status": "done"})).is_some());
        assert!(change("remove_task", json!({})).is_some());
        assert!(change("add_task", json!({"title": "t"})).is_some());
        assert_eq!(
            change("update_task", json!({"oracle": "cargo test a b"})),
            None
        );
        assert_eq!(
            change("update_task", json!({"notes": "n", "status": "blocked"})),
            None
        );
        assert_eq!(change("read_task", json!({})), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_command_that_names_the_branch_of_the_user_is_pointed_out() {
        for (line, expected) in [
            ("git add . && git branch -f master penpen", true),
            ("git push origin HEAD:master", true),
            ("git log masterpiece", false),
            ("git checkout feature/master", false),
            ("echo master", false),
        ] {
            assert_eq!(names_branch(line, "master"), expected, "{line}");
        }
    }

    #[test]
    fn a_review_needs_tests_that_really_ran() {
        let settings = |listed: &[&str]| HarnessSettings {
            test_commands: listed.iter().map(|v| v.to_string()).collect(),
            ..Default::default()
        };
        let has_run = |tool: &str, line: &str, output: Value, listed: &[&str]| {
            let result = ToolResult::new(call(tool, json!({"command": line})), output);
            let calls = MessageContentToolCalls::new(vec![result], String::new());
            let calls = MessageContent::ToolCalls(calls);
            let message = Message::new(MessageRole::Assistant, calls);
            has_run_tests(&[message], |line| {
                is_listed_check(&settings(listed), &std::env::temp_dir(), line)
            })
        };
        let listed = &["cargo test"][..];
        let passed = || json!({"exit_code": 0});
        assert!(!has_run_tests(&[], |_| true));
        assert!(has_run(
            "run_oracle",
            "cargo test a | tail",
            passed(),
            listed
        ));
        // Failing tests are a result too: the reviewer decides.
        let failed = json!({"exit_code": 101});
        assert!(has_run("run_oracle", "cargo test", failed, listed));
        let denied = json!({"error": "denied"});
        assert!(!has_run("run_oracle", "cargo test", denied, listed));
        assert!(!has_run("run_read", "ls", passed(), listed));
        assert!(!has_run("run_oracle", "bash -c true", passed(), listed));
        // There is nothing better to ask for.
        assert!(has_run("run_oracle", "make check", passed(), &[]));
    }

    #[test]
    fn all_46_harness_tools_are_dispatched_internally() {
        // Otherwise it would fall through to the external executor.
        for name in crate::harness::assets::HARNESS_TOOLS {
            let internal = crate::harness::control::is_control_tool(name)
                || crate::harness::blackboard::is_blackboard_tool(name)
                || crate::harness::oracle::is_oracle_tool(name)
                || crate::harness::delegate::is_delegate_tool(name)
                || crate::harness::lsp::is_code_tool(name)
                || ["web_search", "web_fetch"].contains(&name);
            assert!(internal, "harness tool `{name}` not dispatched internally");
        }
    }

    #[tokio::test]
    async fn a_question_goes_to_the_calling_agent_if_there_is_one() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%fixer%".to_string());
        let ask = async || {
            let calls = vec![call("request_info", json!({"question": "which file?"}))];
            let results = eval_tool_calls(&config, calls, None).await.unwrap();
            results[0].output.clone()
        };
        let caller = Caller::listen();
        assert!(!is_caller_asked());
        assert!(ask().await["status"].is_string());
        assert!(is_caller_asked());
        assert_eq!(caller.take_question().as_deref(), Some("which file?"));
        // Only the user is left, and tests have no terminal.
        let error = ask().await["error"].as_str().unwrap().to_string();
        assert!(error.contains("request_info"), "{error}");
    }
}
