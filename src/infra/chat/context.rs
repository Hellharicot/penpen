//! Settings plus the live conversation, for code that coordinates several parts.
//! Take a narrower handle when one part is enough.
use crate::base::AbortSignal;
use crate::domain::client::{Client, FunctionDeclaration, Model, SseEvent, ToolCall, ToolResult};
use crate::domain::config::settings::{DisplaySettings, Settings, Shared};
use crate::domain::conversation::activity::ActivityLog;
use crate::domain::conversation::attachments::AttachmentLoader;
use crate::domain::conversation::editor::Editor;
use crate::domain::tools::{ToolRegistry, Toolkit};
use crate::infra::chat::Conversation;

use anyhow::{Context, Result, bail};
use parking_lot::RwLock;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedReceiver;

use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;

enum SessionLoadPlan {
    Existing(Box<ExistingSessionPlan>),
    New(Result<Box<Model>, Box<crate::infra::chat::conversation::BaseModelPlan>>),
}

struct ExistingSessionPlan {
    session_store: Arc<dyn crate::domain::session::store::SessionStore>,
    agent_loader: crate::infra::chat::conversation::AgentLoader,
    runtime: Arc<dyn crate::domain::client::ClientRuntime>,
    name: String,
    session_path: PathBuf,
}

/// Its name, what it is, and its tools.
pub type NativeToolkit = (&'static str, Toolkit, Vec<FunctionDeclaration>);

/// Tools implemented in Rust by a module above `chat`. The entry point plugs an
/// implementation into `AppContext`, so `chat` never names that module.
#[async_trait::async_trait]
pub trait NativeTools: Debug + Send + Sync {
    /// Those that roles and agents can use.
    fn toolkits(&self, settings: &Settings, root: &std::path::Path) -> Vec<NativeToolkit>;

    /// Adds what depends on the settings of now to what the model is told.
    fn describe(
        &self,
        functions: &mut Vec<FunctionDeclaration>,
        settings: &Settings,
        root: &std::path::Path,
    );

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

/// Renders replies in a terminal or UI layer plugged into `AppContext`, so `chat` and
/// `harness` never depend on `render`.
#[async_trait::async_trait]
pub trait ReplyRenderer: Debug + Send + Sync {
    fn print_markdown(&self, settings: &DisplaySettings, text: &str) -> Result<()>;

    async fn render_stream(
        &self,
        rx: UnboundedReceiver<SseEvent>,
        display: &Shared<DisplaySettings>,
        abort_signal: AbortSignal,
    ) -> Result<()>;
}

pub async fn drain_stream(mut rx: UnboundedReceiver<SseEvent>) {
    while let Some(event) = rx.recv().await {
        if matches!(event, SseEvent::Done) {
            break;
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppContext {
    pub settings: Settings,
    pub conversation: Shared<Conversation>,
    pub tool_registry: Shared<ToolRegistry>,
    pub native_tools: Option<Arc<dyn NativeTools>>,
    pub renderer: Option<Arc<dyn ReplyRenderer>>,
    /// When PenPen works for an editor instead of a terminal.
    pub editor: Option<Arc<dyn Editor>>,
    /// Optional activity log target (used by ACP and the CLI/TUI runtime).
    pub activity_log: Option<Arc<dyn ActivityLog>>,
    /// Optional loader for files, directories, URLs, commands, and loader protocols.
    pub attachment_loader: Option<Arc<dyn AttachmentLoader>>,
}

impl AppContext {
    pub fn new(conversation: Conversation) -> Self {
        Self {
            settings: conversation.settings.clone(),
            tool_registry: conversation.tool_registry.clone(),
            native_tools: None,
            renderer: None,
            editor: None,
            activity_log: None,
            attachment_loader: None,
            conversation: Arc::new(RwLock::new(conversation)),
        }
    }

    pub fn with_renderer(mut self, renderer: Arc<dyn ReplyRenderer>) -> Self {
        self.renderer = Some(renderer);
        self
    }

    pub fn print_markdown(&self, text: &str) -> Result<()> {
        match &self.renderer {
            Some(renderer) => renderer.print_markdown(&self.settings.display.read(), text),
            None => {
                crate::domain::ui_port::show!("{text}");
                Ok(())
            }
        }
    }

    pub async fn render_stream(
        &self,
        rx: UnboundedReceiver<SseEvent>,
        abort_signal: AbortSignal,
    ) -> Result<()> {
        match &self.renderer {
            Some(renderer) => {
                renderer
                    .render_stream(rx, &self.settings.display, abort_signal)
                    .await
            }
            None => {
                drain_stream(rx).await;
                Ok(())
            }
        }
    }

    pub fn with_editor(mut self, editor: Arc<dyn Editor>) -> Self {
        self.editor = Some(editor);
        self
    }

    pub fn init_client(&self, model: Model) -> Result<Box<dyn Client>> {
        let runtime = self.conversation.read().client_runtime.clone();
        runtime.init_client(&self.settings.providers, model)
    }

    pub fn retrieve_model(&self, id: &str) -> Result<Model> {
        let runtime = self.conversation.read().client_runtime.clone();
        runtime.retrieve_model(&self.settings.providers.read(), id)
    }

    /// Resolves `model_id` without holding the conversation lock, then applies it
    /// only if the conversation mode, session, and agent have not changed.
    pub fn set_model(&self, model_id: &str) -> Result<()> {
        let (runtime, mode, has_session, session_name, agent_name) = {
            let conv = self.conversation.read();
            (
                conv.client_runtime.clone(),
                conv.working_mode,
                conv.session.is_some(),
                conv.session
                    .as_ref()
                    .and_then(|s| s.name().map(str::to_string)),
                conv.agent_name().map(str::to_string),
            )
        };
        let model = runtime.retrieve_model(&self.settings.providers.read(), model_id)?;
        let mut conv = self.conversation.write();
        if conv.working_mode != mode
            || conv.session.is_some() != has_session
            || conv.session.as_ref().and_then(|s| s.name()) != session_name.as_deref()
            || conv.agent_name() != agent_name.as_deref()
        {
            bail!("Conversation changed while setting model `{model_id}`; please retry");
        }
        conv.apply_model(model_id, model);
        Ok(())
    }

    /// Prompts to confirm and creates/edits a named agent without holding the conversation lock.
    pub fn new_agent(&self, name: &str) -> Result<()> {
        let editor = self.conversation.read().new_agent_editor(name)?;
        if crate::domain::ui_port::confirm("Create a new agent?", true) != Some(true) {
            bail!("No agent");
        }
        editor.run()
    }

    /// Edits the current agent outside the conversation lock, then reloads it with retries.
    pub fn edit_agent(&self) -> Result<()> {
        let editor = self.conversation.read().agent_editor()?;
        editor.run()?;
        const MAX_ATTEMPTS: usize = 3;
        for _ in 0..MAX_ATTEMPTS {
            let loader = self.conversation.read().agent_loader();
            let loaded = loader.load(editor.name());
            let mut conv = self.conversation.write();
            if conv.session.as_ref().is_some_and(|s| !s.is_empty()) {
                bail!("The session has messages: its agent can no longer change");
            }
            if conv.agent_name() != Some(editor.name()) {
                bail!(
                    "Conversation changed while editing agent `{}`; please retry",
                    editor.name()
                );
            }
            let agent = loaded?;
            if loader.is_fresh(&conv) {
                return conv.use_agent_obj(agent);
            }
        }
        bail!(
            "Conversation changed while reloading agent `{}`; please retry",
            editor.name()
        )
    }

    /// Switches working mode without holding the conversation lock during base-model lookup.
    pub fn set_working_mode(&self, mode: crate::domain::config::WorkingMode) -> Result<()> {
        let pending = self.conversation.write().begin_working_mode(mode)?;
        let Some(plan) = pending else {
            return Ok(());
        };
        let model = plan
            .runtime
            .retrieve_model(&self.settings.providers.read(), &plan.id)?;
        let mut conv = self.conversation.write();
        if conv.working_mode == mode
            && conv.role_like_mut().is_none()
            && conv.base_model_id() == plan.id
            && conv.model == plan.fallback
        {
            conv.apply_model(&plan.id, model);
        }
        Ok(())
    }

    /// Ensures an active unnamed session exists in CHAT/REPL mode without calling
    /// `ClientRuntime::retrieve_model` while holding any conversation lock.
    fn ensure_session_unlocked(&self) {
        const MAX_ATTEMPTS: usize = 3;
        for _ in 0..MAX_ATTEMPTS {
            let Some(plan) = self.missing_session_plan() else {
                return;
            };
            let (expected_id, model, cacheable) = self.resolve_base_model_plan(plan);
            let mut conv = self.conversation.write();
            if conv.session.is_some() || conv.working_mode.is_dev() {
                return;
            }
            if let Some(ref id) = expected_id
                && conv.base_model_id() != id
            {
                continue;
            }
            if cacheable {
                *conv.base_model_cache.write().unwrap() = Some(model.clone());
            }
            let session = conv.new_session_with_model(None, &model);
            conv.session = Some(session);
            return;
        }
    }

    fn missing_session_plan(
        &self,
    ) -> Option<Result<Model, Box<crate::infra::chat::conversation::BaseModelPlan>>> {
        let conv = self.conversation.read();
        if conv.session.is_some() || conv.working_mode.is_dev() {
            return None;
        }
        Some(conv.base_model_plan())
    }

    fn resolve_base_model_plan(
        &self,
        plan: Result<Model, Box<crate::infra::chat::conversation::BaseModelPlan>>,
    ) -> (Option<String>, Model, bool) {
        match plan {
            Ok(model) => (None, model, false),
            Err(plan) => match plan
                .runtime
                .retrieve_model(&self.settings.providers.read(), &plan.id)
            {
                Ok(model) if model.id() == plan.id => (Some(plan.id), model, true),
                _ => (Some(plan.id), plan.fallback, false),
            },
        }
    }

    /// Switches to or creates a session without holding the conversation lock during
    /// `SessionStore::load_session`, `AgentStore::agent_text`, or `ClientRuntime::retrieve_model`.
    pub fn use_session(&self, session_name: Option<&str>) -> Result<()> {
        if let Some(name) = session_name {
            // First, or a wrong name would leave the current session.
            crate::domain::session::store::check_session_name(name).map_err(anyhow::Error::msg)?;
        }
        let session = match self.plan_session_load(session_name)? {
            SessionLoadPlan::Existing(plan) => {
                let ExistingSessionPlan {
                    session_store,
                    agent_loader,
                    runtime,
                    name,
                    session_path,
                } = *plan;
                let mut resolve_model = |model_id: &str| {
                    runtime.retrieve_model(&self.settings.providers.read(), model_id)
                };
                let mut load_role = |role_name: &str| agent_loader.load(role_name).ok();
                session_store.load_session(
                    &name,
                    &session_path,
                    &mut resolve_model,
                    &mut load_role,
                )?
            }
            SessionLoadPlan::New(base_plan) => {
                let (expected_id, model, cacheable) =
                    self.resolve_base_model_plan(base_plan.map(|m| *m));
                let mut conv = self.conversation.write();
                if let Some(ref id) = expected_id
                    && conv.base_model_id() == id
                    && cacheable
                {
                    *conv.base_model_cache.write().unwrap() = Some(model.clone());
                }
                let session = conv.new_session_with_model(session_name, &model);
                conv.install_session(session);
                return Ok(());
            }
        };
        self.conversation.write().install_session(session);
        Ok(())
    }

    fn plan_session_load(&self, session_name: Option<&str>) -> Result<SessionLoadPlan> {
        let mut conv = self.conversation.write();
        if conv.session.is_some() {
            conv.exit_session()?;
        }
        let Some(name) = session_name else {
            return Ok(SessionLoadPlan::New(conv.base_model_plan().map(Box::new)));
        };
        let session_path = conv.session_file(name);
        if !session_path.exists() {
            return Ok(SessionLoadPlan::New(conv.base_model_plan().map(Box::new)));
        }
        Ok(SessionLoadPlan::Existing(Box::new(ExistingSessionPlan {
            session_store: conv.session_store.clone(),
            agent_loader: conv.agent_loader(),
            runtime: conv.client_runtime.clone(),
            name: name.to_string(),
            session_path,
        })))
    }

    /// Applies `start.agent` without holding the conversation lock during agent loading
    /// or session base-model resolution.
    pub fn apply_start_agent(&self) -> Result<()> {
        const MAX_ATTEMPTS: usize = 3;
        for _ in 0..MAX_ATTEMPTS {
            self.ensure_session_unlocked();
            let Some((loader, name)) = self.start_agent_plan() else {
                return Ok(());
            };
            let loaded = loader
                .load(&name)
                .with_context(|| format!("Invalid `start.agent`: '{name}'"));
            let mut conv = self.conversation.write();
            if conv.working_mode.is_dev() {
                return Ok(());
            }
            let can_apply = conv
                .session
                .as_ref()
                .is_some_and(|s| s.is_empty() && s.role_name().is_none());
            if !can_apply {
                return Ok(());
            }
            let role = loaded?;
            if loader.is_fresh(&conv) {
                return conv
                    .use_agent_obj(role)
                    .with_context(|| format!("Invalid `start.agent`: '{name}'"));
            }
        }
        bail!("Conversation changed while loading `start.agent`; please retry")
    }

    fn start_agent_plan(&self) -> Option<(crate::infra::chat::conversation::AgentLoader, String)> {
        let conv = self.conversation.read();
        if conv.working_mode.is_dev() {
            return None;
        }
        let can_apply = conv
            .session
            .as_ref()
            .is_some_and(|s| s.is_empty() && s.role_name().is_none());
        if !can_apply {
            return None;
        }
        let name = conv.settings.start.read().agent.clone()?;
        Some((conv.agent_loader(), name))
    }

    /// Enters the configured `start.session` and `start.agent` without holding the
    /// conversation lock during session or agent loading.
    pub fn apply_start(&self) -> Result<()> {
        let start_session = {
            let conv = self.conversation.read();
            if conv.working_mode.is_dev() {
                return Ok(());
            }
            let already_configured = conv
                .session
                .as_ref()
                .is_some_and(|s| s.is_named() || !s.is_empty() || s.role_name().is_some());
            if already_configured {
                return Ok(());
            }
            conv.settings
                .start
                .read()
                .session
                .clone()
                .filter(|n| n != "temp")
        };
        if let Some(name) = start_session {
            self.use_session(Some(&name))
                .with_context(|| format!("Invalid `start.session`: '{name}'"))?;
        } else {
            self.ensure_session_unlocked();
        }
        self.apply_start_agent()
    }

    pub fn with_activity_log(mut self, activity_log: Arc<dyn ActivityLog>) -> Self {
        self.activity_log = Some(activity_log);
        self
    }

    pub fn with_attachment_loader(mut self, attachment_loader: Arc<dyn AttachmentLoader>) -> Self {
        self.attachment_loader = Some(attachment_loader);
        self
    }

    /// Runs `task` behind the active UI's spinner, aborting via `system_env`.
    pub(in crate::infra::chat) async fn run_with_spinner<F, T>(
        &self,
        task: F,
        message: &str,
        abort_signal: AbortSignal,
    ) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        let system_env = self.conversation.read().system_env.clone();
        let _spinner = crate::domain::ui_port::start_spinner(message, &abort_signal);
        tokio::select! {
            ret = task => ret,
            msg = system_env.wait_for_interrupt(&abort_signal) => bail!("{msg}"),
        }
    }

    pub fn take_activity_log_dir_if_enabled(&self) -> Option<PathBuf> {
        let dir = self.activity_log.as_ref()?.take_dir()?;
        self.settings.chat.read().activity_log.then_some(dir)
    }

    /// Where its tools work: the folder of the conversation, or else of the process.
    pub fn project(&self) -> Result<PathBuf> {
        let (workdir, system_env) = {
            let conv = self.conversation.read();
            (conv.workdir.clone(), conv.system_env.clone())
        };
        match workdir {
            Some(workdir) => Ok(workdir),
            None => system_env.current_dir(),
        }
    }

    pub fn with_native_tools(mut self, native_tools: Arc<dyn NativeTools>) -> Self {
        let root = self.project().unwrap_or_default();
        self.tool_registry
            .write()
            .sync_native_toolkits(native_tools.toolkits(&self.settings, &root));
        self.native_tools = Some(native_tools);
        self
    }

    /// Creates a fresh CHAT-mode context sharing settings, native tools, and editor,
    /// with its own isolated `ToolRegistry` (so loaded toolkits stay per-tab) and a fresh
    /// unnamed session using the default chat model.
    pub fn fork_chat_tab(&self) -> Self {
        let mut registry = self.tool_registry.read().clone();
        registry.active_toolkits.clear();
        let tool_registry = Arc::new(RwLock::new(registry));
        let (
            chat_model,
            code_model,
            temperature,
            top_p,
            use_tools,
            info_flag,
            fallback_model,
            workdir,
            client_runtime,
            agent_store,
            session_store,
            config_store,
            tool_store,
            tool_runtime,
            system_env,
        ) = {
            let base = self.conversation.read();
            (
                base.chat_model.clone(),
                base.code_model.clone(),
                base.temperature,
                base.top_p,
                base.use_tools.clone(),
                base.info_flag,
                base.model.clone(),
                base.workdir.clone(),
                base.client_runtime.clone(),
                base.agent_store.clone(),
                base.session_store.clone(),
                base.config_store.clone(),
                base.tool_store.clone(),
                base.tool_runtime.clone(),
                base.system_env.clone(),
            )
        };
        let model = if !chat_model.is_empty() {
            client_runtime
                .retrieve_model(&self.settings.providers.read(), &chat_model)
                .unwrap_or(fallback_model)
        } else {
            fallback_model
        };
        let mut conv = Conversation {
            settings: self.settings.clone(),
            tool_registry: tool_registry.clone(),
            chat_model,
            code_model,
            temperature,
            top_p,
            use_tools,
            info_flag,
            working_mode: crate::domain::config::WorkingMode::Repl,
            model,
            last_message: None,
            attachments: None,
            session: None,
            workdir,
            is_delegate: false,
            delegate_subject: None,
            dev: None,
            client_runtime,
            agent_store,
            session_store,
            config_store,
            tool_store,
            tool_runtime,
            system_env,
            last_turn_usage: None,
            is_turn_over: false,
            last_context: None,
            base_model_cache: Default::default(),
        };
        conv.ensure_session();
        Self {
            settings: self.settings.clone(),
            tool_registry,
            native_tools: self.native_tools.clone(),
            renderer: self.renderer.clone(),
            editor: self.editor.clone(),
            activity_log: self.activity_log.clone(),
            attachment_loader: self.attachment_loader.clone(),
            conversation: Arc::new(RwLock::new(conv)),
        }
    }

    /// Creates a fresh context for entering CODE mode without disturbing open CHAT tabs.
    pub fn fork_code_context(&self) -> Self {
        let ctx = self.fork_chat_tab();
        ctx.conversation.write().session = None;
        ctx
    }

    pub fn take_chat_log_dir(&self) -> Option<PathBuf> {
        self.take_activity_log_dir_if_enabled()
    }
}

#[cfg(test)]
impl Default for AppContext {
    fn default() -> Self {
        Self::new(Conversation::default())
    }
}
