use super::actions::{delegate, edit, eval_control, eval_shell_command, rename};
use super::backlog_prompt::{ask_backlog_change, backlog_change};
use super::checks::{check_report, check_review, run_check};
use super::helpers::{
    SHARED_TOOLKITS, can_use_run_write, current_pilot, error_output, is_question, log_tool_event,
    preview, print_intervention_banner, record_seen, refuse_erasing, refuse_outside_role_cap,
    refuse_scope, rewrite_dotfile_error, str_argument, to_output,
};
use crate::base::AbortSignal;
use crate::domain::client::{FunctionDeclaration, ToolCall, ToolResult};
use crate::domain::config::settings::Settings;
use crate::domain::harness::assets::harness_tool_schema;
use crate::domain::tools::Toolkit;
use crate::domain::ui_port::say;
use crate::infra::chat::{AppContext, NativeToolkit, NativeTools};
use crate::infra::harness::agents::blackboard_tools::{eval_blackboard_tool, is_blackboard_tool};
use crate::infra::harness::agents::control::is_control_tool;
use crate::infra::harness::agents::delegate::is_delegate_tool;
use crate::infra::harness::agents::handoff::locate_handoff;
use crate::infra::harness::agents::tester_turn::current_copy;
use crate::infra::harness::runtime::build::final_review_active;
use crate::infra::harness::runtime::routing::ask_caller;
use crate::infra::harness::sandbox::oracle::eval_git_diff;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::tools::edit::is_edit_tool;
use crate::infra::tools::lsp::{
    describe_code_tools, eval_code_tool, has_configured_language_servers, is_code_tool,
};
use crate::infra::tools::shell::{describe_listed_commands, is_oracle_tool};
use anyhow::Result;
use serde_json::{Value, json};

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
                    .map(|v| FunctionDeclaration::parse(v).expect("a valid declaration"))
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

    fn parallel_group(
        &self,
        context: &AppContext,
        call: &ToolCall,
    ) -> Option<(crate::infra::chat::ParallelGroup, usize)> {
        if is_read_only_tool(&call.name) {
            let cap = context.settings.harness.read().max_parallel_reads.max(1);
            return Some((crate::infra::chat::ParallelGroup::Read, cap));
        }
        if call.name == "ask_pensearch" {
            let cap = context.settings.harness.read().max_parallel_searches.max(1);
            return Some((crate::infra::chat::ParallelGroup::Search, cap));
        }
        // An answer goes to the tester that waits for it.
        if call.name == "ask_pentest" && str_argument(call, "answer").trim().is_empty() {
            let cap = context.settings.harness.read().max_parallel_tests.max(1);
            return Some((crate::infra::chat::ParallelGroup::Test, cap));
        }
        None
    }

    fn isolate_call(&self, context: &AppContext, call: &ToolCall) -> AppContext {
        // A tester takes a context of its own by itself, as it can wait for an answer.
        if call.name == "ask_pensearch" {
            // Each concurrent PenSearch gets its own conversation copy so SubagentPilotGuard
            // never clobbers the caller's or a sibling's pilot, while sharing TokenUsage.
            crate::infra::harness::runtime::lanes::lane_context(context)
        } else {
            context.clone()
        }
    }

    async fn try_eval(
        &self,
        context: &AppContext,
        call: &ToolCall,
        abort_signal: Option<AbortSignal>,
    ) -> Option<Value> {
        // A delegation waits for its subagent, whose own tools take this lock: taking it here
        // too would deadlock. Pure reads share the read lock; mutating tools serialize with Git.
        // A tester works in its own copy, so its tests run beside those of the others.
        let is_in_copy =
            (is_edit_tool(&call.name) || is_oracle_tool(&call.name) || call.name == "run_check")
                && matches!(current_copy(context), Ok(Some(_)));
        let (_read_guard, _write_guard) = if is_in_copy || is_delegate_tool(&call.name) {
            (None, None)
        } else if is_read_only_tool(&call.name) || is_code_search(&call.name) {
            (
                Some(crate::infra::harness::board::lock::WORKTREE.read().await),
                None,
            )
        } else {
            (
                None,
                Some(crate::infra::harness::board::lock::WORKTREE.write().await),
            )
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
        let has_written = output.get("error").is_none() || call.name == "dispatch_penscribe";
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

/// Pure non-mutating reads that neither touch Git state nor write `Seen` copies.
fn is_read_only_tool(name: &str) -> bool {
    matches!(
        name,
        "run_read" | "read_spec" | "read_trace" | "read_exploration"
    )
}

/// They read the code through a language server. Beside the reads of other agents, but one after
/// the other in a batch: they share the server, and the time it has to answer.
fn is_code_search(name: &str) -> bool {
    is_code_tool(name) && name != "rename_symbol"
}

async fn eval_control_tool(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Value {
    crate::infra::harness::board::attempts::use_limits(&context.settings.harness_limits());
    crate::infra::harness::workspace::stamp::use_settings(&context.settings.harness.read());
    match check_report(context, call, abort_signal).await {
        Ok((None, warnings)) => {
            let mut result = eval_control(call);
            if call.name == "add_task"
                && let Some(items) = result.get("warnings").and_then(|v| v.as_array())
            {
                for item in items.iter().filter_map(|v| v.as_str()) {
                    say!(Warning, "{item}");
                    log_tool_event(context, "task_test_warning", call, item);
                }
            }
            if !warnings.is_empty() && result.is_object() {
                result["warnings"] = json!(warnings);
            }
            result
        }
        Ok((Some(refusal), _)) => refusal,
        Err(err) => error_output(&err),
    }
}

async fn eval_blackboard(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<Value>> {
    let role = current_pilot(context);
    if call.name != "write_outline" {
        return eval_blackboard_tool(&call.name, &call.arguments, role.as_deref());
    }
    let (settings, root) = (&context.settings, context.project()?);
    let arguments = locate_handoff(settings, &root, &call.arguments, abort_signal).await?;
    eval_blackboard_tool(&call.name, &arguments, role.as_deref())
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
    if call.name == "dispatch_penscribe"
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
    if is_control_tool(&call.name) || is_blackboard_tool(&call.name) {
        crate::infra::harness::board::attempts::use_limits(&context.settings.harness_limits());
    }
    if is_control_tool(&call.name) {
        return Some(eval_control_tool(context, call, abort_signal).await);
    }
    if is_blackboard_tool(&call.name) {
        return Some(to_output(
            eval_blackboard(context, call, abort_signal).await,
        ));
    }
    if call.name == "run_check" {
        return Some(to_output(run_check(context, call, abort_signal).await));
    }
    if is_oracle_tool(&call.name) {
        let result = match call.name.as_str() {
            "get_git_diff" => {
                eval_git_diff(&context.settings, &call.arguments, final_review_active())
            }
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
