//! A session of ACP: a conversation of CHAT of its own, in the folder the client gave.
use super::connection::{Connection, Failure, INTERNAL_ERROR};
use super::prompt;
use super::updates::Updates;
use crate::base::{AbortSignal, new_uuid_v4};
use crate::domain::config::WorkingMode;
use crate::infra::chat::{AppContext, Conversation, ConversationPorts, NativeTools, run_turn};
use crate::infra::client::{InfraClientRuntime, list_models};
use crate::infra::storage::InfraConfigStore;
use crate::infra::storage::activity::ChatActivityLog;
use crate::infra::storage::agents::{InfraAgentStore, agent_description, list_agents};
use crate::infra::storage::session::InfraSessionStore;
use crate::infra::storage::tools::InfraToolStore;
use crate::infra::sys::attachments::InfraAttachmentLoader;

use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde_json::{Value, json};

use std::path::PathBuf;
use std::sync::Arc;

const NO_AGENT: &str = "none";
/// For the model alone. Editors only send the paths of the files you share.
const DEFAULT_TOOLS: &str = "read";

#[derive(Default)]
struct RunState {
    signal: Option<AbortSignal>,
    closed: bool,
}

pub struct Session {
    pub id: String,
    context: AppContext,
    updates: Arc<Updates>,
    /// Of the turn that runs, plus whether the session was closed.
    running: Mutex<RunState>,
}

impl Session {
    pub fn new(
        connection: Arc<Connection>,
        native_tools: Arc<dyn NativeTools>,
        root: PathBuf,
    ) -> Result<Self> {
        // Read again for each session, so a new chat has the changes of the configuration.
        let mut conversation = Conversation::init(
            WorkingMode::Repl,
            false,
            ConversationPorts {
                client_runtime: Arc::new(InfraClientRuntime),
                agent_store: Arc::new(InfraAgentStore),
                session_store: Arc::new(InfraSessionStore),
                config_store: Arc::new(InfraConfigStore),
                tool_store: Arc::new(InfraToolStore),
                tool_runtime: Arc::new(crate::infra::tools::InfraToolRuntime),
                system_env: Arc::new(crate::infra::sys::InfraSystemEnv),
            },
        )
        .context("PenPen is not set up: run `penpen` once in a terminal")?;
        conversation.workdir = Some(root.clone());
        conversation
            .use_tools
            .get_or_insert_with(|| DEFAULT_TOOLS.into());
        conversation.start_unsaved_session();
        let agent = conversation.settings.start.read().agent.clone();
        if let Some(name) = agent {
            let role = conversation
                .agent_loader()
                .load(&name)
                .with_context(|| format!("Invalid `start.agent`: '{name}'"))?;
            conversation
                .use_agent_obj(role)
                .with_context(|| format!("Invalid `start.agent`: '{name}'"))?;
        }

        let id = new_uuid_v4();
        let updates = Arc::new(Updates::new(connection, id.clone(), root));
        let context = AppContext::new(conversation)
            .with_native_tools(native_tools)
            .with_editor(updates.clone())
            .with_activity_log(Arc::new(ChatActivityLog::new(id.clone())))
            .with_attachment_loader(Arc::new(InfraAttachmentLoader));
        Ok(Self {
            id,
            context,
            updates,
            running: Default::default(),
        })
    }

    pub fn options(&self) -> Value {
        let conversation = self.context.conversation.read();
        let model = conversation.current_model().id();
        let listed = list_models(&self.context.settings.providers.read());
        let mut models: Vec<String> = listed
            .iter()
            .filter(|v| v.is_active())
            .map(|v| v.id())
            .collect();
        if !models.contains(&model) {
            models.insert(0, model.clone());
        }
        let models: Vec<Value> = models
            .iter()
            .map(|v| json!({"value": v, "name": v}))
            .collect();
        let mut agents = vec![json!({"value": NO_AGENT, "name": "No agent"})];
        agents.extend(list_agents().into_iter().filter(|v| v != NO_AGENT).map(
            |name| json!({"value": name, "name": name, "description": agent_description(&name)}),
        ));
        json!([
            {
                "id": "agent",
                "name": "Agent",
                "category": "mode",
                "type": "select",
                "currentValue": conversation.agent_name().unwrap_or(NO_AGENT),
                "options": agents,
            },
            {
                "id": "model",
                "name": "Model",
                "category": "model",
                "type": "select",
                "currentValue": model,
                "options": models,
            },
        ])
    }

    pub fn set_option(&self, id: &str, value: &str) -> Result<(), Failure> {
        if self.is_running() {
            return Err(Failure::params("Wait for the turn to end, or cancel it"));
        }
        let options = self.options();
        let option = options
            .as_array()
            .into_iter()
            .flatten()
            .find(|v| v["id"] == id);
        let option = option.ok_or_else(|| Failure::params(format!("Unknown option `{id}`")))?;
        let mut values = option["options"].as_array().into_iter().flatten();
        if !values.any(|v| v["value"] == value) {
            return Err(Failure::params(format!(
                "`{value}` is not a value of `{id}`"
            )));
        }
        if option["currentValue"] == value {
            return Ok(());
        }
        match id {
            "model" => {
                let (mode, has_session, session_name, agent_name) = {
                    let conversation = self.context.conversation.read();
                    (
                        conversation.working_mode,
                        conversation.session.is_some(),
                        conversation
                            .session
                            .as_ref()
                            .and_then(|s| s.name().map(str::to_string)),
                        conversation.agent_name().map(str::to_string),
                    )
                };
                let model = self.context.retrieve_model(value)?;
                let mut conversation = self.context.conversation.write();
                if self.is_running() {
                    return Err(Failure::params("Wait for the turn to end, or cancel it"));
                }
                if conversation.working_mode != mode
                    || conversation.session.is_some() != has_session
                    || conversation.session.as_ref().and_then(|s| s.name())
                        != session_name.as_deref()
                    || conversation.agent_name() != agent_name.as_deref()
                {
                    return Err(Failure::params(
                        "Conversation changed while setting model; please retry",
                    ));
                }
                conversation.apply_model(value, model);
            }
            _ => {
                const MAX_ATTEMPTS: usize = 3;
                let mut applied = false;
                for _ in 0..MAX_ATTEMPTS {
                    let (loader, current_model, has_session, session_name, agent_name) = {
                        let conversation = self.context.conversation.read();
                        if conversation.session.as_ref().is_some_and(|v| !v.is_empty()) {
                            return Err(Failure::params(
                                "The agent of a conversation cannot change: start a new chat",
                            ));
                        }
                        (
                            conversation.agent_loader(),
                            conversation.current_model(),
                            conversation.session.is_some(),
                            conversation
                                .session
                                .as_ref()
                                .and_then(|s| s.name().map(str::to_string)),
                            conversation.agent_name().map(str::to_string),
                        )
                    };
                    let current_model_id = current_model.id();
                    let loaded = match value {
                        NO_AGENT => Ok(None),
                        name => loader.load(name).map(Some),
                    };
                    let refreshed_model = match &loaded {
                        Ok(_) => Some(self.context.retrieve_model(&current_model_id)),
                        Err(_) => None,
                    };
                    let mut conversation = self.context.conversation.write();
                    if self.is_running() {
                        return Err(Failure::params("Wait for the turn to end, or cancel it"));
                    }
                    if conversation.session.as_ref().is_some_and(|v| !v.is_empty()) {
                        return Err(Failure::params(
                            "The agent of a conversation cannot change: start a new chat",
                        ));
                    }
                    let agent = loaded?;
                    if (agent.is_some() && !loader.is_fresh(&conversation))
                        || conversation.current_model() != current_model
                        || conversation.session.is_some() != has_session
                        || conversation.session.as_ref().and_then(|s| s.name())
                            != session_name.as_deref()
                        || conversation.agent_name() != agent_name.as_deref()
                    {
                        continue;
                    }
                    let Some(refreshed_model) = refreshed_model else {
                        continue;
                    };
                    let refreshed_model = refreshed_model?;
                    conversation.session = None;
                    conversation.apply_model(&current_model_id, refreshed_model);
                    conversation.start_unsaved_session();
                    if let Some(agent) = agent {
                        conversation.use_agent_obj(agent)?;
                    }
                    conversation.tool_registry.write().active_toolkits.clear();
                    applied = true;
                    break;
                }
                if !applied {
                    return Err(Failure::params(
                        "Conversation changed while switching agent; please retry",
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        self.running.lock().signal.is_some()
    }

    /// Marks the turn as running at once, so a cancel that follows finds it.
    pub fn begin(&self) -> Result<AbortSignal, Failure> {
        let mut running = self.running.lock();
        if running.closed {
            return Err(Failure::params("This session is closed"));
        }
        if running.signal.is_some() {
            return Err(Failure::params(
                "A turn is running in this session: cancel it first",
            ));
        }
        let signal = crate::base::create_abort_signal();
        running.signal = Some(signal.clone());
        Ok(signal)
    }

    pub fn cancel(&self) {
        if let Some(signal) = &self.running.lock().signal {
            signal.set_ctrlc();
        }
    }

    pub fn finish(&self) -> Option<PathBuf> {
        self.updates.end_turn();
        let should_finalize = {
            let mut running = self.running.lock();
            running.signal = None;
            running.closed
        };
        should_finalize
            .then(|| self.context.take_activity_log_dir_if_enabled())
            .flatten()
    }

    /// Marks the session closed and cancels any running turn. Returns the session log
    /// directory to summarize right away when idle, or `None` if a running turn's `finish()`
    /// will return it after stopping.
    pub fn close(&self) -> Option<PathBuf> {
        let is_running = {
            let mut running = self.running.lock();
            running.closed = true;
            if let Some(signal) = &running.signal {
                signal.set_ctrlc();
                true
            } else {
                false
            }
        };
        (!is_running)
            .then(|| self.context.take_activity_log_dir_if_enabled())
            .flatten()
    }

    /// Used on shutdown timeout: marks the session closed, cancels any running turn, and
    /// unconditionally takes and seals its log directory so a hung turn still gets summarized.
    pub fn force_finalize(&self) -> Option<PathBuf> {
        let mut running = self.running.lock();
        running.closed = true;
        if let Some(signal) = &running.signal {
            signal.set_ctrlc();
        }
        drop(running);
        self.context.take_activity_log_dir_if_enabled()
    }

    pub async fn prompt(&self, blocks: &[Value], signal: AbortSignal) -> Result<Value, Failure> {
        let input = prompt::read(&self.context, blocks).await?;
        self.updates.start_turn();
        self.context.conversation.write().end_turn();
        let rounds = || {
            let conversation = self.context.conversation.read();
            conversation.session.as_ref().map(|v| v.session_rounds())
        };
        let before = rounds();
        let ret = run_turn(&self.context, signal.clone(), input.clone()).await;
        let reason = if signal.aborted() {
            // Unless its tools ran, and it was kept with them.
            if rounds() == before {
                let answer = self.updates.answer();
                self.context
                    .conversation
                    .write()
                    .keep_cancelled_turn(input.data(), &answer)?;
            }
            "cancelled"
        } else if let Err(err) = ret {
            return Err(Failure::new(INTERNAL_ERROR, format!("{err:#}")));
        } else if self.updates.is_cut() {
            "max_tokens"
        } else {
            "end_turn"
        };
        self.show_usage();
        Ok(json!({"stopReason": reason}))
    }

    fn show_usage(&self) {
        let usage = {
            let conversation = self.context.conversation.read();
            let Some(session) = &conversation.session else {
                return;
            };
            let context = session.context_size();
            let Some(size) = context.max else { return };
            let mut usage = json!({
                "sessionUpdate": "usage_update",
                "used": context.tokens,
                "size": size,
            });
            if let Some(cost) = session.total_cost() {
                usage["cost"] = json!({"amount": cost, "currency": "USD"});
            }
            usage
        };
        self.updates.update(usage);
    }
}
