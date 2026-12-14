//! `delegate`: an agent gives a task to another one, which starts from nothing and answers once.
//!
//! The card of an agent lists those it may call. An agent that was called cannot call others.
use crate::chat::{
    Agent, AppContext, Conversation, Input, agent_description, call_chat_completions,
    call_chat_completions_streaming, list_agents,
};
use crate::client::FunctionDeclaration;
use crate::function::{ToolRegistry, truncate_tool_output};
use crate::utils::{AbortSignal, create_abort_signal, dimmed_text, strip_think_tag};

use anyhow::{Context, Result, bail};
use futures_util::future::BoxFuture;
use parking_lot::RwLock;
use serde_json::{Value, json};

use std::sync::Arc;

pub const DELEGATE: &str = "delegate";
const DECLARATION: &str = include_str!("../../assets/tools/delegate.yaml");

/// `None` when there is no one to call.
pub fn delegate_declaration(conversation: &Conversation) -> Option<FunctionDeclaration> {
    declare(&callable_agents(conversation))
}

/// Those that the card lists and that exist. None for an agent that was itself called.
fn callable_agents(conversation: &Conversation) -> Vec<String> {
    let Some(agent) = conversation.agent.as_ref() else {
        return vec![];
    };
    if conversation.is_delegate || agent.delegates().is_empty() {
        return vec![];
    }
    let existing = list_agents();
    let listed = agent.delegates().iter();
    listed.filter(|v| existing.contains(v)).cloned().collect()
}

fn declare(agents: &[String]) -> Option<FunctionDeclaration> {
    if agents.is_empty() {
        return None;
    }
    let mut declaration: FunctionDeclaration =
        serde_yaml_ng::from_str(DECLARATION).expect("a valid declaration");
    let properties = declaration.parameters.properties.as_mut()?;
    let agent = properties.get_mut("agent")?;
    let lines = agents
        .iter()
        .map(|v| format!("\n- {v}: {}", agent_description(v)));
    let described = agent.description.take().unwrap_or_default() + &lines.collect::<String>();
    agent.description = Some(described);
    agent.enum_value = Some(agents.to_vec());
    Some(declaration)
}

/// Boxed, as the agent that is called uses tools too.
pub fn delegate<'a>(
    context: &'a AppContext,
    arguments: &'a Value,
    abort_signal: Option<AbortSignal>,
) -> BoxFuture<'a, Result<Value>> {
    Box::pin(async move {
        let text = |name: &str| {
            let value = arguments[name].as_str().map(str::trim);
            let value = value.filter(|v| !v.is_empty());
            value.with_context(|| format!("Missing required parameter `{name}` for {DELEGATE}"))
        };
        let (name, task) = (text("agent")?, text("task")?);
        let agents = callable_agents(&context.conversation.read());
        if !agents.iter().any(|v| v == name) {
            bail!("`{name}` cannot be called. Can be: {}", agents.join(", "));
        }
        let signal = abort_signal.unwrap_or_else(create_abort_signal);
        let callee = fresh_context(context);
        let agent = Agent::init(&callee, name, signal.clone()).await?;
        {
            let mut conversation = callee.conversation.write();
            conversation.rag = agent.rag();
            conversation.agent = Some(agent);
            conversation.init_agent_shared_variables()?;
        }
        let answer = run(context, &callee, task, signal).await;
        println!("{}", dimmed_text(&format!("← {name}")));
        let answer = truncate_tool_output(answer?, &context.settings.tools);
        Ok(json!({"agent": name, "answer": answer}))
    })
}

/// The same settings and tools, but nothing of what was said or loaded.
fn fresh_context(context: &AppContext) -> AppContext {
    let caller = context.conversation.read();
    let registry = {
        let tools = context.tool_registry.read();
        ToolRegistry {
            functions: tools.functions.clone(),
            toolkits: tools.toolkits.clone(),
            active_toolkits: Default::default(),
        }
    };
    let conversation = Conversation {
        settings: caller.settings.clone(),
        tool_registry: Arc::new(RwLock::new(registry)),
        chat_model: caller.chat_model.clone(),
        code_model: caller.code_model.clone(),
        temperature: caller.temperature,
        top_p: caller.top_p,
        use_tools: caller.use_tools.clone(),
        model: caller.model.clone(),
        is_delegate: true,
        ..Default::default()
    };
    AppContext {
        native_tools: context.native_tools.clone(),
        ..AppContext::new(conversation)
    }
}

async fn run(
    caller: &AppContext,
    callee: &AppContext,
    task: &str,
    signal: AbortSignal,
) -> Result<String> {
    let mut input = Input::from_str(callee, task, None);
    input.use_embeddings(signal.clone()).await?;
    let client = input.create_client()?;
    loop {
        let reply = match input.stream() {
            true => call_chat_completions_streaming(&input, client.as_ref(), signal.clone()).await,
            false => call_chat_completions(&input, true, client.as_ref(), signal.clone()).await,
        };
        // Also when it fails: these tokens were paid.
        let usage = callee.conversation.write().last_turn_usage.take();
        if let Some(usage) = usage {
            caller.conversation.write().record_subagent_usage(usage);
        }
        let (text, results) = reply?;
        if results.is_empty() {
            return Ok(strip_think_tag(&text).trim().to_string());
        }
        input = input.merge_tool_results(text, results);
    }
}

#[cfg(test)]
mod tests {
    use super::{DELEGATE, declare, delegate, delegate_declaration, fresh_context};
    use crate::chat::{Agent, AppContext};

    use serde_json::json;

    /// Runs with the agents `boss`, which may call `worker` and `gone`, and `worker`.
    async fn with_agents(test: impl AsyncFnOnce(AppContext)) {
        let dir = std::env::temp_dir().join(format!("penpen-delegate-{}", std::process::id()));
        for (name, card) in [
            ("boss", "name: boss\ndelegates: [worker, gone]\n"),
            (
                "worker",
                "name: worker\ndescription: Works\ndelegates: [boss]\n",
            ),
        ] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("agent_card.yaml"), card).unwrap();
        }
        // SAFETY: tests run on a single thread.
        unsafe { std::env::set_var("PENPEN_AGENTS_DIR", &dir) };
        let context = AppContext::default();
        let boss = Agent::init(&context, "boss", crate::utils::create_abort_signal()).await;
        context.conversation.write().agent = Some(boss.unwrap());
        test(context).await;
        // SAFETY: as above.
        unsafe { std::env::remove_var("PENPEN_AGENTS_DIR") };
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn an_agent_is_told_whom_it_may_call() {
        with_agents(async |context| {
            let declaration = delegate_declaration(&context.conversation.read()).unwrap();
            assert_eq!(declaration.name, DELEGATE);
            let agent = &declaration.parameters.properties.unwrap()["agent"];
            assert_eq!(agent.enum_value, Some(vec!["worker".to_string()]));
            let description = agent.description.as_deref().unwrap();
            assert!(description.ends_with("- worker: Works"), "{description}");
        })
        .await;
        assert!(declare(&[]).is_none());
    }

    #[tokio::test]
    async fn only_the_listed_agents_can_be_called() {
        with_agents(async |context| {
            for name in ["boss", "gone", "%dev%"] {
                let arguments = json!({"agent": name, "task": "x"});
                let error = delegate(&context, &arguments, None).await.unwrap_err();
                assert!(error.to_string().contains("Can be: worker"), "{error}");
            }
            let error = delegate(&context, &json!({"agent": "worker"}), None).await;
            assert!(error.unwrap_err().to_string().contains("`task`"));
        })
        .await;
    }

    #[tokio::test]
    async fn an_agent_that_was_called_starts_afresh_and_calls_no_one() {
        with_agents(async |context| {
            let loaded = "web".to_string();
            context.tool_registry.write().active_toolkits.insert(loaded);
            let callee = fresh_context(&context);
            assert!(callee.tool_registry.read().active_toolkits.is_empty());
            let signal = crate::utils::create_abort_signal();
            let worker = Agent::init(&callee, "worker", signal).await.unwrap();
            callee.conversation.write().agent = Some(worker);
            assert!(delegate_declaration(&callee.conversation.read()).is_none());
            let arguments = json!({"agent": "boss", "task": "x"});
            assert!(delegate(&callee, &arguments, None).await.is_err());
        })
        .await;
    }
}
