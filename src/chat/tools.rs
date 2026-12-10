//! Evaluates the tool calls a model asks for, and the socket that other modules
//! plug their built-in tools into.
use crate::chat::{Agent, AppContext};
use crate::client::{ToolCall, ToolResult};
use crate::function::{
    ToolCommand, eval_web_search, print_tool_call, run_tool_command, truncate_tool_output,
};
use crate::utils::AbortSignal;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use std::fmt::Debug;

/// Tools implemented in Rust by a module above `chat`. The entry point plugs an
/// implementation into `AppContext`, so `chat` never names that module.
#[async_trait::async_trait]
pub trait NativeTools: Debug + Send + Sync {
    /// Offered every call before any other tool. `None` declines the call; any
    /// value, including an error object, is its final result.
    async fn try_eval(
        &self,
        context: &AppContext,
        call: &ToolCall,
        abort_signal: Option<AbortSignal>,
    ) -> Option<Value>;

    /// Runs once per batch, with the results in call order.
    fn after_calls(&self, context: &AppContext, results: &[ToolResult]);
}

pub async fn eval_tool_calls(
    context: &AppContext,
    calls: Vec<ToolCall>,
    abort_signal: Option<AbortSignal>,
) -> Result<Vec<ToolResult>> {
    if calls.is_empty() {
        return Ok(vec![]);
    }
    let calls = ToolCall::dedup(calls);
    if calls.is_empty() {
        bail!("The request was aborted because an infinite loop of function calls was detected.")
    }
    let mut results = vec![];
    let mut is_all_null = true;
    for call in calls {
        print_tool_call(&context.settings.display, &call.name, &call.arguments);
        let mut output = eval_tool_call(context, &call, abort_signal.clone()).await;
        if output.is_null() {
            output = json!("DONE");
        } else {
            is_all_null = false;
        }
        results.push(ToolResult::new(call, output));
    }
    if let Some(native_tools) = &context.native_tools {
        native_tools.after_calls(context, &results);
    }
    if is_all_null {
        results.clear();
    }
    Ok(results)
}

async fn eval_tool_call(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Value {
    if let Some(native_tools) = &context.native_tools
        && let Some(output) = native_tools.try_eval(context, call, abort_signal).await
    {
        return output;
    }
    let result = match call.name.as_str() {
        "web_search" => eval_web_search(&context.settings.tools, &call.arguments).await,
        "load_toolkit" => Ok(load_toolkit(context, call)),
        _ => eval_external_tool(context, call),
    };
    result.unwrap_or_else(|err| json!({"error": err.to_string()}))
}

fn load_toolkit(context: &AppContext, call: &ToolCall) -> Value {
    let name = call.arguments["name"].as_str().unwrap_or("");
    match context.tool_registry.write().activate_toolkit(name) {
        Some(tools) => json!({"status": "loaded", "toolkit": name, "tools": tools}),
        None => json!({"error": format!("Unknown toolkit '{name}'")}),
    }
}

fn eval_external_tool(context: &AppContext, call: &ToolCall) -> Result<Value> {
    let (call_name, mut command) = match &context.conversation.read().agent {
        Some(agent) => agent_tool_command(context, agent, call)?,
        None => shared_tool_command(context, call)?,
    };

    let arguments = if call.arguments.is_object() {
        call.arguments.clone()
    } else if let Some(arguments) = call.arguments.as_str() {
        serde_json::from_str(arguments)
            .map_err(|_| anyhow!("The call '{call_name}' has invalid arguments: {arguments}"))?
    } else {
        bail!(
            "The call '{call_name}' has invalid arguments: {}",
            call.arguments
        );
    };
    command.args.push(arguments.to_string());

    let run = run_tool_command(command)?;
    if let Some(usage) = run.usage {
        context.conversation.write().record_subagent_usage(
            usage.input_tokens,
            usage.cached_tokens,
            usage.output_tokens,
            usage.cost,
        );
    }
    let output = run
        .output
        .map(|v| truncate_tool_output(v, &context.settings.tools));
    Ok(match (run.exit_code, output) {
        (0, Some(output)) => {
            serde_json::from_str(&output).unwrap_or_else(|_| json!({"output": output}))
        }
        (0, None) => Value::Null,
        (exit_code, output) => {
            json!({"error": format!("Tool call exit with {exit_code}"), "output": output})
        }
    })
}

/// The name to report in errors, and the command to run.
fn agent_tool_command(
    context: &AppContext,
    agent: &Agent,
    call: &ToolCall,
) -> Result<(String, ToolCommand)> {
    match agent.functions().find(&call.name) {
        Some(function) if function.agent => {
            let command = ToolCommand {
                name: agent.name().to_string(),
                args: vec![call.name.clone()],
                envs: agent.variable_envs(),
            };
            Ok((format!("{}-{}", agent.name(), call.name), command))
        }
        Some(_) => Ok((call.name.clone(), ToolCommand::new(&call.name))),
        None => shared_tool_command(context, call),
    }
}

fn shared_tool_command(context: &AppContext, call: &ToolCall) -> Result<(String, ToolCommand)> {
    if !context.tool_registry.read().functions.contains(&call.name) {
        bail!("Unexpected call: {} {}", call.name, call.arguments);
    }
    Ok((call.name.clone(), ToolCommand::new(&call.name)))
}

#[cfg(test)]
mod tests {
    use super::{NativeTools, eval_tool_calls};
    use crate::chat::AppContext;
    use crate::client::{ToolCall, ToolResult};
    use crate::function::Toolkits;
    use crate::utils::AbortSignal;

    use parking_lot::Mutex;
    use serde_json::{Value, json};

    use std::sync::Arc;

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall::new(name.to_string(), args, Some(format!("id-{name}")))
    }

    /// Answers `mine` and `quiet`, and records what it is told.
    #[derive(Debug, Default)]
    struct StubTools {
        offered: Mutex<Vec<String>>,
        finished: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl NativeTools for StubTools {
        async fn try_eval(
            &self,
            _context: &AppContext,
            call: &ToolCall,
            _abort_signal: Option<AbortSignal>,
        ) -> Option<Value> {
            self.offered.lock().push(call.name.clone());
            match call.name.as_str() {
                "mine" => Some(json!({"from": "stub"})),
                "quiet" => Some(Value::Null),
                _ => None,
            }
        }

        fn after_calls(&self, _context: &AppContext, results: &[ToolResult]) {
            let names = results.iter().map(|v| v.call.name.clone());
            self.finished.lock().extend(names);
        }
    }

    fn plugged() -> (AppContext, Arc<StubTools>) {
        let stub = Arc::new(StubTools::default());
        (AppContext::default().with_native_tools(stub.clone()), stub)
    }

    #[tokio::test]
    async fn plugged_tools_are_offered_every_call_and_see_every_result() {
        let (context, stub) = plugged();
        let calls = vec![call("mine", json!({})), call("missing", json!({}))];
        let results = eval_tool_calls(&context, calls, None).await.unwrap();

        assert_eq!(results[0].output, json!({"from": "stub"}));
        let declined = results[1].output["error"].as_str().unwrap();
        assert!(declined.contains("Unexpected call: missing"), "{declined}");
        assert_eq!(*stub.offered.lock(), ["mine", "missing"]);
        assert_eq!(*stub.finished.lock(), ["mine", "missing"]);
    }

    #[tokio::test]
    async fn null_results_become_done_unless_the_whole_batch_is_null() {
        let (context, stub) = plugged();
        let calls = vec![call("quiet", json!({})), call("mine", json!({}))];
        let results = eval_tool_calls(&context, calls, None).await.unwrap();
        assert_eq!(results[0].output, json!("DONE"));

        let calls = vec![call("quiet", json!({}))];
        let results = eval_tool_calls(&context, calls, None).await.unwrap();
        assert!(results.is_empty());
        assert_eq!(*stub.finished.lock(), ["quiet", "mine", "quiet"]);
    }

    #[tokio::test]
    async fn web_search_without_api_key_is_explicit_error() {
        unsafe { std::env::remove_var("TAVILY_API_KEY") };
        let calls = vec![call("web_search", json!({"query": "rust async"}))];
        let results = eval_tool_calls(&AppContext::default(), calls, None)
            .await
            .unwrap();
        let err = results[0].output["error"].as_str().unwrap();
        assert!(err.contains("TAVILY_API_KEY"), "err: {err}");
    }

    #[tokio::test]
    async fn load_toolkit_activates_the_toolkit() {
        let context = AppContext::default();
        let dir = std::env::temp_dir().join(format!("penpen-toolkit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("toolkits.yaml");
        std::fs::write(&path, "web:\n  description: Web tools\n  tools: [fetch]\n").unwrap();
        context.tool_registry.write().toolkits = Toolkits::init(&path).unwrap();

        let calls = vec![call("load_toolkit", json!({"name": "web"}))];
        let results = eval_tool_calls(&context, calls, None).await.unwrap();

        assert_eq!(results[0].output["status"], "loaded");
        assert!(context.tool_registry.read().active_toolkits.contains("web"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
