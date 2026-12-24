//! The harness side of the `NativeTools` socket: pilot logging, role caps and the
//! dispatch of every harness tool.
use crate::base::icons::{ACCEPT, COMMENT, REFUSE, WARNING};
use crate::base::{AbortSignal, IS_STDIN_TERMINAL, create_abort_signal};
use crate::domain::client::{FunctionDeclaration, ToolCall, ToolResult};
use crate::domain::config::settings::{
    AskBefore, AutoMode, DEFAULT_MAX_TOOL_OUTPUT_CHARS, Settings,
};
use crate::domain::conversation::editor::{Proposal, ask_editor};
use crate::domain::harness::assets::{HARNESS_TOOLS, harness_role_tool_cap, harness_tool_schema};
use crate::domain::harness::decision::Decision as CommitDecision;
use crate::domain::tools::{Toolkit, truncate_tool_output_with};
use crate::domain::ui_port::{choose, confirm, say, show};
use crate::infra::chat::{AppContext, NativeToolkit, NativeTools};
use crate::infra::harness::agents::blackboard_tools::{eval_blackboard_tool, is_blackboard_tool};
use crate::infra::harness::agents::control::{eval_control_tool_in, is_control_tool};
use crate::infra::harness::agents::delegate::{eval_delegate_tool, is_delegate_tool};
use crate::infra::harness::agents::outline::check_scope;
use crate::infra::harness::agents::tester_turn::current_copy;
use crate::infra::harness::board::backlog::read_task;
use crate::infra::harness::board::seen::Seen;
use crate::infra::harness::board::state::{
    Status, load_state, set_tester_ran_tests, simple_state, spec_state,
};
use crate::infra::harness::logs::activity::log_event;
use crate::infra::harness::runtime::approval::{
    MAX_DIFF_LINES, REFUSED, ask_comment, ask_commit, ask_edit, print_diff, printable, tell_refused,
};
use crate::infra::harness::runtime::approval::{ReplPrompter, UserPrompter};
use crate::infra::harness::runtime::dev_state::dev_state;
use crate::infra::harness::runtime::routing::{Caller, ask_caller};
use crate::infra::harness::sandbox::oracle::{eval_git_diff, verify_task};
use crate::infra::harness::sandbox::test_scope::{edit_adds_tests, undo_changes};
use crate::infra::harness::sandbox::tester::TesterCopy;
use crate::infra::harness::workspace::commit::task_scope;
use crate::infra::harness::workspace::git::{
    BranchGuard, CommitType, conventional_subject, repo_root,
};
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::tools::command_runner::Job;
use crate::infra::tools::edit::{Edit, is_edit_tool, is_ignored, risk};
use crate::infra::tools::lsp::{
    CODE_TOOLS, describe_code_tools, eval_code_tool, has_configured_language_servers, is_code_tool,
    prepare_rename,
};
use crate::infra::tools::shell::{
    Decision, decide, describe_listed_commands, is_oracle_tool, names_branch, run_command,
    touches_git_branch,
};
use crate::infra::tools::snapshot::Snapshot;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::task::spawn_blocking;

use std::path::Path;

/// What roles and agents can use outside of CODE mode. `run_read` is in `shell` too, as the
/// others refuse what it can run.
const SHARED_TOOLKITS: [(&str, &str, &[&str]); 4] = [
    (
        "read",
        "Read the files of the project and its git history.",
        &["run_read"],
    ),
    (
        "edit",
        "Change the files of the project. The user accepts each change.",
        &[
            "run_read",
            "edit_file",
            "write_file",
            "move_file",
            "delete_file",
        ],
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

#[derive(Debug, Default, Clone, Copy)]
pub struct HarnessTools {
    on_release: Option<fn(&AppContext)>,
}

impl HarnessTools {
    pub fn with_release_hook(on_release: fn(&AppContext)) -> Self {
        Self {
            on_release: Some(on_release),
        }
    }
}

#[async_trait::async_trait]
impl NativeTools for HarnessTools {
    fn toolkits(&self, settings: &Settings, root: &std::path::Path) -> Vec<NativeToolkit> {
        let has_servers = has_configured_language_servers(&settings.harness.read(), root);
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

    fn describe(
        &self,
        functions: &mut Vec<FunctionDeclaration>,
        settings: &Settings,
        root: &std::path::Path,
    ) {
        describe_listed_commands(functions, &settings.harness.read());
        describe_code_tools(functions, &settings.harness.read(), root);
    }

    async fn try_eval(
        &self,
        context: &AppContext,
        call: &ToolCall,
        abort_signal: Option<AbortSignal>,
    ) -> Option<Value> {
        // A delegation waits for its subagent, whose own tools take this lock: taking it here
        // too would deadlock. Every other harness tool is serialized with Git checkouts.
        let _worktree = if is_delegate_tool(&call.name) {
            None
        } else {
            Some(crate::infra::harness::board::lock::WORKTREE.lock().await)
        };
        let output = eval_tool(context, call, abort_signal).await?;
        if call.name == "release_deliverable"
            && output.get("error").is_none()
            && let Some(on_release) = self.on_release
        {
            on_release(context);
        }
        // Now, as the user may change the documents while the next tools run.
        // The backlogger may have written before it failed.
        let has_written = output.get("error").is_none() || call.name == "dispatch_backlogger";
        if has_written && let Err(err) = record_seen(context, call) {
            say!(Warning, "{err:#}");
        }
        Some(output)
    }

    fn after_calls(&self, context: &AppContext, results: &[ToolResult]) {
        for result in results {
            let detail = preview(&result.output, 200);
            log_tool_event(context, "tool_result", &result.call, &detail);
        }
    }
}

/// `None` if it is not a tool of the harness.
async fn eval_tool(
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
    match refuse_erasing(context, call) {
        Ok(None) => {}
        Ok(Some(refusal)) => return Some(refusal),
        Err(err) => return Some(error_output(&err)),
    }
    if let Some(refusal) = refuse_scope(context, call) {
        return Some(refusal);
    }
    if call.name == "dispatch_backlogger"
        && let Some(deliverable) = call.arguments["deliverable"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        && let Ok(dir) = project_harness_dir()
        && let Err(err) =
            crate::infra::harness::agents::blackboard_tools::ensure_lead_deliverable_scope(
                &dir,
                current_pilot(context).as_deref(),
                deliverable.trim(),
            )
    {
        return Some(error_output(&err));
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
    match check_review(context, call) {
        Ok(None) => {}
        Ok(Some(refusal)) => return Some(refusal),
        Err(err) => return Some(error_output(&err)),
    }
    if is_control_tool(&call.name) {
        crate::infra::harness::board::attempts::use_limits(&context.settings.harness_limits());
        crate::infra::harness::workspace::stamp::use_settings(&context.settings.harness.read());
        let output = match check_report(context, call, abort_signal).await {
            Ok(None) => eval_control(call),
            Ok(Some(refusal)) => refusal,
            Err(err) => error_output(&err),
        };
        return Some(output);
    }
    if is_blackboard_tool(&call.name) {
        let role = current_pilot(context);
        let output = eval_blackboard_tool(&call.name, &call.arguments, role.as_deref());
        return Some(to_output(output));
    }
    if is_oracle_tool(&call.name) {
        let result = match call.name.as_str() {
            "get_git_diff" => eval_git_diff(&context.settings, &call.arguments),
            _ => eval_shell_command(context, call, abort_signal).await,
        };
        return Some(to_output(result.map(Some)));
    }
    if is_edit_tool(&call.name) {
        return Some(to_output(edit(context, call, abort_signal).await.map(Some)));
    }
    if call.name == "rename_symbol" {
        return Some(to_output(
            rename(context, call, abort_signal).await.map(Some),
        ));
    }
    if is_code_tool(&call.name) {
        let settings = &context.settings;
        let has_run_write = can_use_run_write(context);
        let result = match context.project() {
            Ok(root) => eval_code_tool(settings, &root, &call.name, &call.arguments, abort_signal)
                .await
                .map_err(|err| rewrite_dotfile_error(err, has_run_write)),
            Err(err) => Err(err),
        };
        return Some(to_output(result.map(Some)));
    }
    if is_delegate_tool(&call.name) {
        return Some(delegate(context, call, abort_signal).await);
    }
    None
}

/// What the user changed in a document is told to the agent before it writes over it.
fn refuse_erasing(context: &AppContext, call: &ToolCall) -> Result<Option<Value>> {
    let Some(pilot) = current_pilot(context) else {
        return Ok(None);
    };
    let dir = project_harness_dir()?;
    let seen = Seen::by(&dir, &pilot);
    seen.map_or(Ok(None), |v| v.refuse(&call.name))
}

fn record_seen(context: &AppContext, call: &ToolCall) -> Result<()> {
    let Some(pilot) = current_pilot(context) else {
        return Ok(());
    };
    let dir = project_harness_dir()?;
    let seen = Seen::by(&dir, &pilot);
    seen.map_or(Ok(()), |v| v.record(&call.name))
}

fn current_pilot(context: &AppContext) -> Option<String> {
    dev_state(&context.conversation.read()).pilot.clone()
}

/// In a chat, nothing is recorded, and the branch of the user is theirs to change.
fn is_code_mode(context: &AppContext) -> bool {
    context.conversation.read().working_mode.is_dev() || current_pilot(context).is_some()
}

/// A chat has no commit of its own, nor a merge, for the user to check later.
fn approval(context: &AppContext) -> AskBefore {
    match is_code_mode(context) {
        true => context.settings.harness.read().ask_before,
        false => AskBefore::Edit,
    }
}

/// Who is asking something of the user.
fn speaker(context: &AppContext) -> String {
    if is_code_mode(context) {
        return current_pilot(context).unwrap_or_else(|| "_lead".to_string());
    }
    let conversation = context.conversation.read();
    let agent = conversation.agent_name().map(|v| v.to_string());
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
        &pilot,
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

fn log_auto_approved(context: &AppContext, tool: &str, detail: &str, mode: AutoMode) {
    if !is_code_mode(context) {
        return;
    }
    let pilot = current_pilot(context).unwrap_or_default();
    let entry = format!("{}: {}", mode.name(), detail);
    log_event(
        &context.settings.harness,
        &pilot,
        "auto_approved",
        tool,
        &entry,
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
        Err(err) => error_output(&err),
    }
}

/// With its causes: they say what to do. Some hold a whole reply of an API.
fn error_output(err: &anyhow::Error) -> Value {
    let error = truncate_tool_output_with(format!("{err:#}"), DEFAULT_MAX_TOOL_OUTPUT_CHARS);
    json!({"error": error})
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

/// The penguin is surprised: someone needs the user.
fn print_intervention_banner(context: &AppContext, message: &str) {
    let speaker = speaker(context);
    if crate::domain::ui_port::is_mascot_shown() {
        show!();
        let eye = crate::domain::ui_port::Eye::Surprised;
        crate::domain::ui_port::mascot_say(eye, ' ', &format!("{speaker} {message}"));
        return;
    }
    show!("\n───── INTERVENTION REQUIRED ─────");
    show!("{speaker} {message}");
    show!("────────────────────────────────");
}

fn can_use_run_write(context: &AppContext) -> bool {
    if let Some(pilot) = current_pilot(context) {
        return harness_role_tool_cap(&pilot).contains(&"run_write");
    }
    let conversation = context.conversation.read();
    let role = conversation.extract_role();
    conversation
        .select_functions(&role)
        .iter()
        .any(|f| f.name == "run_write")
}

fn rewrite_dotfile_error(err: anyhow::Error, can_use_run_write: bool) -> anyhow::Error {
    let text = err.to_string();
    if !text.contains(crate::infra::tools::dotfiles::REFUSED) {
        return err;
    }
    anyhow::anyhow!(crate::infra::tools::dotfiles::read_refusal_message(
        &text,
        can_use_run_write
    ))
}

/// Fail-closed: with an active pilot, a harness tool must be in that role's cap.
fn refuse_outside_role_cap(context: &AppContext, call: &ToolCall) -> Option<Value> {
    let name = call.name.as_str();
    let pilot = current_pilot(context)?;
    // The tools of the user would run in the project, not in the copy of the tester.
    if !HARNESS_TOOLS.contains(&name) && pilot != "_tester" {
        return None;
    }
    let tools = harness_role_tool_cap(&pilot);
    if tools.contains(&name) {
        return None;
    }
    Some(json!({"error": format!(
        "`{name}` was not run, as it is not a tool of `{pilot}`. Its tools are `{}`. Go on with \
         these, and if the work needs more, say what is missing when you report or answer.",
        tools.join("`, `")
    )}))
}

/// A scope that the project does not allow would get its commits refused.
fn refuse_scope(context: &AppContext, call: &ToolCall) -> Option<Value> {
    if !matches!(call.name.as_str(), "add_deliverable" | "update_deliverable") {
        return None;
    }
    let scope = str_argument(call, "scope").trim();
    let allowed = context.settings.harness.read().commit_scopes.clone();
    if scope.is_empty() || allowed.is_empty() || allowed.iter().any(|v| v == scope) {
        return None;
    }
    Some(json!({"error": format!(
        "`{scope}` is not a scope of this project: give one of {}, or none",
        allowed.join(", ")
    )}))
}

/// What an agent wants to change in an approved backlog, when it could make a task easier
/// to finish than what the user accepted. Once the build took a plan, the backlog is a draft
/// again for the next increment, but what the build started stays approved.
fn backlog_change(call: &ToolCall) -> Option<String> {
    let dir = project_harness_dir().ok()?;
    let backlog = simple_state(&dir, "backlog.yaml").ok()?;
    let approved = backlog.status == Some(Status::Approved) || touches_started(&dir, call);
    approved
        .then(|| describe_backlog_change(&dir, call))
        .flatten()
}

/// Whether `call` changes a deliverable that the build started, or one of its tasks.
fn touches_started(dir: &Path, call: &ToolCall) -> bool {
    use crate::infra::harness::board::run::DeliverableStatus;
    let deliverable = match call.name.as_str() {
        "add_task" | "update_deliverable" | "remove_deliverable" => {
            str_argument(call, "deliverable").to_string()
        }
        "update_task" | "remove_task" => match read_task(dir, str_argument(call, "task_id")) {
            Ok(task) => task.deliverable.clone(),
            Err(_) => return false,
        },
        _ => return false,
    };
    let runs = crate::infra::harness::board::run::load_deliverable_runs(dir).unwrap_or_default();
    runs.get(&deliverable).is_some_and(|v| {
        !matches!(
            v.status,
            DeliverableStatus::Drafting | DeliverableStatus::Planned | DeliverableStatus::Stale
        )
    })
}

fn describe_backlog_change(dir: &Path, call: &ToolCall) -> Option<String> {
    let id = str_argument(call, "task_id");
    let oracle = str_argument(call, "oracle").trim();
    match call.name.as_str() {
        "add_task" => {
            let title = str_argument(call, "title");
            let deliverable = str_argument(call, "deliverable");
            Some(format!(
                "add a task to {deliverable}: {title}\n  success command: {oracle}"
            ))
        }
        "remove_task" => Some(format!("remove {id}")),
        "update_task" => describe_task_change(dir, call),
        "add_deliverable" => {
            let title = str_argument(call, "title");
            let acceptance = str_argument(call, "acceptance").trim();
            Some(format!(
                "add a deliverable: {title}\n  acceptance command: {acceptance}"
            ))
        }
        "remove_deliverable" => {
            let id = str_argument(call, "deliverable");
            Some(format!("remove {id} and its tasks"))
        }
        "update_deliverable" => describe_deliverable_change(dir, call),
        _ => None,
    }
}

fn describe_task_change(dir: &Path, call: &ToolCall) -> Option<String> {
    let (id, change) =
        crate::infra::harness::agents::blackboard_tools::parse_update_task_args(&call.arguments)
            .ok()?;
    let task = read_task(dir, &id).ok()?;
    let live = crate::infra::harness::board::run::task_run(dir, &id).ok()?;
    if live.status != crate::infra::harness::board::run::TaskStatus::Pending
        || live.outline.is_some()
    {
        return None;
    }
    if let Some(title) = change.title.as_deref()
        && title.trim().is_empty()
    {
        return None;
    }
    let mut changes = vec![];
    if let Some(oracle) = change
        .oracle
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != task.oracle)
    {
        changes.push(format!(
            "change the success command of {id}\n  from: {}\n  to:   {oracle}",
            task.oracle
        ));
    }
    if let Some(title) = change
        .title
        .as_deref()
        .map(str::trim)
        .filter(|v| *v != task.title)
    {
        changes.push(format!(
            "change the title of {id}\n  from: {}\n  to:   {title}",
            task.title
        ));
    }
    if let Some(description) = change
        .description
        .as_deref()
        .filter(|v| *v != task.description)
    {
        changes.push(format!(
            "change the description of {id} ({} chars)",
            description.chars().count()
        ));
    }
    if let Some(depends_on) = change
        .depends_on
        .as_deref()
        .filter(|v| *v != task.depends_on.as_slice())
    {
        changes.push(format!(
            "change dependencies of {id} to [{}]",
            depends_on.join(", ")
        ));
    }
    if let Some(covers) = change
        .covers
        .as_deref()
        .filter(|v| *v != task.covers.as_slice())
    {
        let dropped: Vec<&str> = task
            .covers
            .iter()
            .filter(|v| !covers.contains(v))
            .map(String::as_str)
            .collect();
        if !dropped.is_empty() {
            changes.push(format!("stop covering {} in {id}", dropped.join(", ")));
        } else {
            changes.push(format!(
                "change covered objectives of {id} to [{}]",
                covers.join(", ")
            ));
        }
    }
    if let Some(validation_only) = change
        .validation_only
        .filter(|v| *v != task.validation_only)
    {
        let label = if validation_only { "mark" } else { "unmark" };
        changes.push(format!("{label} {id} as validation_only"));
    }
    (!changes.is_empty()).then(|| changes.join("\n"))
}

/// A new acceptance command, or fewer objectives, could make it easier to accept.
fn describe_deliverable_change(dir: &Path, call: &ToolCall) -> Option<String> {
    let id = str_argument(call, "deliverable");
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir).ok()?;
    let deliverable = deliverables.iter().find(|d| d.id == id)?;
    let mut changes = vec![];
    let acceptance = str_argument(call, "acceptance").trim();
    if !acceptance.is_empty() && acceptance != deliverable.acceptance {
        changes.push(format!(
            "change the acceptance command of {id}\n  from: {}\n  to:   {acceptance}",
            deliverable.acceptance
        ));
    }
    let covers = call.arguments["covers"].as_array().map(|v| {
        let ids = v.iter().filter_map(|v| v.as_str());
        ids.map(String::from).collect::<Vec<_>>()
    });
    if let Some(covers) = covers {
        let dropped: Vec<&str> = deliverable
            .covers
            .iter()
            .filter(|v| !covers.contains(v))
            .map(String::as_str)
            .collect();
        if !dropped.is_empty() {
            changes.push(format!("stop covering {} in {id}", dropped.join(", ")));
        }
    }
    (!changes.is_empty()).then(|| changes.join("\n"))
}

async fn ask_backlog_change(context: &AppContext, change: &str) -> bool {
    let mode = context.settings.auto_mode();
    if mode.auto_approves_backlog() {
        let detail = printable(change);
        say!(
            Dim,
            "Auto-approved ({}): backlog change — {detail}",
            mode.badge()
        );
        log_auto_approved(context, "backlog", &detail, mode);
        return true;
    }
    if !*IS_STDIN_TERMINAL {
        tell_refused(&format!("not done: {}", printable(change)));
        return false;
    }
    let Some(_turn) = crate::infra::harness::runtime::turns::turn_async(&format!(
        "A change to the backlog: {change}"
    ))
    .await
    else {
        return false;
    };
    print_intervention_banner(context, &format!("wants to {}", printable(change)));
    let answer = spawn_blocking(|| confirm("Accept this change to the backlog?", false)).await;
    matches!(answer, Ok(Some(true)))
}

/// The tests of the developer have the same blind spots as the code, and those that an agent
/// chooses to run may not be all of them. Returns why the review cannot approve it yet, if so.
fn check_review(context: &AppContext, call: &ToolCall) -> Result<Option<Value>> {
    if call.name != "finish_review" || str_argument(call, "verdict") != "APPROVED" {
        return Ok(None);
    }
    // When a global review will run at the end, the tester requirement is enforced there;
    // when there is no global review (`merge_after: deliverable` or `review_global: false`),
    // each deliverable review is the only review and requires the tester to have run a test.
    let has_global_review = context.settings.harness.read().effective_review_global();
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
                  `ask_tester` to try what the existing tests do not, objective by objective, \
                  then decide from its report."
    })))
}

/// Any oracle run by the tester counts, listed in `test_commands` or not: the allowlist only
/// spares the user from approving each command. A test that fails is a result: the reviewer
/// decides.
fn is_test_run(tool: &str, output: &Value) -> bool {
    tool == "run_oracle" && output["exit_code"].is_number()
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
        say!(
            Failed,
            "{} changed files outside its outline: {files}",
            task.id
        );
        log_tool_event(context, "outside_outline", call, &files);
        return Ok(Some(refusal));
    }
    let project = std::env::current_dir().context("Unable to read current directory")?;
    let settings = &context.settings;
    let refusal = verify_task(settings, &project, &task, abort_signal.clone()).await?;
    if refusal.is_some() || approval(context) == AskBefore::Merge {
        return Ok(refusal);
    }
    if !crate::infra::harness::workspace::git::is_git_dirty()? {
        return Ok(None);
    }
    let mode = context.settings.auto_mode();
    if mode.auto_approves_commits() {
        say!(Dim, "Auto-approved ({}): commit {}.", mode.badge(), task.id);
        log_auto_approved(context, "commit", &task.id, mode);
        return Ok(None);
    }
    let title = match str_argument(call, "title").trim() {
        "" => &task.title,
        title => title,
    };
    let commit_type = CommitType::parse(str_argument(call, "type"))?;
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
        } => Ok(None),
        CommitDecision::Commit {
            is_changed: true, ..
        } => {
            say!(Next, "You changed files: checking again.");
            let refusal = verify_task(settings, &project, &task, abort_signal).await?;
            Ok(refusal.map(|mut refusal| {
                refusal["user"] = "The user also changed files: keep their changes.".into();
                refusal
            }))
        }
        CommitDecision::SendBack(text) => Ok(Some(json!({
            "error": "not committed: the user wants changes. Make them, then report again",
            "user_feedback": text,
        }))),
        CommitDecision::Stop => {
            if let Some(signal) = abort_signal {
                signal.set_ctrlc();
            }
            Ok(Some(
                json!({"error": "not committed: the user stopped here"}),
            ))
        }
    }
}

async fn edit(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    if let Some(copy) = current_copy(context)? {
        return edit_copy(&copy, call);
    }
    let project = context.project()?;
    let edit = Edit::prepare(&project, &call.name, &call.arguments)?;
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
    print_diff(&edit.describe()?, MAX_DIFF_LINES);
    Ok(json!({"output": edit.apply()?}))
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
    let danger = danger.map(|v| format!("\n{WARNING} {}.", printable(&v)));
    let message = format!("wants to change files.{}", danger.unwrap_or_default());
    let Some(_turn) = crate::infra::harness::runtime::turns::turn_async("A change to files").await
    else {
        return Some(json!({"error": REFUSED}));
    };
    print_intervention_banner(context, &message);
    ask_edit(diff).await
}

async fn rename(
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

fn eval_control(call: &ToolCall) -> Value {
    let Ok(dir) = project_harness_dir() else {
        return json!({"error": format!("Unable to evaluate control tool `{}`", call.name)});
    };
    eval_control_tool_in(&dir, &mut ReplPrompter, &call.name, &call.arguments)
        .unwrap_or_else(|err| error_output(&err))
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
            "_tester may only add tests. Put back in its copy: {files}"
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

async fn eval_shell_command(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let line = str_argument(call, "command").to_string();
    let copy = current_copy(context)?;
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
    let result = match job {
        Ok(mut plan) => {
            plan.env = env;
            run_command(settings, Job::Plan(plan), timeout_secs, abort_signal).await
        }
        Err((line, cwd)) => {
            let job = match context.editor {
                Some(_) => Job::unattended(line, cwd),
                None => Job::Approved { line, cwd, env },
            };
            run_command(settings, job, timeout_secs, abort_signal).await
        }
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

/// The branch of the user, which gets the work at the end.
fn base_branch(context: &AppContext) -> Option<String> {
    if !is_code_mode(context) {
        return None;
    }
    spec_state(&project_harness_dir().ok()?).ok()?.base_branch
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
    use super::{
        Caller, HarnessTools, ask_commit, describe_backlog_change, is_test_run, names_branch,
    };
    use crate::base::create_abort_signal;
    use crate::domain::client::ToolCall;
    use crate::domain::config::settings::{AskBefore, Settings};
    use crate::infra::chat::{AppContext, Input, NativeTools, eval_input_calls, eval_tool_calls};
    use crate::infra::harness::runtime::dev_state::dev_state_mut;
    use crate::infra::harness::runtime::routing::is_caller_asked;
    use crate::infra::harness::test_support::CWD_TEST_LOCK;
    use crate::infra::sys::git;

    use serde_json::{Value, json};

    use std::path::Path;
    use std::sync::Arc;

    fn test_config() -> AppContext {
        AppContext::default().with_native_tools(Arc::new(HarnessTools::default()))
    }

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall::new(name.to_string(), args, Some(format!("id-{name}")))
    }

    #[tokio::test]
    async fn harness_tools_wait_for_the_worktree_lock() {
        let worktree = crate::infra::harness::board::lock::WORKTREE.lock().await;
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            started_tx.send(()).unwrap();
            let output = HarnessTools::default()
                .try_eval(&AppContext::default(), &call("read_specs", json!({})), None)
                .await;
            done_tx.send(output.is_some()).unwrap();
        });
        started_rx.await.unwrap();
        tokio::task::yield_now().await;
        assert!(matches!(
            done_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        drop(worktree);
        let completed = tokio::time::timeout(std::time::Duration::from_secs(2), done_rx)
            .await
            .expect("the tool did not resume after the worktree lock was released");
        assert!(completed.unwrap());
        task.await.unwrap();
    }

    #[tokio::test]
    async fn harness_tool_outside_role_cap_is_refused() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("_dev".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("ask_explorer", json!({"question": "x"}))],
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        let err = results[0].output["error"].as_str().unwrap();
        assert!(err.contains("is not a tool of"), "err: {err}");
        assert!(err.contains("ask_explorer"), "err: {err}");
        assert!(err.contains("_dev"), "err: {err}");
        assert!(err.contains("Its tools are"), "err: {err}");
    }

    #[test]
    fn an_agent_is_refused_over_what_the_user_changed() {
        in_repository("seen", |_| {
            let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
            crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
            let config = test_config();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let run = |pilot: &str, tool: &str, arguments: Value| {
                dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
                let calls = vec![call(tool, arguments)];
                let results = runtime.block_on(eval_tool_calls(&config, calls, None));
                results.unwrap().remove(0).output
            };
            let spec =
                |title: &str| json!({"title": title, "given": "g", "when": "w", "then": "t"});
            let added = run("_specifier", "add_spec", spec("mine"));
            assert!(added["error"].is_null(), "{added}");
            let path = dir.join("specs.yaml");
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, text.replace("mine", "yours")).unwrap();
            let refused = run("_specifier", "add_spec", spec("more"));
            assert!(
                refused["changes"].as_str().unwrap().contains("yours"),
                "{refused}"
            );
            let added = run("_specifier", "add_spec", spec("more"));
            assert!(added["error"].is_null(), "{added}");
            let specs = std::fs::read_to_string(&path).unwrap();
            assert!(specs.contains("yours") && specs.contains("more"), "{specs}");
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    #[tokio::test]
    async fn other_commands_always_need_the_user() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("_dev".to_string());
        for approval in [AskBefore::Edit, AskBefore::Commit, AskBefore::Merge] {
            config.settings.harness.write().ask_before = approval;
            assert_other_commands_refused(&config).await;
        }
    }

    async fn assert_other_commands_refused(config: &AppContext) {
        for tool in ["run_write", "run_oracle"] {
            let line = "echo x | tee /tmp/penpen-teeT > /dev/null && echo done &";
            let calls = vec![call(tool, json!({"command": line}))];
            let results = eval_tool_calls(config, calls, None).await.unwrap();
            assert_eq!(results[0].output["error"], super::REFUSED, "{tool}");
        }
    }

    #[test]
    fn an_agent_is_told_the_cause_and_what_to_do() {
        in_repository("explained", |dir| {
            std::fs::write(dir.join("a.rs"), "one();\none();\n").unwrap();
            let config = test_config();
            config.settings.harness.write().ask_before = AskBefore::Merge;
            dev_state_mut(&mut config.conversation.write()).pilot = Some("_dev".to_string());
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let error = |tool: &str, args: Value| {
                let calls = vec![call(tool, args)];
                let results = runtime.block_on(eval_tool_calls(&config, calls, None));
                let output = results.unwrap().remove(0).output;
                format!("{} {}", output["error"], output["reason"])
            };
            let edit = |old: &str| json!({"path": "a.rs", "old_text": old, "new_text": "two"});
            let absent = error("edit_file", edit("three"));
            assert!(absent.contains("Copy it exactly"), "{absent}");
            let ambiguous = error("edit_file", edit("one"));
            assert!(ambiguous.contains("add the lines around it"), "{ambiguous}");
            let outside = error("read_specs", json!({}));
            assert!(
                outside.contains("`edit_file`") && outside.contains("`report_task`"),
                "{outside}"
            );
            let refused = error("run_oracle", json!({"command": "python3 x.py"}));
            assert!(refused.contains("is not allowed here"), "{refused}");
            assert!(!refused.contains("Try again"), "{refused}");
            let read = error("run_read", json!({"command": "python3 x.py"}));
            assert!(
                read.contains("Try again with the commands listed"),
                "{read}"
            );
        });
    }

    #[test]
    fn a_long_diff_is_read_to_its_end() {
        in_repository("long-diff", |dir| {
            let git = |args: &[&str]| assert!(git(args).unwrap().0, "{args:?}");
            git(&["config", "user.name", "t"]);
            git(&["config", "user.email", "t@example.com"]);
            for name in ["a.txt", "m.txt", "z.txt"] {
                std::fs::write(dir.join(name), "old\n").unwrap();
            }
            git(&["add", "."]);
            git(&["commit", "-qm", "x"]);
            let long: String = (0..1500).map(|i| format!("line number {i} é\n")).collect();
            std::fs::write(dir.join("a.txt"), &long).unwrap();
            std::fs::write(dir.join("m.txt"), "middle\n").unwrap();
            std::fs::write(dir.join("z.txt"), "the end\n").unwrap();
            let config = test_config();
            dev_state_mut(&mut config.conversation.write()).pilot = Some("_fixer".to_string());
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let read = |args: Value| {
                let calls = vec![call("get_git_diff", args)];
                runtime
                    .block_on(eval_tool_calls(&config, calls, None))
                    .unwrap()
                    .remove(0)
                    .output
            };
            let mut page = read(json!({}));
            assert_eq!(page["files_after"], json!(["m.txt", "z.txt"]), "{page}");
            let mut whole = page["diff"].as_str().unwrap().to_string();
            while let Some(from) = page["next_line"].as_u64() {
                page = read(json!({"from_line": from}));
                whole += page["diff"].as_str().unwrap();
                assert!(whole.len() < 100_000, "{page}");
            }
            let (_, expected, _) = crate::infra::sys::git(&["diff", "HEAD"]).unwrap();
            assert_eq!(whole.trim_end(), expected.trim_end());
            let past = read(json!({"from_line": 99_999}))["error"].to_string();
            assert!(past.contains("lines"), "{past}");
        });
    }

    #[test]
    fn a_skipped_audit_opens_the_plan_and_stays_skipped() {
        use crate::infra::harness::board::state::{Phase, current_phase, read_state_file};
        use crate::infra::harness::board::transitions::update_state_typed;
        in_repository("skipped-audit", |_| {
            let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
            crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
            // Left by the round before.
            crate::infra::harness::board::setup::ensure_blackboard_file(&dir, "audit.md").unwrap();
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "specs.yaml",
                &[("status", "LOCKED")],
            )
            .unwrap();
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "audit.md",
                &[("gate", "SKIPPED")],
            )
            .unwrap();
            assert_eq!(current_phase(&dir).unwrap(), Phase::Phase3Plan);
            crate::infra::harness::flow::phases::apply_phase_command("plan").unwrap();
            let audit = read_state_file(&dir, "audit.md").unwrap();
            assert!(
                audit.contains(&("gate".into(), "SKIPPED".into())),
                "{audit:?}"
            );

            let config = test_config();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let run = |pilot: &str, tool: &str, arguments: Value| {
                dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
                let results = eval_tool_calls(&config, vec![call(tool, arguments)], None);
                runtime.block_on(results).unwrap().remove(0).output
            };
            let read = run("_reviewer", "read_audit", json!({}));
            assert!(read["content"].is_null(), "an old audit: {read}");
            assert!(read["skipped"].is_string(), "{read}");

            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "architecture.md",
                &[("status", "APPROVED")],
            )
            .unwrap();
            let deliverable = json!({"title": "all", "covers": ["OBJ-1"], "acceptance": "true"});
            let added = run("_planner", "add_deliverable", deliverable);
            assert_eq!(added["deliverable"], "D-1", "{added}");
            let task =
                json!({"deliverable": "D-1", "title": "t", "oracle": "true", "covers": ["OBJ-1"]});
            assert!(run("_backlogger", "add_task", task)["error"].is_null());
            let finished = run("_planner", "finish_backlog", json!({}));
            assert!(finished["error"].is_null(), "{finished}");

            std::fs::remove_file(dir.join("audit.md")).unwrap();
            crate::infra::harness::flow::phases::apply_phase_command("specs").unwrap();
            let audit = read_state_file(&dir, "audit.md").unwrap();
            assert!(
                audit.contains(&("gate".into(), "PENDING".into())),
                "{audit:?}"
            );
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    #[test]
    fn the_plan_skips_an_audit_without_a_verdict_on_these_specs() {
        use crate::infra::harness::board::state::read_state_file;
        use crate::infra::harness::board::transitions::update_state_typed;
        use crate::infra::harness::flow::phases::apply_phase_command;
        in_repository("plan-without-audit", |_| {
            let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
            crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
            let gate = || {
                let state = read_state_file(&dir, "audit.md").unwrap();
                state.into_iter().find(|v| v.0 == "gate").map(|v| v.1)
            };
            // Straight from the specs: there is no `audit.md`.
            apply_phase_command("plan").unwrap();
            assert_eq!(gate().as_deref(), Some("SKIPPED"));

            apply_phase_command("specs").unwrap();
            apply_phase_command("audit").unwrap();
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "audit.md",
                &[("verdict", "GO")],
            )
            .unwrap();
            apply_phase_command("plan").unwrap();
            assert_eq!(gate().as_deref(), Some("APPROVED"));

            // That `audit.md` is now of the specs before.
            apply_phase_command("specs").unwrap();
            assert!(dir.join("audit.md").exists());
            apply_phase_command("plan").unwrap();
            assert_eq!(gate().as_deref(), Some("SKIPPED"));
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    #[test]
    fn the_lead_routes_the_task_and_sums_up_the_execution() {
        use crate::infra::harness::agents::lead;
        use crate::infra::harness::board::backlog::{PlannedTask, mark_task_done, save_tasks};
        in_repository("lead-route", |_| {
            let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
            crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
            let task = json!({"id": "T-1", "title": "t", "oracle": "true"});
            let task: PlannedTask = serde_json::from_value(task).unwrap();
            save_tasks(&dir, &[task]).unwrap();
            let config = test_config();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let run = |pilot: &str, tool: &str, arguments: Value| {
                dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
                let results = eval_tool_calls(&config, vec![call(tool, arguments)], None);
                runtime.block_on(results).unwrap().remove(0).output
            };
            let route = |next: &str| json!({"next": next, "instructions": "look at the parser"});

            let refused = run("_dev", "route_task", route("user"))["error"].to_string();
            assert!(refused.contains("not a tool of"), "{refused}");
            let refused_backlog = run("_lead", "read_tasks", json!({}))["error"].to_string();
            assert!(
                refused_backlog.contains("not a tool of"),
                "{refused_backlog}"
            );
            let unknown = run("_lead", "route_task", route("tester"))["error"].to_string();
            assert!(unknown.contains("`next`"), "{unknown}");
            assert_eq!(lead::take_route(), None);
            let chosen = run("_lead", "route_task", route("fixer"));
            assert!(chosen["error"].is_null(), "{chosen}");
            assert_eq!(lead::take_route().unwrap().next, lead::Next::Fixer);
            assert_eq!(lead::take_route(), None);
            for delegation in ["dispatch_dev", "dispatch_fixer"] {
                let error =
                    run("_lead", delegation, json!({"task_id": "T-1"}))["error"].to_string();
                assert!(error.contains("not a tool of"), "{delegation}: {error}");
            }

            use crate::infra::harness::board::run;
            let summary = json!({"summary": "# Execution of D-1\n\nT-1 was hard."});
            run::start_deliverable(&dir, "D-1", "base").unwrap();
            let early = run("_lead", "finish_execution", summary.clone())["error"].to_string();
            assert!(early.contains("T-1"), "{early}");
            let none = run("_reviewer", "read_execution", json!({"deliverable": "D-1"}));
            assert!(none["missing"].is_string(), "{none}");
            mark_task_done(&dir, "T-1").unwrap();
            let done = run("_lead", "finish_execution", summary);
            assert_eq!(done["file"], "deliverables/D-1/execution.md", "{done}");
            assert!(!crate::infra::harness::agents::control::execution_approved(&dir).unwrap());
            run::build_and_approve(&dir, "D-1").unwrap();
            assert!(crate::infra::harness::agents::control::execution_approved(&dir).unwrap());
            // Entering the execution again keeps what is finished.
            crate::infra::harness::flow::phases::apply_phase_command("exec").unwrap();
            assert!(crate::infra::harness::agents::control::execution_approved(&dir).unwrap());
            let listed = run("_specifier", "read_execution", json!({}));
            assert_eq!(listed["deliverables"][0]["summary"], true, "{listed}");
            let read = run(
                "_specifier",
                "read_execution",
                json!({"deliverable": "D-1"}),
            );
            assert!(read["content"].as_str().unwrap().contains("T-1 was hard."));

            let commits = ["feat(T-1): t".to_string()];
            let request = lead::build_summary_request(&dir, "D-1", &commits, 10_000).unwrap();
            assert!(request.contains("look at the parser"), "{request}");
            assert!(request.contains("feat(T-1): t"), "{request}");
            let plain = lead::plain_summary(&dir, "D-1", true, &commits).unwrap();
            assert!(
                plain.contains("T-1 (done, failed at least once)"),
                "{plain}"
            );
            assert!(plain.contains("accepted by the user"), "{plain}");
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    #[test]
    fn the_planner_reads_the_backlog_and_knows_who_wrote_it() {
        in_repository("planner-backlog", |_| {
            let dir = crate::infra::harness::workspace::project::project_harness_dir().unwrap();
            crate::infra::harness::workspace::setup::init_blackboard(&dir, "main").unwrap();
            crate::infra::harness::board::backlog::ensure_backlog_file(&dir).unwrap();
            let config = test_config();
            dev_state_mut(&mut config.conversation.write()).pilot = Some("_planner".to_string());
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let calls = vec![call("read_tasks", json!({}))];
            let read = runtime
                .block_on(eval_tool_calls(&config, calls, None))
                .unwrap();
            assert!(read[0].output["error"].is_null(), "{}", read[0].output);

            let seen = crate::infra::harness::board::seen::Seen::by(&dir, "_planner").unwrap();
            let path = dir.join("backlog.yaml");
            let write = |line: &str| {
                let text = std::fs::read_to_string(&path).unwrap();
                std::fs::write(&path, text + line).unwrap();
            };
            write("# by the backlogger\n");
            seen.record("dispatch_backlogger").unwrap();
            assert_eq!(seen.take_changes().unwrap(), None);
            write("# by the user\n");
            assert!(seen.refuse("dispatch_backlogger").unwrap().is_some());
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    /// Runs in a new repository, which is the current folder meanwhile.
    fn in_repository(tag: &str, test: impl FnOnce(&Path)) {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let dir = std::env::temp_dir().join(format!("penpen-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        assert!(git(&["init", "-q"]).unwrap().0);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&dir)));
        std::env::set_current_dir(previous).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn agents_change_files_freely_unless_the_user_checks_each_change() {
        in_repository("free-edits", |dir| {
            std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
            let config = test_config();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let write = |pilot: Option<&str>, approval: AskBefore, path: &str| {
                dev_state_mut(&mut config.conversation.write()).pilot =
                    pilot.map(|v| v.to_string());
                config.settings.harness.write().ask_before = approval;
                let _ = std::fs::remove_file(dir.join(path));
                let calls = vec![call("write_file", json!({"path": path, "content": "x"}))];
                let results = runtime.block_on(eval_tool_calls(&config, calls, None));
                let output = results.unwrap().remove(0).output;
                (dir.join(path).exists(), output.to_string())
            };
            // Tests have no terminal, so what asks is refused.
            for (pilot, approval, path, expected) in [
                (Some("_dev"), AskBefore::Edit, "a.rs", false),
                (Some("_dev"), AskBefore::Commit, "a.rs", true),
                (Some("_dev"), AskBefore::Merge, "a.rs", true),
                (Some("_dev"), AskBefore::Merge, ".env", false),
                // Without its copy, it changes nothing, not even tests.
                (Some("_tester"), AskBefore::Merge, "a.rs", false),
                (Some("_tester"), AskBefore::Commit, "tests/a.rs", false),
                (Some("_reviewer"), AskBefore::Merge, "a.rs", false),
                // A chat.
                (None, AskBefore::Merge, "a.rs", false),
            ] {
                let (is_written, output) = write(pilot, approval, path);
                assert_eq!(
                    is_written, expected,
                    "{pilot:?} {approval:?} {path}: {output}"
                );
            }
        });
    }

    #[test]
    fn nothing_is_committed_without_the_user() {
        in_repository("no-commit", |dir| {
            for name in ["user.name", "user.email"] {
                assert!(git(&["config", name, "t@example.com"]).unwrap().0);
            }
            assert!(
                git(&["commit", "-q", "--allow-empty", "-m", "x"])
                    .unwrap()
                    .0
            );
            let settings = Settings::default();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let ask = || {
                let decision = ask_commit(&settings, dir, "feat(T-1): x", true);
                runtime.block_on(decision).unwrap()
            };
            let nothing = super::CommitDecision::Commit {
                is_changed: false,
                viewed: false,
                asked: false,
            };
            assert_eq!(ask(), nothing);
            std::fs::write(dir.join("a.txt"), "a").unwrap();
            assert_eq!(ask(), super::CommitDecision::Stop);
        });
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
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let status = || {
            let calls = vec![call("run_read", json!({"command": "cd sub && git status"}))];
            runtime.block_on(eval_tool_calls(&test_config(), calls, None))
        };
        let results = status();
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
        dev_state_mut(&mut config.conversation.write()).pilot = Some("_dev".to_string());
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
    fn agents_do_not_reach_the_folder_of_penpen() {
        in_repository("private", |dir| {
            let folder = dir.join(".penpen/harness");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("specs.yaml"), "SECRET plan\n").unwrap();
            std::fs::write(dir.join("seen.txt"), "SECRET seen\n").unwrap();
            let config = test_config();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            for line in [
                "cat .penpen/harness/specs.yaml",
                "cat .p*/harness/specs.yaml",
                "cd .penpen && ls",
                "grep -rn SECRET .",
                "rg --hidden --no-ignore SECRET",
                "rg --hidden --no-ignore -- SECRET .",
            ] {
                let calls = vec![call("run_read", json!({"command": line}))];
                let results = runtime.block_on(eval_tool_calls(&config, calls, None));
                let output = results.unwrap().remove(0).output.to_string();
                assert!(!output.contains("SECRET plan"), "{line}: {output}");
                let has_tool = line.starts_with("grep") || which::which("rg").is_ok();
                assert!(
                    !(line.contains("SECRET") && has_tool) || output.contains("SECRET seen"),
                    "{line}: {output}"
                );
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn what_tests_leave_running_is_stopped() {
        in_repository("left-running", |dir| {
            let script = "(sleep 1; echo late > late.txt) > /dev/null 2>&1 &\n";
            std::fs::write(dir.join("check.sh"), script).unwrap();
            let config = test_config();
            config.settings.harness.write().test_commands = vec!["sh check.sh".into()];
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let calls = vec![call("run_oracle", json!({"command": "sh check.sh"}))];
            let results = runtime.block_on(eval_tool_calls(&config, calls, None));
            assert_eq!(results.unwrap()[0].output["exit_code"], 0);
            std::thread::sleep(std::time::Duration::from_millis(1500));
            assert!(!dir.join("late.txt").exists());
        });
    }

    #[cfg(unix)]
    #[test]
    fn the_tester_works_in_its_copy() {
        in_repository("tester", |dir| {
            let commit = [
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "x",
            ];
            std::fs::create_dir(dir.join("tests")).unwrap();
            std::fs::write(dir.join("tests/old.py"), "assert True\n").unwrap();
            std::fs::write(dir.join("a.py"), "code\n").unwrap();
            assert!(git(&["add", "-A"]).unwrap().0 && git(&commit).unwrap().0);
            let config = test_config();
            config.settings.harness.write().test_commands = vec!["sh -c".into()];
            crate::infra::harness::workspace::project::keep_out_of_git(dir).unwrap();
            let turn =
                crate::infra::harness::agents::tester_turn::TesterTurn::start(&config).unwrap();
            dev_state_mut(&mut config.conversation.write()).pilot = Some("_tester".to_string());
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let run = |tool: &str, arguments: Value| {
                let results = eval_tool_calls(&config, vec![call(tool, arguments)], None);
                runtime.block_on(results).unwrap().remove(0).output
            };
            let write = |path: &str| run("write_file", json!({"path": path, "content": "new"}));
            assert!(write("tests/new.py")["error"].is_null());
            for path in ["tests/old.py", "a.py", "b.py"] {
                let error = write(path)["error"].to_string();
                assert!(error.contains("only add tests"), "{path}: {error}");
            }
            let in_project = dir.join("tests/escape.py").display().to_string();
            assert!(write(&in_project)["error"].is_string());
            for tool in [
                "delete_file",
                "move_file",
                "run_write",
                "rename_symbol",
                "my_own_tool",
            ] {
                let error = run(tool, json!({}))["error"].to_string();
                assert!(error.contains("not a tool of"), "{tool}: {error}");
            }
            let line = "sh -c 'echo weaker > tests/old.py; echo $CARGO_TARGET_DIR'";
            let output = run("run_oracle", json!({"command": line}));
            assert_eq!(output["exit_code"], 0, "{output}");
            assert!(
                output["undone"].to_string().contains("tests/old.py"),
                "{output}"
            );
            assert!(output["output"].to_string().contains("build-"), "{output}");

            let mut report = json!({});
            turn.report(&mut report).unwrap();
            assert!(
                report["tests_added"].to_string().contains("tests/new.py"),
                "{report}"
            );
            assert_eq!(report["tests_run"][0]["exit_code"], 0, "{report}");
            assert!(report["warning"].is_null(), "{report}");
            let dir_state =
                crate::infra::harness::workspace::project::project_harness_dir().unwrap();
            assert!(
                crate::infra::harness::board::state::load_state(&dir_state)
                    .unwrap()
                    .tester_ran_tests
            );

            let old = std::fs::read_to_string(dir.join("tests/old.py")).unwrap();
            assert_eq!(old, "assert True\n");
            assert!(!dir.join("tests/new.py").exists());

            std::fs::write(dir.join("a.py"), "changed meanwhile\n").unwrap();
            let mut report = json!({});
            turn.report(&mut report).unwrap();
            assert!(report["warning"].is_string(), "{report}");
        });
    }

    #[tokio::test]
    async fn code_tools_are_for_the_roles_that_look_for_code() {
        let config = test_config();
        for (pilot, expected) in [
            ("_explorer", "No language server is listed"),
            ("_dev", "is not a tool of"),
        ] {
            dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
            let calls = vec![call("find_symbol", json!({"symbol": "x"}))];
            let results = eval_tool_calls(&config, calls, None).await.unwrap();
            let error = results[0].output["error"].as_str().unwrap();
            assert!(error.contains(expected), "{pilot}: {error}");
        }
        // A server entry with empty `languages` also rejects `outline_file`.
        let empty_lang: crate::domain::config::settings::LanguageServerConfig =
            serde_json::from_value(json!({"command": "x", "languages": {}})).unwrap();
        config.settings.harness.write().language_servers = vec![empty_lang];
        dev_state_mut(&mut config.conversation.write()).pilot = Some("_explorer".to_string());
        let results = eval_tool_calls(
            &config,
            vec![call("outline_file", json!({"file": "src/main.rs"}))],
            None,
        )
        .await
        .unwrap();
        let error = results[0].output["error"].as_str().unwrap();
        assert!(error.contains("No language server is listed"), "{error}");
    }

    #[test]
    fn roles_and_agents_can_use_the_shared_toolkits() {
        let root = std::env::current_dir().unwrap();
        let names = |settings: &Settings| {
            let toolkits = HarnessTools::default()
                .toolkits(settings, &root)
                .into_iter();
            let names = toolkits.map(|(name, toolkit, declarations)| {
                let declared: Vec<_> = declarations.into_iter().map(|v| v.name).collect();
                assert_eq!(declared, toolkit.tools, "{name}");
                name
            });
            names.collect::<Vec<_>>()
        };
        let settings = Settings::default();
        assert_eq!(names(&settings), ["read", "edit", "shell"]);
        let server = serde_json::from_value(json!({"command": "x", "languages": {"rs": "rust"}}));
        settings.harness.write().language_servers = vec![server.unwrap()];
        assert_eq!(names(&settings), ["read", "edit", "shell", "code"]);

        // Runtime reload of `language_servers` adds and removes the `code` toolkit and declarations.
        let ctx =
            AppContext::default().with_native_tools(std::sync::Arc::new(HarnessTools::default()));
        ctx.conversation.write().use_tools = Some("code".into());
        let input = Input::from_str(&ctx, "hello", None);
        assert!(
            input.functions().is_empty(),
            "without LSP, `code` must not be advertised"
        );

        let server = serde_json::from_value(json!({"command": "x", "languages": {"rs": "rust"}}));
        ctx.settings.harness.write().language_servers = vec![server.unwrap()];
        let fns = input.functions();
        assert!(
            fns.iter().any(|f| f.name == "load_toolkit"
                && f.parameters
                    .properties
                    .as_ref()
                    .and_then(|p| p.get("name"))
                    .and_then(|n| n.enum_value.as_ref())
                    .is_some_and(|v| v.contains(&"code".to_string()))),
            "adding LSP at runtime must expose `code` toolkit"
        );

        ctx.settings.harness.write().language_servers.clear();
        assert!(
            input.functions().is_empty(),
            "removing LSP at runtime must remove `code` toolkit and declarations"
        );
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
        for name in ["run_write", "write_file", "read_specs", "finish_review"] {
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
        let task = json!({"id": "T-1", "title": "t", "oracle": "cargo test a b"});
        let tasks = [serde_json::from_value(task).unwrap()];
        crate::infra::harness::board::backlog::save_tasks(&dir, &tasks).unwrap();
        let change = |tool, mut args: Value| {
            args["task_id"] = "T-1".into();
            describe_backlog_change(&dir, &call(tool, args))
        };
        let reworded = change("update_task", json!({"oracle": "cargo test -- a b"})).unwrap();
        assert!(reworded.contains("from: cargo test a b"), "{reworded}");
        assert!(reworded.contains("to:   cargo test -- a b"), "{reworded}");
        assert!(change("remove_task", json!({})).is_some());
        assert!(change("add_task", json!({"title": "t"})).is_some());
        assert_eq!(
            change("update_task", json!({"oracle": "cargo test a b"})),
            None
        );
        assert_eq!(change("update_task", json!({"notes": "n"})), None);
        assert!(change("update_task", json!({"title": "new"})).is_some());
        assert!(change("update_task", json!({"description": "new"})).is_some());
        assert!(change("update_task", json!({"depends_on": ["T-2"]})).is_some());
        assert!(change("update_task", json!({"covers": ["OBJ-2"]})).is_some());
        assert!(
            change("update_task", json!({"validation_only": true}))
                .unwrap()
                .contains("validation_only")
        );
        assert_eq!(
            change("update_task", json!({"validation_only": false})),
            None
        );
        assert_eq!(change("update_task", json!({"unknown": 1})), None);
        assert_eq!(change("update_task", json!({"depends_on": [42]})), None);
        assert_eq!(change("update_task", json!({"title": "   "})), None);
        crate::infra::harness::board::run::save_outline(
            &dir,
            "T-1",
            crate::infra::harness::board::run::Outline {
                files: vec!["src/lib.rs".into()],
                body: "plan".into(),
                already_done: false,
                commit: "abc".into(),
            },
        )
        .unwrap();
        assert_eq!(
            change("update_task", json!({"oracle": "cargo test -- a b"})),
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
        // Any oracle run counts, listed in `test_commands` or not: the allowlist only
        // spares the user from approving each command.
        let has_run = |tool: &str, output: Value| is_test_run(tool, &output);
        let passed = || json!({"exit_code": 0});
        assert!(has_run("run_oracle", passed()));
        assert!(has_run(
            "run_oracle",
            json!({"exit_code": 0, "line": "make check"})
        ));
        // Failing tests are a result too: the reviewer decides.
        assert!(has_run("run_oracle", json!({"exit_code": 101})));
        let denied = json!({"error": "denied"});
        assert!(!has_run("run_oracle", denied));
        assert!(!has_run("run_read", passed()));
    }

    #[test]
    fn all_51_harness_tools_are_dispatched_internally() {
        // Otherwise it would fall through to the external executor.
        for name in crate::domain::harness::assets::HARNESS_TOOLS {
            let internal = crate::infra::harness::agents::control::is_control_tool(name)
                || crate::infra::harness::agents::blackboard_tools::is_blackboard_tool(name)
                || crate::infra::tools::shell::is_oracle_tool(name)
                || crate::infra::harness::agents::delegate::is_delegate_tool(name)
                || super::is_edit_tool(name)
                || crate::infra::tools::lsp::is_code_tool(name)
                || ["web_search", "web_fetch"].contains(&name);
            assert!(internal, "harness tool `{name}` not dispatched internally");
        }
    }

    #[tokio::test]
    async fn a_question_goes_to_the_calling_agent_if_there_is_one() {
        let config = test_config();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("_fixer".to_string());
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
    #[test]
    fn auto_modes_enforce_test_yes_man_and_yolo_boundaries() {
        use crate::domain::config::settings::AutoMode;

        in_repository("auto-modes", |dir| {
            std::fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
            std::fs::write(dir.join(".env"), "SECRET=1\n").unwrap();
            let config = test_config();
            config.settings.harness.write().ask_before = AskBefore::Edit;
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let run = |mode: AutoMode, tool: &str, args: Value| {
                config.settings.set_auto_mode(mode);
                let results = eval_tool_calls(&config, vec![call(tool, args)], None);
                runtime.block_on(results).unwrap().remove(0).output
            };

            // Test mode: auto-approves unlisted run_oracle, still blocks run_write and git branch commands.
            let ok_oracle = run(
                AutoMode::Test,
                "run_oracle",
                json!({"command": "sh -c 'echo ok'"}),
            );
            assert_eq!(ok_oracle["exit_code"], 0, "{ok_oracle}");
            let denied_write = run(
                AutoMode::Test,
                "run_write",
                json!({"command": "sh -c 'echo w'"}),
            );
            assert!(denied_write["error"].is_string(), "{denied_write}");
            let denied_branch = run(
                AutoMode::Test,
                "run_oracle",
                json!({"command": "git checkout -b nope"}),
            );
            assert!(denied_branch["error"].is_string(), "{denied_branch}");

            // YesMan: auto-approves run_write and safe edits, still blocks sensitive dotfiles and branch commands.
            let ok_write = run(
                AutoMode::YesMan,
                "run_write",
                json!({"command": "sh -c 'echo w'"}),
            );
            assert_eq!(ok_write["exit_code"], 0, "{ok_write}");
            let ok_edit = run(
                AutoMode::YesMan,
                "write_file",
                json!({"path": "a.rs", "content": "fn b() {}\n"}),
            );
            assert!(ok_edit["error"].is_null(), "{ok_edit}");
            let denied_env = run(
                AutoMode::YesMan,
                "write_file",
                json!({"path": ".env", "content": "SECRET=2\n"}),
            );
            assert!(denied_env["error"].is_string(), "{denied_env}");
            let denied_branch_ym = run(
                AutoMode::YesMan,
                "run_write",
                json!({"command": "git switch -c blocked"}),
            );
            assert!(denied_branch_ym["error"].is_string(), "{denied_branch_ym}");

            // YOLO: auto-approves even sensitive paths on the agent side.
            let yolo_env = run(
                AutoMode::Yolo,
                "write_file",
                json!({"path": ".env", "content": "SECRET=3\n"}),
            );
            assert!(yolo_env["error"].is_null(), "{yolo_env}");
        });
    }
}
