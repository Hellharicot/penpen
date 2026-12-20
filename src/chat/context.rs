//! Settings plus the live conversation, for code that coordinates several parts.
//! Take a narrower handle when one part is enough.
use crate::chat::{ChatActivityLog, Conversation, Editor, NativeTools};
use crate::config::settings::{Settings, Shared};
use crate::function::ToolRegistry;

use anyhow::{Context, Result};
use parking_lot::RwLock;

use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct AppContext {
    pub settings: Settings,
    pub conversation: Shared<Conversation>,
    pub tool_registry: Shared<ToolRegistry>,
    pub native_tools: Option<Arc<dyn NativeTools>>,
    /// When PenPen works for an editor instead of a terminal.
    pub editor: Option<Arc<dyn Editor>>,
    /// Optional per-session activity log target (used by ACP so each session has its own subdir).
    pub activity_log: Option<ChatActivityLog>,
}

impl AppContext {
    pub fn new(conversation: Conversation) -> Self {
        Self {
            settings: conversation.settings.clone(),
            tool_registry: conversation.tool_registry.clone(),
            native_tools: None,
            editor: None,
            activity_log: None,
            conversation: Arc::new(RwLock::new(conversation)),
        }
    }

    pub fn with_editor(mut self, editor: Arc<dyn Editor>) -> Self {
        self.editor = Some(editor);
        self
    }

    pub fn with_activity_log(mut self, activity_log: ChatActivityLog) -> Self {
        self.activity_log = Some(activity_log);
        self
    }

    pub fn take_activity_log_dir_if_enabled(&self) -> Option<PathBuf> {
        crate::chat::activity::take_session_log_dir_if_enabled(self)
    }

    /// Where its tools work: the folder of the conversation, or else of the process.
    pub fn project(&self) -> Result<PathBuf> {
        let workdir = self.conversation.read().workdir.clone();
        match workdir {
            Some(workdir) => Ok(workdir),
            None => std::env::current_dir().context("Unable to read current directory"),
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
        let base = self.conversation.read();
        let chat_model = base.chat_model.clone();
        let model = if !chat_model.is_empty() {
            crate::client::Model::retrieve_model(&self.settings.providers.read(), &chat_model)
                .unwrap_or_else(|_| base.model.clone())
        } else {
            base.model.clone()
        };
        let mut conv = Conversation {
            settings: self.settings.clone(),
            tool_registry: tool_registry.clone(),
            chat_model,
            code_model: base.code_model.clone(),
            temperature: base.temperature,
            top_p: base.top_p,
            use_tools: base.use_tools.clone(),
            info_flag: base.info_flag,
            working_mode: crate::config::WorkingMode::Repl,
            model,
            workdir: base.workdir.clone(),
            ..Default::default()
        };
        drop(base);
        conv.ensure_session();
        Self {
            settings: self.settings.clone(),
            tool_registry,
            native_tools: self.native_tools.clone(),
            editor: self.editor.clone(),
            activity_log: self.activity_log.clone(),
            conversation: Arc::new(RwLock::new(conv)),
        }
    }

    /// Creates a fresh context for entering CODE mode without disturbing open CHAT tabs.
    pub fn fork_code_context(&self) -> Self {
        let ctx = self.fork_chat_tab();
        ctx.conversation.write().session = None;
        ctx
    }
}

impl Default for AppContext {
    fn default() -> Self {
        Self::new(Conversation::default())
    }
}
