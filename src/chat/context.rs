//! Settings plus the live conversation, for code that coordinates several parts.
//! Take a narrower handle when one part is enough.
use crate::chat::{Conversation, Editor, NativeTools};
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
}

impl AppContext {
    pub fn new(conversation: Conversation) -> Self {
        Self {
            settings: conversation.settings.clone(),
            tool_registry: conversation.tool_registry.clone(),
            native_tools: None,
            editor: None,
            conversation: Arc::new(RwLock::new(conversation)),
        }
    }

    pub fn with_editor(mut self, editor: Arc<dyn Editor>) -> Self {
        self.editor = Some(editor);
        self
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
