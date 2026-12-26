use crate::base::icons::WARNING;
use crate::domain::client::ToolCall;
use crate::domain::config::settings::{AskBefore, AutoMode, DEFAULT_MAX_TOOL_OUTPUT_CHARS};
use crate::domain::harness::assets::{HARNESS_TOOLS, harness_role_tool_cap};
use crate::domain::tools::truncate_tool_output_with;
use crate::domain::ui_port::show;
use crate::infra::chat::AppContext;
use crate::infra::harness::board::seen::Seen;
use crate::infra::harness::board::state::spec_state;
use crate::infra::harness::logs::activity::{HarnessEvent, log_event};
use crate::infra::harness::runtime::dev_state::dev_state;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::tools::lsp::CODE_TOOLS;
use anyhow::Result;
use serde_json::{Value, json};

/// What roles and agents can use outside of CODE mode. `run_read` is in `shell` too, as the
/// others refuse what it can run.
pub(super) const SHARED_TOOLKITS: [(&str, &str, &[&str]); 4] = [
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

/// What the user changed in a document is told to the agent before it writes over it.
pub(super) fn refuse_erasing(context: &AppContext, call: &ToolCall) -> Result<Option<Value>> {
    let Some(pilot) = current_pilot(context) else {
        return Ok(None);
    };
    let dir = project_harness_dir()?;
    let seen = Seen::by(&dir, &pilot);
    seen.map_or(Ok(None), |v| v.refuse(&call.name))
}

pub(super) fn record_seen(context: &AppContext, call: &ToolCall) -> Result<()> {
    let Some(pilot) = current_pilot(context) else {
        return Ok(());
    };
    let dir = project_harness_dir()?;
    let seen = Seen::by(&dir, &pilot);
    seen.map_or(Ok(()), |v| v.record(&call.name))
}

pub(super) fn current_pilot(context: &AppContext) -> Option<String> {
    dev_state(&context.conversation.read()).pilot.clone()
}

/// In a chat, nothing is recorded, and the branch of the user is theirs to change.
pub(super) fn is_code_mode(context: &AppContext) -> bool {
    context.conversation.read().working_mode.is_dev() || current_pilot(context).is_some()
}

/// A chat has no commit of its own, nor a merge, for the user to check later.
pub(super) fn approval(context: &AppContext) -> AskBefore {
    match is_code_mode(context) {
        true => context.settings.harness.read().ask_before,
        false => AskBefore::Edit,
    }
}

/// Who is asking something of the user.
fn speaker(context: &AppContext) -> String {
    if is_code_mode(context) {
        return current_pilot(context).unwrap_or_else(|| "PenBuild".to_string());
    }
    let conversation = context.conversation.read();
    let agent = conversation.agent_name().map(|v| v.to_string());
    agent.unwrap_or_else(|| "The model".to_string())
}

pub(super) fn preview(value: &Value, max_chars: usize) -> String {
    let raw = value.to_string();
    match raw.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &raw[..end]),
        None => raw,
    }
}

pub(super) fn log_tool_event(context: &AppContext, event: &str, call: &ToolCall, detail: &str) {
    if !is_code_mode(context) {
        return;
    }
    let pilot = current_pilot(context).unwrap_or_default();
    log_event(
        &context.settings.harness,
        &HarnessEvent {
            role: &pilot,
            event,
            tool: &call.name,
            detail,
            ..Default::default()
        },
    );
}

pub(super) fn log_auto_approved(context: &AppContext, tool: &str, detail: &str, mode: AutoMode) {
    if !is_code_mode(context) {
        return;
    }
    let pilot = current_pilot(context).unwrap_or_default();
    let entry = format!("{}: {}", mode.name(), detail);
    log_event(
        &context.settings.harness,
        &HarnessEvent {
            role: &pilot,
            event: "auto_approved",
            tool,
            detail: &entry,
            ..Default::default()
        },
    );
}

pub(super) fn to_output(result: Result<Option<Value>>) -> Value {
    match result {
        Ok(output) => output.unwrap_or(Value::Null),
        Err(err) => error_output(&err),
    }
}

/// With its causes: they say what to do. Some hold a whole reply of an API.
pub(super) fn error_output(err: &anyhow::Error) -> Value {
    let error = truncate_tool_output_with(format!("{err:#}"), DEFAULT_MAX_TOOL_OUTPUT_CHARS);
    json!({"error": error})
}

pub(super) fn str_argument<'a>(call: &'a ToolCall, name: &str) -> &'a str {
    call.arguments
        .get(name)
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

pub(super) fn is_question(call: &ToolCall) -> bool {
    call.name == "request_info" || call.name == "escalate_user"
}

/// The penguin is surprised: someone needs the user.
pub(super) fn print_intervention_banner(context: &AppContext, message: &str) {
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

pub(super) fn can_use_run_write(context: &AppContext) -> bool {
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

pub(super) fn rewrite_dotfile_error(err: anyhow::Error, can_use_run_write: bool) -> anyhow::Error {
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
pub(super) fn refuse_outside_role_cap(context: &AppContext, call: &ToolCall) -> Option<Value> {
    let name = call.name.as_str();
    let pilot = current_pilot(context)?;
    // PenTest works in its copy; PenTrim edits test files only (checked in actions::edit).
    if !HARNESS_TOOLS.contains(&name) && !matches!(pilot.as_str(), "PenTest" | "PenTrim") {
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
pub(super) fn refuse_scope(context: &AppContext, call: &ToolCall) -> Option<Value> {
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

/// The branch of the user, which gets the work at the end.
pub(super) fn base_branch(context: &AppContext) -> Option<String> {
    if !is_code_mode(context) {
        return None;
    }
    spec_state(&project_harness_dir().ok()?).ok()?.base_branch
}

pub(super) fn danger_banner(v: &str) -> String {
    format!("\n{WARNING} {}.", v)
}
