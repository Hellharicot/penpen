//! Settings plus the live conversation, for code that coordinates several parts.
//! Take a narrower handle when one part is enough.
use crate::chat::{Conversation, NativeTools};
use crate::config::settings::{Settings, Shared};
use crate::function::ToolRegistry;

use parking_lot::RwLock;

use std::sync::Arc;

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
        {
            let mut tools = self.tool_registry.write();
            for (name, toolkit, declarations) in native_tools.toolkits(&self.settings) {
                for declaration in declarations {
                    tools.functions.add_built_in(declaration);
                }
                tools.toolkits.add_built_in(name, toolkit);
            }
        }
        self.native_tools = Some(native_tools);
        self
    }
}

impl Default for AppContext {
    fn default() -> Self {
        Self::new(Conversation::default())
    }
}
