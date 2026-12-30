//! `delegate`: an agent gives a task to another one, which starts from nothing and answers once.
//!
//! The file of an agent lists those it may call. An agent that was called cannot call others.
use crate::base::{AbortSignal, create_abort_signal, strip_think_tag};
use crate::domain::conversation::editor::{Delegated, Editor};
use crate::domain::tools::{DELEGATE, truncate_tool_output};
use crate::domain::ui_port::say;
use crate::infra::chat::{
    AppContext, Conversation, Input, call_chat_completions, call_chat_completions_streaming,
};

use anyhow::{Context, Result, bail};
use futures_util::future::BoxFuture;
use parking_lot::RwLock;
use serde_json::{Value, json};

use std::sync::Arc;

/// Those that its file lists and that exist. None for an agent that was itself called.
fn callable_agents(conversation: &Conversation) -> Vec<String> {
    if conversation.is_delegate {
        return vec![];
    }
    let listed = conversation.agent_delegates().into_iter();
    listed.filter(|v| conversation.has_agent(v)).collect()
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
        let caller_subject = crate::infra::chat::activity_log::subject_for_context(context);
        let callee = fresh_context(context);
        let loader = {
            let mut conv = callee.conversation.write();
            conv.delegate_subject = Some(caller_subject.clone());
            conv.agent_loader()
        };
        let agent = loader.load(name)?;
        callee.conversation.write().use_agent_obj(agent)?;
        crate::infra::chat::activity_log::log_event_with_role(
            context,
            crate::domain::conversation::activity::ActivityEvent {
                subject: &caller_subject,
                role: name,
                event: "delegate_start",
                tool: DELEGATE,
                detail: &format!("delegation start to {name}"),
                ..Default::default()
            },
        );
        let answer = run(context, &callee, task, signal.clone()).await;
        say!(Dim, "← {name}");
        let (text, in_tok, cached_tok, out_tok) = match answer {
            Ok(res) => res,
            Err(err) => {
                if signal.aborted() {
                    crate::infra::chat::activity_log::log_event_with_role(
                        context,
                        crate::domain::conversation::activity::ActivityEvent {
                            subject: &caller_subject,
                            role: name,
                            event: "interrupted",
                            tool: DELEGATE,
                            detail: "aborted",
                            ..Default::default()
                        },
                    );
                } else {
                    crate::infra::chat::activity_log::log_event_with_role(
                        context,
                        crate::domain::conversation::activity::ActivityEvent {
                            subject: &caller_subject,
                            role: name,
                            event: "delegate_end",
                            tool: DELEGATE,
                            detail: &format!("delegation failed, back from {name}: {err:#}"),
                            ..Default::default()
                        },
                    );
                }
                return Err(err);
            }
        };
        crate::infra::chat::activity_log::log_event_with_role(
            context,
            crate::domain::conversation::activity::ActivityEvent {
                subject: &caller_subject,
                role: name,
                event: "delegate_end",
                tool: DELEGATE,
                detail: &format!(
                    "delegation end, back from {name}, in={in_tok} cached={cached_tok} out={out_tok}"
                ),
                // Each of its rounds has its own row.
                ..Default::default()
            },
        );
        let answer = truncate_tool_output(text, &context.settings.tools);
        Ok(json!({"agent": name, "answer": answer}))
    })
}

/// The same settings and tools, but nothing of what was said or loaded.
fn fresh_context(context: &AppContext) -> AppContext {
    let caller = context.conversation.read();
    let registry = {
        let mut tools = context.tool_registry.read().clone();
        tools.active_toolkits.clear();
        tools
    };
    let conversation = Conversation {
        settings: caller.settings.clone(),
        tool_registry: Arc::new(RwLock::new(registry)),
        chat_model: caller.chat_model.clone(),
        code_model: caller.code_model.clone(),
        temperature: caller.temperature,
        top_p: caller.top_p,
        use_tools: caller.use_tools.clone(),
        info_flag: false,
        working_mode: crate::domain::config::WorkingMode::Repl,
        model: caller.model.clone(),
        last_message: None,
        attachments: None,
        session: None,
        workdir: caller.workdir.clone(),
        is_delegate: true,
        delegate_subject: None,
        dev: None,
        client_runtime: caller.client_runtime.clone(),
        agent_store: caller.agent_store.clone(),
        session_store: caller.session_store.clone(),
        config_store: caller.config_store.clone(),
        tool_store: caller.tool_store.clone(),
        tool_runtime: caller.tool_runtime.clone(),
        system_env: caller.system_env.clone(),
        last_turn_usage: None,
        is_turn_over: false,
        last_context: None,
        base_model_cache: Default::default(),
    };
    let editor = context.editor.clone();
    AppContext {
        native_tools: context.native_tools.clone(),
        renderer: context.renderer.clone(),
        editor: editor.map(|v| Arc::new(Delegated(v)) as Arc<dyn Editor>),
        activity_log: context.activity_log.clone(),
        attachment_loader: context.attachment_loader.clone(),
        ..AppContext::new(conversation)
    }
}

async fn run(
    caller: &AppContext,
    callee: &AppContext,
    task: &str,
    signal: AbortSignal,
) -> Result<(String, u64, u64, u64)> {
    let mut input = Input::from_str(callee, task, None);
    let client = input.create_client()?;
    let (mut total_in, mut total_cached, mut total_out) = (0u64, 0u64, 0u64);
    loop {
        let reply = match input.stream() {
            true => call_chat_completions_streaming(&input, client.as_ref(), signal.clone()).await,
            false => call_chat_completions(&input, true, client.as_ref(), signal.clone()).await,
        };
        // Also when it fails: these tokens were paid.
        let usage = callee.conversation.write().last_turn_usage.take();
        if let Some(usage) = usage {
            total_in += usage.input_tokens;
            total_cached += usage.cached_tokens;
            total_out += usage.output_tokens;
            caller.conversation.write().record_subagent_usage(usage);
        }
        let (text, results) = reply?;
        if results.is_empty() {
            return Ok((
                strip_think_tag(&text).trim().to_string(),
                total_in,
                total_cached,
                total_out,
            ));
        }
        input = input.with_tool_round(text, results);
    }
}

#[cfg(test)]
mod tests {
    use super::{delegate, fresh_context};
    use crate::domain::conversation::agents::{
        AgentStore, declare_agents as declare, delegate_declaration,
    };
    use crate::domain::tools::delegate::DELEGATE;
    use crate::infra::chat::{AppContext, Conversation};

    use serde_json::json;

    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    #[derive(Debug)]
    struct FakeAgentStore {
        agents: BTreeMap<String, String>,
    }

    impl AgentStore for FakeAgentStore {
        fn list_agents(&self) -> Vec<String> {
            self.agents.keys().cloned().collect()
        }

        fn list_user_agents(&self) -> Vec<String> {
            self.list_agents()
        }

        fn agent_text(&self, name: &str) -> Option<String> {
            self.agents.get(name).cloned()
        }

        fn agent_file(&self, name: &str) -> PathBuf {
            PathBuf::from(format!("{name}.md"))
        }

        fn seed_user_agent_if_built_in(&self, name: &str) -> anyhow::Result<PathBuf> {
            Ok(self.agent_file(name))
        }
    }

    fn fake_agents() -> Arc<dyn AgentStore> {
        Arc::new(FakeAgentStore {
            agents: BTreeMap::from([
                (
                    "boss".to_string(),
                    "+++\ndelegates = [\"worker\", \"gone\"]\n+++\nLead.".to_string(),
                ),
                (
                    "worker".to_string(),
                    "+++\ndescription = \"Works\"\ndelegates = [\"boss\"]\n+++\nWork.".to_string(),
                ),
            ]),
        })
    }

    /// Runs with the agents `boss`, which may call `worker` and `gone`, and `worker`.
    async fn with_agents(test: impl AsyncFnOnce(AppContext)) {
        let conv = Conversation::default().with_agent_store(fake_agents());
        let context = AppContext::new(conv);
        let loader = context.conversation.read().agent_loader();
        let agent = loader.load("boss").unwrap();
        context.conversation.write().use_agent_obj(agent).unwrap();
        test(context).await;
    }

    #[tokio::test]
    async fn an_agent_is_told_whom_it_may_call() {
        with_agents(async |context| {
            let conv = context.conversation.read();
            let declaration = delegate_declaration(
                conv.agent_store.as_ref(),
                conv.is_delegate,
                conv.agent_delegates(),
            )
            .unwrap();
            assert_eq!(declaration.name, DELEGATE);
            let agent = &declaration.parameters.properties.unwrap()["agent"];
            assert_eq!(agent.enum_value, Some(vec!["worker".to_string()]));
            let description = agent.description.as_deref().unwrap();
            assert!(description.ends_with("- worker: Works"), "{description}");
        })
        .await;
        assert!(declare(fake_agents().as_ref(), &[]).is_none());
    }

    #[tokio::test]
    async fn only_the_listed_agents_can_be_called() {
        with_agents(async |context| {
            assert_disallowed_delegates(&context).await;
            let error = delegate(&context, &json!({"agent": "worker"}), None).await;
            assert!(error.unwrap_err().to_string().contains("`task`"));
        })
        .await;
    }

    async fn assert_disallowed_delegates(context: &AppContext) {
        for name in ["boss", "gone", "PenDev"] {
            let arguments = json!({"agent": name, "task": "x"});
            let error = delegate(context, &arguments, None).await.unwrap_err();
            assert!(error.to_string().contains("Can be: worker"), "{error}");
        }
    }

    #[derive(Debug)]
    struct NoopRenderer;

    #[async_trait::async_trait]
    impl crate::infra::chat::ReplyRenderer for NoopRenderer {
        fn print_markdown(
            &self,
            _settings: &crate::domain::config::settings::DisplaySettings,
            _text: &str,
        ) -> anyhow::Result<()> {
            Ok(())
        }

        async fn render_stream(
            &self,
            _rx: tokio::sync::mpsc::UnboundedReceiver<crate::domain::client::SseEvent>,
            _display: &crate::domain::config::settings::Shared<
                crate::domain::config::settings::DisplaySettings,
            >,
            _abort_signal: crate::base::AbortSignal,
        ) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct StubActivityLog;

    impl crate::domain::conversation::activity::ActivityLog for StubActivityLog {
        fn record(&self, _event: crate::domain::conversation::activity::ActivityEvent<'_>) {}
    }

    #[derive(Debug)]
    struct StubAttachmentLoader;

    #[async_trait::async_trait]
    impl crate::domain::conversation::attachments::AttachmentLoader for StubAttachmentLoader {
        async fn load(
            &self,
            _loaders: &std::collections::HashMap<String, String>,
            _last_reply: Option<String>,
            _sources: Vec<String>,
        ) -> anyhow::Result<crate::domain::conversation::attachments::Attachments> {
            anyhow::bail!("stub loader")
        }
    }

    #[tokio::test]
    async fn an_agent_that_was_called_starts_afresh_and_calls_no_one() {
        with_agents(async |context| {
            let activity_log: Arc<dyn crate::domain::conversation::activity::ActivityLog> =
                Arc::new(StubActivityLog);
            let attachment_loader: Arc<
                dyn crate::domain::conversation::attachments::AttachmentLoader,
            > = Arc::new(StubAttachmentLoader);
            let context = context
                .with_renderer(std::sync::Arc::new(NoopRenderer))
                .with_activity_log(activity_log.clone())
                .with_attachment_loader(attachment_loader.clone());
            let loaded = "web".to_string();
            context.tool_registry.write().active_toolkits.insert(loaded);
            let callee = fresh_context(&context);
            assert_ports_shared(&context, &callee);
            assert!(Arc::ptr_eq(
                callee.activity_log.as_ref().unwrap(),
                &activity_log
            ));
            assert!(Arc::ptr_eq(
                callee.attachment_loader.as_ref().unwrap(),
                &attachment_loader
            ));
            assert!(callee.renderer.is_some());
            assert!(callee.tool_registry.read().active_toolkits.is_empty());
            let loader = callee.conversation.read().agent_loader();
            let agent = loader.load("worker").unwrap();
            callee.conversation.write().use_agent_obj(agent).unwrap();
            assert!(current_delegate_declaration(&callee).is_none());
            let arguments = json!({"agent": "boss", "task": "x"});
            assert!(delegate(&callee, &arguments, None).await.is_err());
        })
        .await;
    }

    fn assert_ports_shared(caller: &AppContext, callee: &AppContext) {
        let src = caller.conversation.read();
        let dst = callee.conversation.read();
        assert!(Arc::ptr_eq(&src.client_runtime, &dst.client_runtime));
        assert!(Arc::ptr_eq(&src.agent_store, &dst.agent_store));
        assert!(Arc::ptr_eq(&src.session_store, &dst.session_store));
        assert!(Arc::ptr_eq(&src.config_store, &dst.config_store));
        assert!(Arc::ptr_eq(&src.tool_store, &dst.tool_store));
        assert!(Arc::ptr_eq(&src.tool_runtime, &dst.tool_runtime));
        assert!(Arc::ptr_eq(&src.system_env, &dst.system_env));
    }

    fn current_delegate_declaration(
        context: &AppContext,
    ) -> Option<crate::domain::client::FunctionDeclaration> {
        let conv = context.conversation.read();
        delegate_declaration(
            conv.agent_store.as_ref(),
            conv.is_delegate,
            conv.agent_delegates(),
        )
    }
}
