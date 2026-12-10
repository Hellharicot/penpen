//! Settings plus the live conversation, for code that coordinates several parts.
//! Take a narrower handle when one part is enough.
use crate::chat::{Conversation, NativeTools};
use crate::config::settings::{Settings, Shared};
use crate::function::ToolRegistry;

use parking_lot::RwLock;

use std::sync::Arc;

/// Settings plus the live conversation, for orchestration code.
#[derive(Debug, Clone)]
pub struct AppContext {
    pub settings: Settings,
    pub conversation: Shared<Conversation>,
    pub tool_registry: Shared<ToolRegistry>,
    pub native_tools: Option<Arc<dyn NativeTools>>,
}

impl AppContext {
    pub fn new(conversation: Conversation) -> Self {
        Self {
            settings: conversation.settings.clone(),
            tool_registry: conversation.tool_registry.clone(),
            native_tools: None,
            conversation: Arc::new(RwLock::new(conversation)),
        }
    }

    pub fn with_native_tools(mut self, native_tools: Arc<dyn NativeTools>) -> Self {
        self.native_tools = Some(native_tools);
        self
    }

    /// Independent copy of the settings, the registry and the conversation.
    pub fn fork(&self) -> Self {
        let mut conversation = self.conversation.read().clone();
        conversation.settings = self.settings.fork();
        conversation.tool_registry = Arc::new(RwLock::new(self.tool_registry.read().clone()));
        Self {
            native_tools: self.native_tools.clone(),
            ..Self::new(conversation)
        }
    }
}

impl Default for AppContext {
    fn default() -> Self {
        Self::new(Conversation::default())
    }
}
