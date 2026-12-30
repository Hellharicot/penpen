//! Evaluates the tool calls a model asks for.
use crate::base::{AbortSignal, wait_abort_signal};
use crate::domain::client::{ToolCall, ToolResult};
use crate::domain::conversation::editor::{Proposal, Shown, ask_editor};
use crate::domain::tools::store::ToolCommand;
use crate::domain::tools::{DELEGATE, format_tool_detail, truncate_tool_output};
use crate::domain::ui_port;
use crate::infra::chat::{AppContext, Input};

use anyhow::{Result, anyhow, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

pub(super) type DelegateFn =
    for<'a> fn(&'a AppContext, &'a Value, Option<AbortSignal>) -> BoxFuture<'a, Result<Value>>;

const LOAD_TOOLKIT: &str = "load_toolkit";
const INVALID_ARGUMENTS: &str = "invalid_arguments";
/// Rounds in a row: nothing else stops a model that cannot write them.
const MAX_INVALID_ROUNDS: usize = 3;
const MAX_QUOTED_CHARS: usize = 2000;

fn preview(value: &Value, max_chars: usize) -> String {
    let raw = value.to_string();
    match raw.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", &raw[..end]),
        None => raw,
    }
}

pub async fn eval_tool_calls(
    context: &AppContext,
    calls: Vec<ToolCall>,
    abort_signal: Option<AbortSignal>,
) -> Result<Vec<ToolResult>> {
    eval_calls(context, None, calls, abort_signal, None).await
}

/// The same for a message of the user: only what the model was offered can run.
#[cfg(test)]
pub async fn eval_input_calls(
    input: &Input,
    calls: Vec<ToolCall>,
    abort_signal: AbortSignal,
) -> Result<Vec<ToolResult>> {
    eval_calls(
        input.context(),
        Some(input),
        calls,
        Some(abort_signal),
        None,
    )
    .await
}

pub(super) async fn eval_input_calls_with_delegate(
    input: &Input,
    calls: Vec<ToolCall>,
    abort_signal: AbortSignal,
    delegate_fn: Option<DelegateFn>,
) -> Result<Vec<ToolResult>> {
    eval_calls(
        input.context(),
        Some(input),
        calls,
        Some(abort_signal),
        delegate_fn,
    )
    .await
}

async fn eval_calls(
    context: &AppContext,
    input: Option<&Input>,
    calls: Vec<ToolCall>,
    abort_signal: Option<AbortSignal>,
    delegate_fn: Option<DelegateFn>,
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
    let batches = group_calls(context, calls);
    for (group, cap, batch) in batches {
        let prepared = prepare_batch(context, batch);
        let is_parallel = group.is_some() && cap > 1 && prepared.len() > 1;
        let outputs = run_batch(
            context,
            input,
            &prepared,
            is_parallel.then_some(cap),
            abort_signal.clone(),
            delegate_fn,
        )
        .await;
        for ((call, _), mut output) in prepared.into_iter().zip(outputs) {
            if output.is_null() {
                output = json!("DONE");
            } else {
                is_all_null = false;
            }
            if let Some(editor) = &context.editor {
                editor.show(Shown::ToolEnded(&output));
            } else {
                crate::domain::ui_port::tool_end();
            }
            crate::infra::chat::activity_log::log_event(
                context,
                crate::infra::chat::activity_log::ChatEvent {
                    event: "tool_result",
                    tool: &call.name,
                    detail: &preview(&output, 200),
                    ..Default::default()
                },
            );
            results.push(ToolResult::new(call, output));
        }
    }
    if let Some(native_tools) = &context.native_tools {
        native_tools.after_calls(context, &results);
    }
    if is_all_null {
        results.clear();
    }
    Ok(results)
}

fn prepare_batch(context: &AppContext, batch: Vec<ToolCall>) -> Vec<(ToolCall, Option<Value>)> {
    let mut prepared = Vec::with_capacity(batch.len());
    for mut call in batch {
        let title = context
            .conversation
            .read()
            .tool_runtime
            .builtin_call_title(&call.name, &context.settings.search.read())
            .unwrap_or_else(|| call.name.clone());
        crate::infra::chat::activity_log::log_event(
            context,
            crate::infra::chat::activity_log::ChatEvent {
                event: "tool_call",
                tool: &call.name,
                detail: &preview(&call.arguments, 120),
                ..Default::default()
            },
        );
        let refusal = refuse_invalid_arguments(&mut call);
        match &context.editor {
            Some(editor) => editor.show(Shown::ToolStarted(&call)),
            None => {
                ui_port::start_line();
                let detail = format_tool_detail(&call.arguments);
                ui_port::tool_call(&title, &detail);
                // The next block could stick to this line: always leave a blank one.
                ui_port::text("");
            }
        }
        prepared.push((call, refusal));
    }
    prepared
}

async fn run_batch(
    context: &AppContext,
    input: Option<&Input>,
    prepared: &[(ToolCall, Option<Value>)],
    parallel_cap: Option<usize>,
    abort_signal: Option<AbortSignal>,
    delegate_fn: Option<DelegateFn>,
) -> Vec<Value> {
    let Some(cap) = parallel_cap else {
        let mut out = Vec::with_capacity(prepared.len());
        for (call, refusal) in prepared {
            let value = eval_prepared_call(
                context,
                input,
                call,
                refusal.clone(),
                abort_signal.clone(),
                delegate_fn,
            )
            .await;
            out.push(value);
        }
        return out;
    };
    let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(cap));
    let futs = prepared.iter().map(|(call, refusal)| {
        run_one_parallel(
            context,
            input,
            call,
            refusal.clone(),
            abort_signal.clone(),
            delegate_fn,
            std::sync::Arc::clone(&semaphore),
        )
    });
    futures_util::future::join_all(futs).await
}

async fn run_one_parallel(
    context: &AppContext,
    input: Option<&Input>,
    call: &ToolCall,
    refusal: Option<Value>,
    abort_signal: Option<AbortSignal>,
    delegate_fn: Option<DelegateFn>,
    semaphore: std::sync::Arc<tokio::sync::Semaphore>,
) -> Value {
    let wait_abort = async {
        if let Some(ref outer) = abort_signal {
            crate::base::wait_abort_signal(outer).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let permit = tokio::select! {
        permit = semaphore.acquire_owned() => permit.ok(),
        () = wait_abort => return json!({"error": "not run: the user interrupted"}),
    };
    let _permit = permit;
    if abort_signal.as_ref().is_some_and(|s| s.aborted()) {
        return json!({"error": "not run: the user interrupted"});
    }
    let isolated = context
        .native_tools
        .as_ref()
        .map(|tools| tools.isolate_call(context, call));
    let call_context = isolated.as_ref().unwrap_or(context);
    eval_prepared_call(
        call_context,
        input,
        call,
        refusal,
        abort_signal,
        delegate_fn,
    )
    .await
}

type CallBatch = (
    Option<crate::infra::chat::ParallelGroup>,
    usize,
    Vec<ToolCall>,
);

fn group_calls(context: &AppContext, calls: Vec<ToolCall>) -> Vec<CallBatch> {
    let mut batches: Vec<CallBatch> = vec![];
    for call in calls {
        let spec = context
            .native_tools
            .as_ref()
            .and_then(|tools| tools.parallel_group(context, &call));
        let (group, cap) = match spec {
            Some((group, cap)) if cap > 1 => (Some(group), cap),
            _ => (None, 1),
        };
        match batches.last_mut() {
            Some((last_group, last_cap, items)) if group.is_some() && *last_group == group => {
                *last_cap = (*last_cap).min(cap);
                items.push(call);
            }
            _ => batches.push((group, cap, vec![call])),
        }
    }
    batches
}

async fn eval_prepared_call(
    context: &AppContext,
    input: Option<&Input>,
    call: &ToolCall,
    refusal: Option<Value>,
    abort_signal: Option<AbortSignal>,
    delegate_fn: Option<DelegateFn>,
) -> Value {
    let is_stopped = abort_signal.as_ref().is_some_and(|v| v.aborted());
    match (refusal, input) {
        _ if is_stopped => json!({"error": "not run: the user interrupted"}),
        (Some(refusal), _) => refusal,
        (None, Some(input)) => {
            eval_offered_call(context, input, call, abort_signal, delegate_fn).await
        }
        (None, None) => eval_tool_call(context, call, abort_signal, delegate_fn).await,
    }
}

/// Providers keep arguments that are not JSON as text. They go back as `{}`, as the APIs only
/// accept an object.
fn refuse_invalid_arguments(call: &mut ToolCall) -> Option<Value> {
    let text = call.arguments.as_str()?;
    let err = serde_json::from_str::<Value>(text).err()?;
    let error = format!(
        "`{}` was not run, as its arguments are not valid JSON ({err}). Call it again with one \
         JSON object, its quotes and line breaks escaped.",
        call.name
    );
    let quoted: String = text.chars().take(MAX_QUOTED_CHARS).collect();
    call.arguments = json!({});
    Some(json!({"error": error, INVALID_ARGUMENTS: quoted}))
}

/// `earlier` are the rounds of this turn, the last one first.
pub fn check_invalid_streak<'a>(
    earlier: impl Iterator<Item = &'a [ToolResult]>,
    results: &'a [ToolResult],
) -> Result<()> {
    let is_invalid = |round: &&[ToolResult]| {
        round
            .iter()
            .any(|v| v.output.get(INVALID_ARGUMENTS).is_some())
    };
    let streak = std::iter::once(results)
        .chain(earlier)
        .take_while(is_invalid);
    if streak.take(MAX_INVALID_ROUNDS).count() == MAX_INVALID_ROUNDS {
        bail!(
            "The model sent tool arguments that are not JSON {MAX_INVALID_ROUNDS} times in a \
             row, so it was stopped. Try again with a smaller request, or another model"
        )
    }
    Ok(())
}

async fn eval_offered_call(
    context: &AppContext,
    input: &Input,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
    delegate_fn: Option<DelegateFn>,
) -> Value {
    let name = &call.name;
    let is_offered = name == LOAD_TOOLKIT || input.functions().iter().any(|v| v.name == *name);
    if !is_offered {
        return json!({"error": format!("Unexpected call: you have no tool `{name}`")});
    }
    let is_own = context.tool_registry.read().functions.is_own(name);
    match is_own {
        true => to_output(eval_external_tool(context, call, abort_signal).await),
        false => eval_tool_call(context, call, abort_signal, delegate_fn).await,
    }
}

fn to_output(result: Result<Value>) -> Value {
    result.unwrap_or_else(|err| json!({"error": format!("{err:#}")}))
}

async fn eval_tool_call(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
    delegate_fn: Option<DelegateFn>,
) -> Value {
    if let Some(native_tools) = &context.native_tools
        && let Some(output) = native_tools
            .try_eval(context, call, abort_signal.clone())
            .await
    {
        return output;
    }
    let tool_runtime = context.conversation.read().tool_runtime.clone();
    if tool_runtime.is_builtin(&call.name)
        && let Some(output) = unless_aborted_opt(
            tool_runtime.try_eval_builtin(&call.name, &call.arguments, &context.settings),
            abort_signal.clone(),
        )
        .await
    {
        return to_output(output);
    }
    let result = match call.name.as_str() {
        LOAD_TOOLKIT => Ok(load_toolkit(context, call)),
        DELEGATE => match delegate_fn {
            Some(run) => run(context, &call.arguments, abort_signal).await,
            None => Err(anyhow!("Delegation is not available here")),
        },
        _ => eval_external_tool(context, call, abort_signal).await,
    };
    to_output(result)
}

async fn unless_aborted_opt(
    work: impl Future<Output = Option<Result<Value>>>,
    abort_signal: Option<AbortSignal>,
) -> Option<Result<Value>> {
    let Some(signal) = abort_signal else {
        return work.await;
    };
    tokio::select! {
        result = work => result,
        _ = wait_abort_signal(&signal) => Some(Err(anyhow!("The user interrupted"))),
    }
}

fn load_toolkit(context: &AppContext, call: &ToolCall) -> Value {
    let name = call.arguments["name"].as_str().unwrap_or("");
    if let Some(native_tools) = &context.native_tools {
        let root = context.project().unwrap_or_default();
        context
            .tool_registry
            .write()
            .sync_native_toolkits(native_tools.toolkits(&context.settings, &root));
    }
    match context.tool_registry.write().activate_toolkit(name) {
        Some(tools) => json!({"status": "loaded", "toolkit": name, "tools": tools}),
        None => json!({"error": format!("Unknown toolkit '{name}'")}),
    }
}

async fn eval_external_tool(
    context: &AppContext,
    call: &ToolCall,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let call_name = &call.name;
    if !context.tool_registry.read().functions.contains(call_name) {
        bail!("Unexpected call: {call_name} {}", call.arguments);
    }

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
    let mut command = ToolCommand::new(call_name);
    command.args.push(arguments.to_string());

    let tool_runtime = context.conversation.read().tool_runtime.clone();
    let run = match &context.editor {
        None => tool_runtime.run_external(command)?,
        Some(editor) => {
            let proposal = Proposal::Tool {
                name: call_name.clone(),
                arguments,
            };
            if let Some(refusal) = ask_editor(editor, proposal, abort_signal.as_ref()).await {
                return Ok(refusal);
            }
            // Where no one can type: it runs apart, and the turn can stop it.
            let signal = abort_signal.unwrap_or_else(crate::base::create_abort_signal);
            command.unattended = Some((context.project()?, signal));
            tokio::task::spawn_blocking(move || tool_runtime.run_external(command)).await??
        }
    };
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

#[cfg(test)]
mod tests {
    use super::super::context::{NativeToolkit, NativeTools};
    use super::{eval_input_calls, eval_tool_calls};
    use crate::base::{AbortSignal, create_abort_signal};
    use crate::domain::client::{FunctionDeclaration, ToolCall, ToolResult};
    use crate::domain::config::settings::Settings;
    use crate::domain::tools::Toolkit;
    use crate::infra::chat::{AppContext, Input};
    use crate::infra::storage::tools::load_toolkits;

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
        fn toolkits(&self, _settings: &Settings, _root: &std::path::Path) -> Vec<NativeToolkit> {
            let declare = |name: &str| FunctionDeclaration {
                name: name.to_string(),
                description: String::new(),
                parameters: Default::default(),
            };
            let toolkit = Toolkit {
                description: String::new(),
                tools: vec!["mine".into(), "quiet".into()],
            };
            vec![("stub", toolkit, vec![declare("mine"), declare("quiet")])]
        }

        fn describe(
            &self,
            functions: &mut Vec<FunctionDeclaration>,
            _settings: &Settings,
            _root: &std::path::Path,
        ) {
            for function in functions {
                function.description = "described".into();
            }
        }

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
    async fn the_model_can_only_call_what_it_was_offered() {
        let (context, _) = plugged();
        let run = async |use_tools: &str, names: &[&str]| {
            context.conversation.write().use_tools = Some(use_tools.to_string());
            let input = Input::from_str(&context, "hello", None);
            let calls = names.iter().map(|v| call(v, json!({"name": "stub"})));
            let results = eval_input_calls(&input, calls.collect(), create_abort_signal()).await;
            let results = results.unwrap().into_iter().map(|v| v.output);
            results.collect::<Vec<_>>()
        };
        assert_eq!(run("mine", &["mine"]).await, [json!({"from": "stub"})]);
        for use_tools in ["quiet", "stub"] {
            let error = run(use_tools, &["mine"]).await[0]["error"].to_string();
            assert!(error.contains("you have no tool `mine`"), "{error}");
        }
        // Some models load a toolkit and use it at once.
        let outputs = run("stub", &["load_toolkit", "mine"]).await;
        assert_eq!(outputs[1], json!({"from": "stub"}));

        let functions = Input::from_str(&context, "hello", None).functions();
        assert_eq!(functions[0].description, "described");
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
    async fn arguments_that_are_not_json_are_told_to_the_model() {
        let (context, stub) = plugged();
        let calls = vec![call("mine", json!("{\"path\": \"a\" oops"))];
        let results = eval_tool_calls(&context, calls, None).await.unwrap();
        let error = results[0].output["error"].to_string();
        assert!(
            error.contains("was not run") && error.contains("column"),
            "{error}"
        );
        // Providers refuse a history where arguments are not an object.
        assert_eq!(results[0].call.arguments, json!({}));
        assert_eq!(*stub.finished.lock(), ["mine"]);
    }

    #[tokio::test]
    async fn web_search_without_api_key_is_explicit_error() {
        let context = AppContext::default();
        context.conversation.write().tool_runtime =
            std::sync::Arc::new(crate::infra::tools::InfraToolRuntime);
        let calls = vec![call("web_search", json!({"query": "rust async"}))];
        let results = eval_tool_calls(&context, calls, None).await.unwrap();
        let err = results[0].output["error"].as_str().unwrap();
        assert!(err.contains("TAVILY_API_KEY"), "err: {err}");
    }

    #[tokio::test]
    async fn load_toolkit_activates_the_toolkit() {
        let context = AppContext::default();
        let dir = std::env::temp_dir().join(format!("penpen-toolkit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("toolkits.toml");
        std::fs::write(
            &path,
            "[web]\ndescription = \"Web tools\"\ntools = [\"fetch\"]\n",
        )
        .unwrap();
        context.tool_registry.write().toolkits = load_toolkits(&path).unwrap();

        let calls = vec![call("load_toolkit", json!({"name": "web"}))];
        let results = eval_tool_calls(&context, calls, None).await.unwrap();

        assert_eq!(results[0].output["status"], "loaded");
        assert!(context.tool_registry.read().active_toolkits.contains("web"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn non_builtin_call_does_not_race_builtin_abort_wrapper() {
        let context = AppContext::default();
        let abort = create_abort_signal();
        abort.set_ctrlc();
        let output = super::eval_tool_call(
            &context,
            &call("load_toolkit", json!({"name": "missing"})),
            Some(abort),
            None,
        )
        .await;
        assert_ne!(
            output.get("error").and_then(|v| v.as_str()),
            Some("The user interrupted")
        );
    }

    #[derive(Debug)]
    struct BarrierTools {
        barrier: std::sync::Arc<tokio::sync::Barrier>,
        active: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        peak: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        order: std::sync::Arc<parking_lot::Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl crate::infra::chat::NativeTools for BarrierTools {
        fn toolkits(
            &self,
            _settings: &crate::domain::config::settings::Settings,
            _root: &std::path::Path,
        ) -> Vec<crate::infra::chat::NativeToolkit> {
            vec![]
        }

        fn describe(
            &self,
            _functions: &mut Vec<crate::domain::client::FunctionDeclaration>,
            _settings: &crate::domain::config::settings::Settings,
            _root: &std::path::Path,
        ) {
        }

        fn parallel_group(
            &self,
            _context: &AppContext,
            call: &ToolCall,
        ) -> Option<(crate::infra::chat::ParallelGroup, usize)> {
            (call.name == "par_read").then_some((crate::infra::chat::ParallelGroup::Read, 2))
        }

        async fn try_eval(
            &self,
            _context: &AppContext,
            call: &ToolCall,
            _abort_signal: Option<crate::base::AbortSignal>,
        ) -> Option<Value> {
            use std::sync::atomic::Ordering;
            let id = call.arguments["id"].as_str().unwrap_or("").to_string();
            if call.name == "par_read" {
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak.fetch_max(now, Ordering::SeqCst);
                self.barrier.wait().await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                self.order.lock().push(id.clone());
                return Some(json!({"id": id}));
            }
            self.order.lock().push(id.clone());
            Some(json!({"seq": id}))
        }

        fn after_calls(&self, _context: &AppContext, _results: &[ToolResult]) {}
    }

    #[tokio::test]
    async fn parallel_batch_runs_concurrently_and_preserves_order() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let peak = Arc::new(AtomicUsize::new(0));
        let order = Arc::new(parking_lot::Mutex::new(vec![]));
        let mut context = AppContext::default();
        context.native_tools = Some(Arc::new(BarrierTools {
            barrier: Arc::new(tokio::sync::Barrier::new(2)),
            active: Arc::new(AtomicUsize::new(0)),
            peak: Arc::clone(&peak),
            order: Arc::clone(&order),
        }));

        let calls = vec![
            ToolCall::new(
                "par_read".to_string(),
                json!({"id": "a"}),
                Some("id-a".to_string()),
            ),
            ToolCall::new(
                "par_read".to_string(),
                json!({"id": "b"}),
                Some("id-b".to_string()),
            ),
            call("seq_write", json!({"id": "c"})),
        ];
        let results = eval_tool_calls(&context, calls, None).await.unwrap();
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        assert_eq!(results[0].output["id"], "a");
        assert_eq!(results[1].output["id"], "b");
        assert_eq!(results[2].output["seq"], "c");
        assert_eq!(order.lock().last().map(String::as_str), Some("c"));
    }
}
