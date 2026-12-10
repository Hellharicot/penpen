//! Settings plus the live conversation, for code that coordinates several parts.
//! Take a narrower handle when one part is enough.
use crate::chat::Conversation;
use crate::config::settings::{Settings, Shared};

use parking_lot::RwLock;

use std::sync::Arc;

/// Settings plus the live conversation, for orchestration code.
#[derive(Debug, Clone)]
pub struct AppContext {
    pub settings: Settings,
    pub conversation: Shared<Conversation>,
}

impl AppContext {
    pub fn new(conversation: Conversation) -> Self {
        Self {
            settings: conversation.settings.clone(),
            conversation: Arc::new(RwLock::new(conversation)),
        }
    }

    /// Independent copy of the settings and the conversation.
    pub fn fork(&self) -> Self {
        let mut conversation = self.conversation.read().clone();
        conversation.settings = self.settings.fork();
        Self::new(conversation)
    }
}

impl Default for AppContext {
    fn default() -> Self {
        Self::new(Conversation::default())
    }
}
