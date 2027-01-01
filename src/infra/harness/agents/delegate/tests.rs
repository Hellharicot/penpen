use super::prompt::{
    build_delegate_user_message_for_role, build_subagent_completion_data,
    build_subagent_completion_data_for_round_with_date, build_subagent_functions,
    build_subagent_system_prompt, is_delegate_tool,
};
use super::session::{RoundNudge, SubagentFinishCtx, finish_subagent_session};
use super::stream::{SubagentPilotGuard, resolve_subagent_model, subagent_chat_completions};
use crate::base::AbortSignal;
use crate::domain::client::{
    ChatCompletionsData, Client, FunctionDeclaration, Message, MessageContent, MessageRole, Model,
    StreamSink,
};
use crate::domain::conversation::system_prompt::patch_messages_with_date;
use crate::domain::harness::assets::{HARNESS_ROLES, HARNESS_TOOLS, harness_role_tool_cap};
use crate::infra::chat::{AppContext, compress_code_session, eval_tool_calls};
use crate::infra::harness::runtime::dev_state::dev_state;
use crate::infra::harness::runtime::routing::is_aborted;
use anyhow::{Context, Result, bail};
use serde_json::json;

#[test]
fn every_role_is_offered_exactly_its_tools() {
    for role in HARNESS_ROLES {
        let cap = harness_role_tool_cap(role);
        let mut expected: Vec<&str> = cap.to_vec();
        expected.sort_unstable();
        let functions = build_subagent_functions(role, &HARNESS_TOOLS, &[]);
        let names: Vec<&str> = functions.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, expected, "{role}");
    }
    let can_delegate = |role: &&str| {
        harness_role_tool_cap(role)
            .iter()
            .any(|v| is_delegate_tool(v))
    };
    let delegating: Vec<&str> = HARNESS_ROLES.into_iter().filter(can_delegate).collect();
    // Never an agent that another one calls, or they could call each other for ever.
    assert_eq!(
        delegating,
        ["PenBuild", "PenCare", "PenCheck", "PenPlan", "PenSpecs"]
    );
}

#[test]
fn subagent_functions_respect_role_cap() {
    let requested = vec![
        "read_spec",
        "run_read",
        "run_write",
        "run_oracle",
        "report_task",
        "fs_write",
    ];
    let fns = build_subagent_functions("PenDev", &requested, &[]);
    let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"run_read"));
    assert!(!names.contains(&"run_write"));
    assert!(!names.contains(&"run_oracle"));
    assert!(names.contains(&"report_task"));
    assert!(!names.contains(&"read_spec"));
    assert!(!names.contains(&"fs_write"));
}

#[test]
fn unknown_role_yields_no_functions_fail_closed() {
    let fns = build_subagent_functions("_nope", &["read_spec", "run_read", "run_oracle"], &[]);
    assert!(fns.is_empty());
}

struct FlakyThenOkClient {
    model: Model,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    failures: usize,
}

#[async_trait::async_trait]
impl Client for FlakyThenOkClient {
    fn model(&self) -> &Model {
        &self.model
    }
    async fn chat_completions(
        &self,
        _data: ChatCompletionsData,
    ) -> Result<crate::domain::client::ChatCompletionsOutput> {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if n <= self.failures {
            bail!("Service Unavailable (status: 503)");
        }
        Ok(crate::domain::client::ChatCompletionsOutput::new(
            "ok after retry",
        ))
    }
    async fn chat_completions_streaming(
        &self,
        _handler: &mut dyn StreamSink,
        _data: ChatCompletionsData,
    ) -> Result<()> {
        bail!("streaming not supported by the mock")
    }
}

#[tokio::test]
async fn llm_call_retries_twice_on_transient_then_success() {
    let config = AppContext::default().with_native_tools(std::sync::Arc::new(
        crate::infra::harness::agents::tools::HarnessTools::default(),
    ));
    config.settings.run.write().stream = false;
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let client = FlakyThenOkClient {
        model: Model::new("mock", "mock-model"),
        calls: calls.clone(),
        failures: 2,
    };
    let data = ChatCompletionsData {
        messages: vec![Message::new(
            MessageRole::User,
            MessageContent::Text("hello".to_string()),
        )],
        temperature: None,
        top_p: None,
        functions: None,
        stream: false,
    };
    let out = subagent_chat_completions(&client, &config, "PenSearch", data, None)
        .await
        .expect("the 3rd call must succeed");
    assert_eq!(out.text, "ok after retry");
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "1 attempt + 2 retries = 3 calls"
    );
}

struct Always400 {
    model: Model,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl Client for Always400 {
    fn model(&self) -> &Model {
        &self.model
    }
    async fn chat_completions(
        &self,
        _data: ChatCompletionsData,
    ) -> Result<crate::domain::client::ChatCompletionsOutput> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        bail!("Bad Request (status: 400)");
    }
    async fn chat_completions_streaming(
        &self,
        _handler: &mut dyn StreamSink,
        _data: ChatCompletionsData,
    ) -> Result<()> {
        bail!("streaming not supported by the mock")
    }
}

#[tokio::test]
async fn llm_call_does_not_retry_on_4xx() {
    let config = AppContext::default().with_native_tools(std::sync::Arc::new(
        crate::infra::harness::agents::tools::HarnessTools::default(),
    ));
    config.settings.run.write().stream = false;
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let client = Always400 {
        model: Model::new("mock", "mock-model"),
        calls: calls.clone(),
    };
    let data = ChatCompletionsData {
        messages: vec![Message::new(
            MessageRole::User,
            MessageContent::Text("hello".to_string()),
        )],
        temperature: None,
        top_p: None,
        functions: None,
        stream: false,
    };
    let err = subagent_chat_completions(&client, &config, "PenSearch", data, None)
        .await
        .expect_err("400 must not be retried");
    let full = format!("{err:#}");
    assert!(full.contains("400"), "got: {full}");
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "no retry on 4xx"
    );
}

#[test]
fn subagent_system_prompt_pushed_only_once_on_reload() {
    use crate::domain::session::state::Session;
    let mut session = Session::default();
    session.set_save_session(Some(false));
    session.push_message(Message::new(
        MessageRole::System,
        MessageContent::Text("existing system".to_string()),
    ));
    session.push_message(Message::new(
        MessageRole::User,
        MessageContent::Text("old question".to_string()),
    ));
    let before = session.messages_mut().len();
    if session.messages_mut().is_empty() {
        session.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text(build_subagent_system_prompt("PenSearch").unwrap()),
        ));
    }
    assert_eq!(
        session.messages_mut().len(),
        before,
        "no duplicated system prompt on reload"
    );
    let system_count = session
        .messages_mut()
        .iter()
        .filter(|m| m.role == MessageRole::System)
        .count();
    assert_eq!(system_count, 1);
}

struct NudgeThenFinishClient {
    model: Model,
    calls: std::sync::atomic::AtomicUsize,
    finish_on_call: usize,
    nudge_counts: std::sync::Mutex<Vec<usize>>,
}

impl NudgeThenFinishClient {
    fn new(finish_on_call: usize) -> Self {
        Self {
            model: Model::new("mock", "mock-model"),
            calls: std::sync::atomic::AtomicUsize::new(0),
            finish_on_call,
            nudge_counts: std::sync::Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl Client for NudgeThenFinishClient {
    fn model(&self) -> &Model {
        &self.model
    }
    async fn chat_completions(
        &self,
        data: ChatCompletionsData,
    ) -> Result<crate::domain::client::ChatCompletionsOutput> {
        let count = data
            .messages
            .iter()
            .filter(|m| match &m.content {
                MessageContent::Text(t) => t.contains("max_rounds_before_nudge"),
                _ => false,
            })
            .count();
        self.nudge_counts.lock().unwrap().push(count);
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if call >= self.finish_on_call {
            return Ok(crate::domain::client::ChatCompletionsOutput {
                text: "clean wrapped response".to_string(),
                tool_calls: vec![],
                input_tokens: Some(1),
                output_tokens: Some(1),
                cached_tokens: Some(0),
                cache_write_extra: 0,
                is_cut: false,
            });
        }
        Ok(crate::domain::client::ChatCompletionsOutput {
            text: "working".to_string(),
            tool_calls: vec![crate::domain::client::ToolCall::new(
                "read_spec".to_string(),
                json!({"spec_id": "S-1"}),
                Some(format!("call-{call}")),
            )],
            input_tokens: Some(1),
            output_tokens: Some(1),
            cached_tokens: Some(0),
            cache_write_extra: 0,
            is_cut: false,
        })
    }
    async fn chat_completions_streaming(
        &self,
        _handler: &mut dyn StreamSink,
        _data: ChatCompletionsData,
    ) -> Result<()> {
        bail!("streaming not supported by the mock")
    }
}

#[tokio::test]
async fn max_rounds_before_nudge_sends_single_nudge_without_truncating() {
    let config = AppContext::default().with_native_tools(std::sync::Arc::new(
        crate::infra::harness::agents::tools::HarnessTools::default(),
    ));
    config.settings.run.write().stream = false;
    config.conversation.write().chat_model = "mock:mock-model".to_string();
    config.tool_registry.write().functions = {
        let mut f = crate::domain::tools::registry::Functions::default();
        let decl = FunctionDeclaration::parse(
            "name = \"read_spec\"\ndescription = \"test\"\n[parameters]\ntype = \"object\"\n\
             properties = {}\nrequired = []\n",
        )
        .unwrap();
        f.add_for_test(decl);
        f
    };
    let mut messages = vec![Message::new(
        MessageRole::User,
        MessageContent::Text("question test".to_string()),
    )];
    // Finishes on call 3 even though the nudge triggers after round 1: no hard cutoff
    // and the nudge is only injected once.
    let client = NudgeThenFinishClient::new(3);
    let (text, _in, _cached, _out, _new) = run_inner_with_mock(
        &config,
        "PenSearch",
        &mut messages,
        1,
        None,
        "2026-12-21",
        &client,
    )
    .await
    .expect("expected no blocking Err");
    assert_eq!(text, "clean wrapped response");
    assert_eq!(*client.nudge_counts.lock().unwrap(), vec![0, 1, 1]);
}

#[test]
fn round_nudge_zero_is_disabled_and_positive_limit_merges_into_trailing_user_message() {
    let config = AppContext::default();
    let mut messages = vec![Message::new(
        MessageRole::User,
        MessageContent::Text("initial prompt".to_string()),
    )];
    let mut disabled = RoundNudge::new(0);
    assert!(
        disabled
            .apply(&config, "PenSearch", "mock:m", 0, (0, 0, 0), &mut messages)
            .is_none()
    );
    assert_eq!(messages.len(), 1);
    match &messages[0].content {
        MessageContent::Text(t) => assert_eq!(t, "initial prompt"),
        other => panic!("expected text message, got {other:?}"),
    }

    let mut nudge = RoundNudge::new(1);
    let pushed = nudge.apply(&config, "PenSearch", "mock:m", 1, (0, 0, 0), &mut messages);
    assert!(pushed.is_none());
    assert_eq!(messages.len(), 1);
    match &messages[0].content {
        MessageContent::Text(t) => {
            assert!(t.contains("initial prompt"), "{t}");
            assert!(t.contains("max_rounds_before_nudge"), "{t}");
        }
        other => panic!("expected text message, got {other:?}"),
    }
}

async fn run_inner_with_mock(
    config: &AppContext,
    role: &str,
    messages: &mut Vec<Message>,
    max_rounds_before_nudge: usize,
    abort_signal: Option<AbortSignal>,
    current_date: &str,
    client: &dyn Client,
) -> Result<(String, u64, u64, u64, Vec<Message>)> {
    let model = client.model().clone();
    let requested: Vec<&str> = harness_role_tool_cap(role).to_vec();
    let functions = {
        let cfg = config.conversation.read();
        build_subagent_functions(
            role,
            &requested,
            cfg.tool_registry.read().functions.declarations(),
        )
    };
    let mut new_messages: Vec<Message> = Vec::new();
    let mut total_in = 0u64;
    let mut total_cached = 0u64;
    let mut total_out = 0u64;
    let final_text;
    let _pilot_guard = SubagentPilotGuard::new(config, role);
    let mut round: usize = 0;
    let mut nudge = RoundNudge::new(max_rounds_before_nudge);
    loop {
        if let Some(ref signal) = abort_signal
            && is_aborted(signal)
        {
            bail!("Sub-agent `_{role}_` interrupted (CTRL+C)");
        }
        if let Some(nudge_msg) = nudge.apply(
            config,
            role,
            &model.id(),
            round,
            (total_in, total_cached, total_out),
            messages,
        ) {
            new_messages.push(nudge_msg);
        }
        round += 1;
        let system_prompt_date = config.settings.run.read().system_prompt_date;
        patch_messages_with_date(messages, &model, system_prompt_date, current_date);
        let data = build_subagent_completion_data(config, messages, &functions);
        let output = client
            .chat_completions(data)
            .await
            .context("Sub-agent chat-completions call failed")?;
        if let (Some(in_tok), Some(out_tok)) = (output.input_tokens, output.output_tokens) {
            total_in += in_tok;
            total_out += out_tok;
            total_cached += output.cached_tokens.unwrap_or(0);
        }
        if output.tool_calls.is_empty() {
            final_text = output.text;
            break;
        }
        let results = eval_tool_calls(config, output.tool_calls.clone(), abort_signal.clone())
            .await
            .context("Sub-agent tool call evaluation failed")?;
        let results = if results.is_empty() {
            output
                .tool_calls
                .iter()
                .map(|call| crate::domain::client::ToolResult::new(call.clone(), json!("DONE")))
                .collect()
        } else {
            results
        };
        let assistant_msg = Message::new(
            MessageRole::Assistant,
            MessageContent::ToolCalls(crate::domain::client::MessageContentToolCalls::new(
                results,
                output.text.clone(),
            )),
        );
        messages.push(assistant_msg.clone());
        new_messages.push(assistant_msg);
    }
    Ok((final_text, total_in, total_cached, total_out, new_messages))
}

#[test]
fn code_session_date_midnight() {
    use crate::domain::session::state::Session;

    let config = AppContext::default();
    config.settings.run.write().system_prompt_date = true;
    let mut model = Model::new("mock", "code");
    model.data_mut().no_system_message = true;
    let mut session = Session::default();
    session.push_message(Message::new(
        MessageRole::System,
        MessageContent::Text("CODE system".to_string()),
    ));
    session.push_message(Message::new(
        MessageRole::User,
        MessageContent::Text("first CODE request".to_string()),
    ));

    let build_request = |session: &mut Session, current_date: &str| {
        let raw_before = serde_json::to_string(session.messages()).unwrap();
        let data = build_subagent_completion_data_for_round_with_date(
            &config,
            session,
            &model,
            &[],
            current_date,
        );
        assert_eq!(
            serde_json::to_string(session.messages()).unwrap(),
            raw_before,
            "request construction must not mutate raw session history"
        );
        let request_text = data
            .messages
            .iter()
            .map(|message| message.content.to_text())
            .collect::<Vec<_>>()
            .join("\n");
        let date_lines: Vec<&str> = request_text
            .lines()
            .filter(|line| line.starts_with("Current date:"))
            .collect();
        assert_eq!(date_lines, vec!["Current date: 2026-12-21"]);
        assert!(!request_text.contains("Current date: 2026-12-22"));
    };

    build_request(&mut session, "2026-12-21");
    session.push_message(Message::new(
        MessageRole::User,
        MessageContent::Text("second CODE request".to_string()),
    ));
    build_request(&mut session, "2026-12-22");
}

fn agent_model_config() -> AppContext {
    use crate::domain::config::providers::{ModelData, ProviderEntry};

    let config = AppContext::default();
    config.conversation.write().client_runtime =
        std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
    let mut base = ModelData::new("base");
    base.reasoning = Some(json!("low"));
    let mut other = ModelData::new("other");
    other.reasoning = Some(json!("low"));
    config.settings.providers.write().clients = vec![ProviderEntry::new("mock", vec![base, other])];
    {
        let mut conversation = config.conversation.write();
        conversation.working_mode = crate::domain::config::WorkingMode::Dev;
        conversation.code_model = Some("mock:base".to_string());
    }
    config
}

#[test]
fn code_agent_reasoning_overrides_the_model_and_empty_settings_use_client_defaults() {
    use crate::domain::config::settings::AgentSettings;

    let config = agent_model_config();
    let reasoning = json!({ "reasoning_effort": "high", "prompt_mode": "reasoning" });
    config.settings.harness.write().agents.insert(
        "PenCare".to_string(),
        AgentSettings {
            model: Some("mock:other".to_string()),
            reasoning: Some(reasoning.clone()),
            temperature: Some(0.2),
            top_p: Some(0.8),
            ..Default::default()
        },
    );
    config
        .settings
        .harness
        .write()
        .agents
        .insert("PenSpecs".to_string(), AgentSettings::default());

    crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "PenCare");
    let model = resolve_subagent_model(&config).unwrap();
    assert_eq!(model.id(), "mock:other");
    assert_eq!(model.reasoning(), Some(&reasoning));
    let data = build_subagent_completion_data(&config, &[], &[]);
    assert_eq!(data.temperature, Some(0.2));
    assert_eq!(data.top_p, Some(0.8));

    crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "PenSpecs");
    let inherited = resolve_subagent_model(&config).unwrap();
    assert_eq!(inherited.id(), "mock:base");
    assert_eq!(inherited.reasoning(), Some(&json!("low")));
    let data = build_subagent_completion_data(&config, &[], &[]);
    assert_eq!(data.temperature, None);
    assert_eq!(data.top_p, None);
}

#[test]
fn empty_agent_reasoning_uses_the_client_model_default() {
    use crate::domain::config::WorkingMode;
    use crate::domain::config::providers::{ModelData, ProviderEntry};
    use crate::domain::config::settings::AgentSettings;

    let config = AppContext::default();
    config.conversation.write().client_runtime =
        std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
    let mut listed = ModelData::new("base");
    listed.reasoning = Some(json!("low"));
    config.settings.providers.write().clients = vec![ProviderEntry::new("mock", vec![listed])];
    {
        let mut conversation = config.conversation.write();
        conversation.working_mode = WorkingMode::Dev;
        conversation.code_model = Some("mock:base".to_string());
        conversation.model = Model::new("mock", "base");
        // A live conversation override must not become the agent's default.
        conversation.model.data_mut().reasoning = Some(json!("high"));
    }
    for model_id in [None, Some("mock:base".to_string())] {
        config.settings.harness.write().agents.insert(
            "PenSpecs".to_string(),
            AgentSettings {
                model: model_id,
                ..Default::default()
            },
        );
        crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "PenSpecs");
        let model = resolve_subagent_model(&config).unwrap();
        assert_eq!(model.id(), "mock:base");
        assert_eq!(model.reasoning(), Some(&json!("low")));
    }
}

#[test]
fn subagent_pilot_guard_restores_current_turn_and_next_turn_reloads() {
    use crate::domain::config::settings::AgentSettings;
    use crate::infra::harness::runtime::dev_state::{dev_state, dev_state_mut};

    let config = agent_model_config();
    config.settings.harness.write().agents.insert(
        "PenCare".to_string(),
        AgentSettings {
            model: Some("mock:base".to_string()),
            reasoning: Some(json!("high")),
            temperature: Some(0.1),
            top_p: Some(0.9),
            ..Default::default()
        },
    );
    config.settings.harness.write().agents.insert(
        "PenDev".to_string(),
        AgentSettings {
            model: Some("mock:other".to_string()),
            reasoning: Some(json!("medium")),
            temperature: Some(0.7),
            top_p: Some(0.2),
            ..Default::default()
        },
    );
    crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "PenCare");
    {
        let guard = SubagentPilotGuard::new(&config, "PenDev");
        assert_eq!(
            resolve_subagent_model(&config).unwrap().reasoning(),
            Some(&json!("medium"))
        );
        // A reload during the child turn must not change the parent turn being restored.
        config.settings.harness.write().agents.insert(
            "PenCare".to_string(),
            AgentSettings {
                model: Some("mock:other".to_string()),
                reasoning: Some(json!("low")),
                temperature: Some(0.2),
                top_p: Some(0.3),
                ..Default::default()
            },
        );
        drop(guard);
    }
    {
        let conversation = config.conversation.read();
        let state = dev_state(&conversation);
        assert_eq!(state.pilot.as_deref(), Some("PenCare"));
        assert_eq!(state.pilot_model.as_deref(), Some("mock:base"));
        assert_eq!(state.pilot_reasoning, Some(json!("high")));
        assert_eq!(state.pilot_temperature, Some(0.1));
        assert_eq!(state.pilot_top_p, Some(0.9));
    }

    // The next complete parent turn loads the reloaded file.
    crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "PenCare");
    let next_turn = resolve_subagent_model(&config).unwrap();
    assert_eq!(next_turn.id(), "mock:other");
    assert_eq!(next_turn.reasoning(), Some(&json!("low")));
    let data = build_subagent_completion_data(&config, &[], &[]);
    assert_eq!(data.temperature, Some(0.2));
    assert_eq!(data.top_p, Some(0.3));

    dev_state_mut(&mut config.conversation.write()).clear_pilot();
    {
        let _guard = SubagentPilotGuard::new(&config, "PenDev");
    }
    let conversation = config.conversation.read();
    let state = dev_state(&conversation);
    assert_eq!(state.pilot, None);
    assert_eq!(state.pilot_model, None);
    assert_eq!(state.pilot_reasoning, None);
    assert_eq!(state.pilot_temperature, None);
    assert_eq!(state.pilot_top_p, None);
}

#[test]
fn build_subagent_completion_data_masks_old_tool_outputs_in_copy_only() {
    use crate::domain::client::{MessageContentToolCalls, ToolCall, ToolResult};
    use crate::domain::config::settings::DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST;
    assert_eq!(DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST, 0);

    let turns = 8;
    let mut messages: Vec<Message> = Vec::new();
    for i in 0..turns {
        messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text(format!("question {i}")),
        ));
        let output = serde_json::Value::String(format!("output of turn {i} {}", "x".repeat(120)));
        let call = ToolCall::new(format!("tool_{i}"), serde_json::json!({}), None);
        let tool_calls =
            MessageContentToolCalls::new(vec![ToolResult::new(call, output)], String::new());
        messages.push(Message::new(
            MessageRole::Tool,
            MessageContent::ToolCalls(tool_calls),
        ));
    }
    let source_before = messages.clone();

    let config = AppContext::default();
    config.settings.tools.write().tool_output_mask_keep_last = 6;
    let data = build_subagent_completion_data(&config, &messages, &[]);

    let tool_messages: Vec<&Message> = data
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .collect();
    assert_eq!(tool_messages.len(), turns);
    let masked_count = turns - 6;
    for (i, m) in tool_messages.iter().enumerate() {
        let MessageContent::ToolCalls(tc) = &m.content else {
            panic!("expected ToolCalls content");
        };
        let output = tc.tool_results[0].output.as_str().unwrap();
        if i < masked_count {
            assert!(
                output.starts_with("[MASKED: output of "),
                "old turn {i} must be masked, got: {output}"
            );
        } else {
            assert_eq!(
                output,
                format!("output of turn {i} {}", "x".repeat(120)),
                "recent turn {i} must keep its real output"
            );
        }
    }
    assert_eq!(
        serde_json::to_string(&messages).unwrap(),
        serde_json::to_string(&source_before).unwrap(),
        "source Vec must be unchanged"
    );
}

#[test]
fn build_subagent_completion_data_respects_per_agent_keep_last_turns() {
    use crate::domain::client::{MessageContentToolCalls, ToolCall, ToolResult};
    use crate::domain::config::settings::AgentSettings;

    let mut messages: Vec<Message> = Vec::new();
    for i in 0..8 {
        messages.push(Message::new(
            MessageRole::User,
            MessageContent::Text(format!("q {i}")),
        ));
        let output = serde_json::Value::String(format!("out {i} {}", "x".repeat(120)));
        let call = ToolCall::new(format!("t_{i}"), serde_json::json!({}), None);
        messages.push(Message::new(
            MessageRole::Tool,
            MessageContent::ToolCalls(MessageContentToolCalls::new(
                vec![ToolResult::new(call, output)],
                String::new(),
            )),
        ));
    }

    let config = AppContext::default();
    config.settings.tools.write().tool_output_mask_keep_last = 2;
    {
        let mut harness = config.settings.harness.write();
        harness.keep_last_turns = Some(0);
        harness.agents.insert(
            "PenDev".to_string(),
            AgentSettings {
                keep_last_turns: Some(6),
                ..Default::default()
            },
        );
    }

    // Harness-level 0 disables masking for roles without an override.
    crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "PenTrace");
    let trace_data = build_subagent_completion_data(&config, &messages, &[]);
    let trace_masked = trace_data
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .filter(|m| match &m.content {
            MessageContent::ToolCalls(tc) => tc.tool_results[0]
                .output
                .as_str()
                .is_some_and(|s| s.starts_with("[MASKED: output of ")),
            _ => false,
        })
        .count();
    assert_eq!(
        trace_masked, 0,
        "harness keep_last_turns=0 disables masking"
    );

    // Per-agent override takes precedence over harness-level setting.
    crate::infra::harness::runtime::pilot::set_dev_pilot(&config, "PenDev");
    let dev_data = build_subagent_completion_data(&config, &messages, &[]);
    let dev_masked = dev_data
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .filter(|m| match &m.content {
            MessageContent::ToolCalls(tc) => tc.tool_results[0]
                .output
                .as_str()
                .is_some_and(|s| s.starts_with("[MASKED: output of ")),
            _ => false,
        })
        .count();
    assert_eq!(
        dev_masked, 2,
        "agent keep_last_turns=6 masks oldest 2 turns"
    );
}

#[derive(Debug)]
struct FixedSummaryClient {
    model: Model,
    reply: &'static str,
}

#[async_trait::async_trait]
impl Client for FixedSummaryClient {
    fn model(&self) -> &Model {
        &self.model
    }
    async fn chat_completions(
        &self,
        _data: ChatCompletionsData,
    ) -> Result<crate::domain::client::ChatCompletionsOutput> {
        Ok(crate::domain::client::ChatCompletionsOutput::new(
            self.reply,
        ))
    }
    async fn chat_completions_streaming(
        &self,
        _handler: &mut dyn StreamSink,
        _data: ChatCompletionsData,
    ) -> Result<()> {
        bail!("streaming unused")
    }
}

#[derive(Debug)]
struct FixedSummaryRuntime {
    reply: &'static str,
}

impl crate::domain::client::ClientRuntime for FixedSummaryRuntime {
    fn list_models(
        &self,
        _config: &crate::domain::config::settings::ProviderSettings,
    ) -> Vec<Model> {
        vec![]
    }
    fn retrieve_model(
        &self,
        _config: &crate::domain::config::settings::ProviderSettings,
        id: &str,
    ) -> Result<Model> {
        let (c, m) = id.split_once(':').unwrap_or(("openai", id));
        Ok(Model::new(c, m))
    }
    fn check_clients(
        &self,
        _config: &crate::domain::config::settings::ProviderSettings,
    ) -> Result<()> {
        Ok(())
    }
    fn init_client(
        &self,
        _settings: &crate::domain::config::settings::Shared<
            crate::domain::config::settings::ProviderSettings,
        >,
        model: Model,
    ) -> Result<Box<dyn Client>> {
        Ok(Box::new(FixedSummaryClient {
            model,
            reply: self.reply,
        }))
    }
    fn is_debug(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn code_agent_compression_respects_per_agent_threshold() {
    use crate::domain::config::providers::{ModelData, ProviderEntry};
    use crate::domain::config::settings::AgentSettings;
    use crate::domain::session::state::Session;
    use crate::infra::chat::Conversation;
    use std::sync::Arc;

    let config = AppContext::new(Conversation::default().with_client_runtime(Arc::new(
        FixedSummaryRuntime {
            reply: "- DONE: ok",
        },
    )));
    config.settings.providers.write().clients =
        vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    {
        let mut conversation = config.conversation.write();
        conversation.working_mode = crate::domain::config::WorkingMode::Dev;
        conversation.code_model = Some("openai:gpt-4o".to_string());
    }
    config.settings.sessions.write().compress_threshold = 1;
    config.settings.sessions.write().compress_keep_last = 1;
    config.settings.harness.write().agents.insert(
        "PenDev".to_string(),
        AgentSettings {
            compress_threshold: Some(0),
            ..Default::default()
        },
    );

    let model = config.retrieve_model("openai:gpt-4o").unwrap();
    let make_session = || {
        let mut s = Session::default();
        s.push_message(Message::new(
            MessageRole::System,
            MessageContent::Text("sys".into()),
        ));
        s.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("task 1".into()),
        ));
        s.push_message(Message::new(
            MessageRole::Assistant,
            MessageContent::Text("reply 1 ".repeat(60)),
        ));
        s.push_message(Message::new(
            MessageRole::User,
            MessageContent::Text("task 2".into()),
        ));
        s.push_message(Message::new(
            MessageRole::Assistant,
            MessageContent::Text("reply 2 ".repeat(60)),
        ));
        s
    };

    // `dev` has compress_threshold: 0 -> never compresses despite global threshold 1.
    let mut dev_session = make_session();
    assert!(
        compress_code_session(&config, "PenDev", &mut dev_session, &model, false, None)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(dev_session.compressed_up_to, 0);

    // `planner` has no override -> inherits global threshold 1 and compresses.
    let mut planner_session = make_session();
    let report = compress_code_session(
        &config,
        "PenPlan",
        &mut planner_session,
        &model,
        false,
        None,
    )
    .await
    .unwrap()
    .expect("planner should compress");
    assert!(report.applied, "{report:?}");
    assert!(report.after < report.before, "{report:?}");
    assert!(planner_session.compressed_up_to > 0);
    assert!(planner_session.has_compressed_messages());

    // When the summary fails to shrink the context, commit is skipped and cooldown is set.
    let bloated_config = AppContext::new(Conversation::default().with_client_runtime(Arc::new(
        FixedSummaryRuntime {
            reply: Box::leak("word ".repeat(2_000).into_boxed_str()),
        },
    )));
    bloated_config.settings.providers.write().clients =
        vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    bloated_config.settings.sessions.write().compress_threshold = 1;
    bloated_config.settings.sessions.write().compress_keep_last = 1;
    let mut bloated_session = make_session();
    let skipped = compress_code_session(
        &bloated_config,
        "PenPlan",
        &mut bloated_session,
        &model,
        false,
        None,
    )
    .await
    .unwrap()
    .expect("expected skipped report when summary does not shrink");
    assert!(!skipped.applied, "{skipped:?}");
    assert_eq!(skipped.skip_reason, Some("did_not_shrink"));
    assert_eq!(bloated_session.compressed_up_to, 0);
    assert!(bloated_session.next_compress_threshold.is_some());
}

#[tokio::test]
async fn interrupted_post_turn_compression_still_persists_subagent_session() {
    use crate::base::create_abort_signal;
    use crate::domain::config::providers::{ModelData, ProviderEntry};
    use crate::domain::session::state::Session;

    let config = AppContext::default();
    config.conversation.write().client_runtime =
        std::sync::Arc::new(crate::infra::client::InfraClientRuntime);
    config.settings.providers.write().clients =
        vec![ProviderEntry::new("openai", vec![ModelData::new("gpt-4o")])];
    {
        let mut conversation = config.conversation.write();
        conversation.working_mode = crate::domain::config::WorkingMode::Dev;
        conversation.code_model = Some("openai:gpt-4o".to_string());
    }

    let dir = std::env::temp_dir().join(format!(
        "penpen-subagent-abort-{}-{}",
        std::process::id(),
        crate::base::timestamp()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    let mut session = Session::default();
    session.push_message(Message::new(
        MessageRole::System,
        MessageContent::Text("sys".into()),
    ));
    session.push_message(Message::new(
        MessageRole::User,
        MessageContent::Text("do task".into()),
    ));

    let signal = create_abort_signal();
    signal.set_ctrlc();

    let err = finish_subagent_session(
        &config,
        SubagentFinishCtx {
            role: "PenDev",
            session_name: "dev-T-1",
            persistent: true,
            harness_dir: Some(&dir),
            phase_name: Some("build"),
        },
        session,
        Ok(("finished answer".into(), 10, 0, 5, 0.0, vec![])),
        Some(signal),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("interrupted"), "{err:#}");

    let saved_mem = {
        let cfg = config.conversation.read();
        dev_state(&cfg).subagent_sessions.get("dev-T-1").cloned()
    }
    .expect("session must still be persisted in memory on post-turn compression abort");
    let texts: Vec<String> = saved_mem
        .messages()
        .iter()
        .map(|m| m.content.to_text())
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("finished answer")),
        "{texts:?}"
    );
    assert!(texts.iter().any(|t| t.contains("interrupted")), "{texts:?}");
    assert!(
        crate::infra::harness::runtime::pilot_session::load_subagent_session(
            &dir, "build", "dev-T-1"
        )
        .is_some()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dispatch_backlogger_is_scoped_to_current_deliverable_for_lead_only() {
    use crate::infra::harness::board::backlog::{Deliverable, add_deliverable};
    use crate::infra::harness::board::run;

    let root = std::env::temp_dir().join(format!(
        "penpen-lead-bl-scope-{}-{}",
        std::process::id(),
        crate::base::timestamp()
    ));
    let bb = root.join(".penpen/harness");
    std::fs::create_dir_all(&bb).unwrap();
    let d1 = add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &bb,
        Deliverable {
            title: "D1".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let d2 = add_deliverable(
        &crate::infra::harness::runtime::actor::capture(),
        &bb,
        Deliverable {
            title: "D2".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        },
    )
    .unwrap();
    run::start_deliverable(&bb, &d1, "base").unwrap();

    let _guard = crate::infra::harness::test_support::CWD_TEST_LOCK
        .lock()
        .unwrap();
    let cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();

    let args_d2 = json!({"deliverable": d2, "question": "split task"});
    let err =
        build_delegate_user_message_for_role("dispatch_penscribe", &args_d2, Some("PenBuild"))
            .unwrap_err()
            .to_string();
    assert!(err.contains(&d1) && err.contains(&d2), "{err}");

    // `_lead` CAN dispatch for the active deliverable D-1, and `_planner` CAN dispatch for D-2.
    assert!(
        build_delegate_user_message_for_role(
            "dispatch_penscribe",
            &json!({"deliverable": d1, "question": "refine"}),
            Some("PenBuild"),
        )
        .is_ok()
    );
    assert!(
        build_delegate_user_message_for_role("dispatch_penscribe", &args_d2, Some("PenPlan"))
            .is_ok()
    );

    let _ = std::env::set_current_dir(cwd);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn is_transient_llm_error_retries_mid_stream_interruptions() {
    use crate::domain::client::StreamInterruptedError;

    let wrapped = anyhow::Error::new(StreamInterruptedError(
        "Mistral failed in the middle of the answer".into(),
    ))
    .context("Sub-agent chat-completions streaming call failed");
    assert!(super::stream::is_transient_llm_error(&wrapped));

    let openai = anyhow::Error::new(StreamInterruptedError(
        "OpenAI stopped in the middle of its reply".into(),
    ));
    assert!(super::stream::is_transient_llm_error(&openai));

    assert!(super::stream::is_transient_llm_error(&anyhow::anyhow!(
        "status: 503 Service Unavailable"
    )));
    assert!(!super::stream::is_transient_llm_error(&anyhow::anyhow!(
        "status: 400 Bad Request"
    )));
    assert!(!super::stream::is_transient_llm_error(&anyhow::anyhow!(
        "unexpected schema mismatch"
    )));
}

#[test]
fn is_transient_llm_error_retries_transient_io_errors() {
    for kind in [
        std::io::ErrorKind::ConnectionReset,
        std::io::ErrorKind::ConnectionAborted,
        std::io::ErrorKind::BrokenPipe,
        std::io::ErrorKind::UnexpectedEof,
        std::io::ErrorKind::TimedOut,
    ] {
        let err = anyhow::Error::new(std::io::Error::new(kind, "boom"))
            .context("Sub-agent chat-completions streaming call failed");
        assert!(
            super::stream::is_transient_llm_error(&err),
            "expected {kind:?} to be transient"
        );
    }

    let non_transient = anyhow::Error::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "bad payload",
    ))
    .context("Sub-agent chat-completions streaming call failed");
    assert!(!super::stream::is_transient_llm_error(&non_transient));
}

#[tokio::test]
async fn is_transient_llm_error_matches_truncated_reqwest_body_stream() {
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = socket.read(&mut buf).await;
        let _ = socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
            .await;
        let _ = socket.shutdown().await;
    });

    let url = format!("http://{addr}/stream");
    let response = reqwest::get(&url).await.unwrap();
    let mut stream = response.bytes_stream();
    let mut stream_err = None;
    while let Some(item) = stream.next().await {
        if let Err(err) = item {
            stream_err = Some(err);
            break;
        }
    }
    server.await.unwrap();

    let err = anyhow::Error::new(stream_err.expect("expected body stream error"))
        .context("Sub-agent chat-completions streaming call failed");
    assert!(
        super::stream::is_transient_llm_error(&err),
        "expected reqwest truncated body error to be transient: {err:#}"
    );
}
