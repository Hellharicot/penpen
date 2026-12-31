use crate::base::AbortSignal;
use crate::domain::client::{Client, FunctionDeclaration, Model, SseEvent, ToolCall, ToolResult};
use crate::domain::config::settings::{DisplaySettings, Settings, Shared};
use crate::domain::conversation::activity::ActivityLog;
use crate::domain::conversation::attachments::AttachmentLoader;
use crate::domain::conversation::editor::Editor;
use crate::domain::tools::{ToolRegistry, Toolkit};
use crate::infra::chat::Conversation;

use anyhow::{Result, bail};
use parking_lot::RwLock;
use serde_json::Value;
use tokio::sync::mpsc::UnboundedReceiver;

use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;

/// Its name, what it is, and its tools.
pub type NativeToolkit = (&'static str, Toolkit, Vec<FunctionDeclaration>);

/// Identifies contiguous calls that may run concurrently under the same cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParallelGroup {
    /// Pure read-only calls (`run_read`, `read_spec`, `read_trace`, `read_exploration`).
    Read,
    /// Concurrent `ask_pensearch` delegations sharing the provider rate-limit gate.
    Search,
    /// Concurrent `ask_pentest` delegations, each in its own copy of the branch.
    Test,
}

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

    /// Returns the parallel group and concurrency cap when contiguous calls of this kind
    /// may run concurrently inside one batch. `None` runs the call sequentially.
    fn parallel_group(
        &self,
        _context: &AppContext,
        _call: &ToolCall,
    ) -> Option<(ParallelGroup, usize)> {
        None
    }

    /// Clones whatever context state must stay isolated when a call runs concurrently.
    fn isolate_call(&self, context: &AppContext, _call: &ToolCall) -> AppContext {
        context.clone()
    }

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
