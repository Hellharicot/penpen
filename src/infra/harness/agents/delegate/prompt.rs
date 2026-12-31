use crate::domain::client::{
    ChatCompletionsData, FunctionDeclaration, Message, MessageContent, MessageRole, Model,
};
use crate::domain::conversation::system_prompt::patch_messages_with_date;
use crate::domain::harness::assets::{
    agent_card, agent_messages, filter_tools_for_role, harness_tool_schema,
};
use crate::domain::session::state::Session;
use crate::infra::chat::AppContext;
use crate::infra::harness::agents::blackboard_tools::describe_deliverable_explorations;
use crate::infra::harness::agents::handoff::describe_handoff;
use crate::infra::harness::agents::outline::is_outlined_in;
use crate::infra::harness::board::backlog::validate_dispatch_task;
use crate::infra::harness::runtime::dev_state::dev_state;
use anyhow::{Result, bail};
use serde_json::Value;

pub(super) const DELEGATE_TOOLS: [&str; 5] = [
    "ask_pensearch",
    "dispatch_penscribe",
    "ask_pentest",
    "dispatch_penfix",
    "dispatch_pendev",
];

pub(super) fn delegate_role(tool: &str) -> Result<&'static str> {
    match tool {
        "ask_pensearch" => Ok("PenSearch"),
        "dispatch_penscribe" => Ok("PenScribe"),
        "ask_pentest" => Ok("PenTest"),
        "dispatch_penfix" => Ok("PenFix"),
        "dispatch_pendev" => Ok("PenDev"),
        other => bail!("Not a delegation tool: {other}"),
    }
}

pub fn is_delegate_tool(name: &str) -> bool {
    DELEGATE_TOOLS.contains(&name)
}

pub fn build_subagent_system_prompt(role: &str) -> Result<String> {
    let card = agent_card(role).ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    let messages =
        agent_messages(role).ok_or_else(|| anyhow::anyhow!("Unknown harness role `{role}`"))?;
    Ok(format!("{card}\n\n{messages}"))
}

/// The requested tools within the role's cap, which is what keeps a sub-agent from
/// delegating.
pub(super) fn build_subagent_functions(
    role: &str,
    requested: &[&str],
    available: &[FunctionDeclaration],
) -> Vec<FunctionDeclaration> {
    let mut out = vec![];
    for name in filter_tools_for_role(role, requested) {
        if let Some(schema) = harness_tool_schema(name)
            && let Ok(decl) = FunctionDeclaration::parse(schema)
        {
            out.push(decl);
            continue;
        }
        if let Some(decl) = available.iter().find(|d| d.name == name) {
            out.push(decl.clone());
        }
    }
    // Keeps requests reproducible.
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub(super) fn required_task_id(tool: &str, arguments: &Value) -> Result<String> {
    arguments
        .get("task_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing required parameter `task_id` for {tool}"))
}

/// A task has sessions of its own: its attempts go on from each other, but the next task
/// does not pay for them again.
pub(super) fn session_name(role: &str, arguments: &Value) -> (String, bool) {
    match arguments["task_id"].as_str() {
        Some(task_id) => (format!("{role}-{task_id}"), true),
        // No task: a throwaway session, never reloaded nor saved, so the context
        // does not grow from one question to the next.
        None => (
            format!(
                "{role}-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or_default()
            ),
            false,
        ),
    }
}

/// The context of `dispatch_dev` and `dispatch_fixer` is built from `backlog.toml`, never by
/// the caller, who only gives a `task_id`. The other tools take a free `question`.
#[cfg(test)]
pub fn build_delegate_user_message(tool: &str, arguments: &Value) -> Result<String> {
    build_delegate_user_message_for_role(tool, arguments, None)
}

/// What the outline hands over, as long as it describes the code as it is: after an attempt,
/// the developer has its conversation, and its changes moved the lines.
fn describe_code_to_start(
    task: &crate::infra::harness::board::backlog::BacklogTask,
) -> Result<String> {
    let project = std::env::current_dir()?;
    let outline = task.run.outline.as_ref();
    Ok(match outline.filter(|_| is_outlined_in(&project, task)) {
        Some(outline) => describe_handoff(&project, &outline.handoff),
        None => String::new(),
    })
}

pub(super) fn build_delegate_user_message_for_role(
    tool: &str,
    arguments: &Value,
    role: Option<&str>,
) -> Result<String> {
    match tool {
        "dispatch_penfix" if arguments["deliverable"].is_string() => {
            let id = arguments["deliverable"].as_str().unwrap_or_default().trim();
            if let Some(answer) = arguments["answer"]
                .as_str()
                .filter(|v| !v.trim().is_empty())
            {
                return Ok(format!("Answer to your question:\n\n{}", answer.trim()));
            }
            let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
            let tasks = crate::infra::harness::board::backlog::load_backlog(&dir)?;
            let deliverables = crate::infra::harness::board::backlog::load_deliverables(&dir)?;
            let Some(deliverable) = deliverables.iter().find(|d| d.id == id) else {
                bail!("Deliverable `{id}` not found in `backlog.toml`");
            };
            let subject =
                crate::infra::harness::agents::lead::Subject::acceptance(deliverable, &tasks);
            let failures = crate::infra::harness::board::attempts::describe_failures(id);
            let explorations = if failures.is_empty() {
                describe_deliverable_explorations(&dir, id)
            } else {
                String::new()
            };
            let mut message = subject.context + &explorations + &failures;
            if let Some(focus) = arguments["focus"].as_str().filter(|v| !v.trim().is_empty()) {
                message += &format!(
                    "\n## What the lead asks you to look at first\n\n{}\n",
                    focus.trim()
                );
            }
            Ok(message)
        }
        "dispatch_pendev" | "dispatch_penfix" => {
            let task_id = required_task_id(tool, arguments)?;
            let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
            let task = validate_dispatch_task(&dir, &task_id)?;
            if let Some(answer) = arguments["answer"]
                .as_str()
                .filter(|v| !v.trim().is_empty())
            {
                return Ok(format!("Answer to your question:\n\n{}", answer.trim()));
            }
            let failures = crate::infra::harness::board::attempts::describe_failures(&task_id);
            let start = match tool {
                "dispatch_pendev" => describe_code_to_start(&task)?,
                _ if failures.is_empty() => {
                    describe_deliverable_explorations(&dir, &task.deliverable)
                }
                _ => String::new(),
            };
            let mut message = crate::infra::harness::board::backlog::build_task_context(&task)
                + &start
                + &failures;
            if let Some(focus) = arguments["focus"].as_str().filter(|v| !v.trim().is_empty()) {
                message += &format!(
                    "\n## What the lead asks you to look at first\n\n{}\n",
                    focus.trim()
                );
            }
            Ok(message)
        }
        "dispatch_penscribe" => {
            let question = arguments["question"].as_str().unwrap_or_default().trim();
            if question.is_empty() {
                bail!("Missing required parameter `question` for {tool}");
            }
            let id = arguments["deliverable"].as_str().unwrap_or_default().trim();
            if id.is_empty() {
                bail!("Missing required parameter `deliverable` for {tool}");
            }
            let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
            crate::infra::harness::agents::blackboard_tools::ensure_lead_deliverable_scope(
                &dir, role, id,
            )?;
            let tasks = crate::infra::harness::board::backlog::load_backlog(&dir)?;
            let deliverables = crate::infra::harness::board::backlog::load_deliverables(&dir)?;
            let Some(deliverable) = deliverables.iter().find(|d| d.id == id) else {
                bail!(
                    "Deliverable `{id}` not found in `backlog.toml`: add it with `add_deliverable`"
                );
            };
            let context =
                crate::infra::harness::board::backlog::describe_deliverable(deliverable, &tasks);
            Ok(format!("{context}\n## Request\n\n{question}\n"))
        }
        _ => {
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for {tool}")
                })?;
            Ok(question.to_string())
        }
    }
}

pub(super) fn build_subagent_completion_data(
    config: &AppContext,
    messages: &[Message],
    functions: &[FunctionDeclaration],
) -> ChatCompletionsData {
    let (stream, temperature, top_p, pilot) = {
        let cfg = config.conversation.read();
        let state = dev_state(&cfg);
        (
            cfg.settings.run.read().stream,
            state.pilot_temperature,
            state.pilot_top_p,
            state.pilot.clone(),
        )
    };
    let mut masked = messages.to_vec();
    let fallback = config.settings.tools.read().tool_output_mask_keep_last;
    let keep = {
        let harness = config.settings.harness.read();
        pilot.as_deref().map_or_else(
            || harness.keep_last_turns.unwrap_or(fallback),
            |role| harness.keep_last_turns_for(role, fallback),
        )
    };
    crate::domain::session::messages::mask_old_tool_outputs(&mut masked, keep);
    ChatCompletionsData {
        messages: masked,
        temperature,
        top_p,
        functions: if functions.is_empty() {
            None
        } else {
            Some(functions.to_vec())
        },
        stream,
    }
}

pub(crate) fn build_subagent_completion_data_for_round_with_date(
    config: &AppContext,
    session: &mut Session,
    model: &Model,
    functions: &[FunctionDeclaration],
    current_date: &str,
) -> ChatCompletionsData {
    let system_prompt_date = config.settings.run.read().system_prompt_date;
    let session_date = if system_prompt_date {
        session.adopt_prompt_date();
        session.initialize_prompt_date(current_date)
    } else {
        session.prompt_date()
    };
    let mut messages = session.messages().clone();
    patch_messages_with_date(
        &mut messages,
        model,
        system_prompt_date,
        session_date.as_deref().unwrap_or(current_date),
    );
    build_subagent_completion_data(config, &messages, functions)
}

/// Ends the turn of an agent, so that its session can go on with a new message: some
/// APIs refuse one right after a tool result.
pub fn note_interruption(messages: &mut Vec<Message>) {
    messages.push(Message::new(
        MessageRole::Assistant,
        MessageContent::Text("(interrupted by the user)".to_string()),
    ));
}
