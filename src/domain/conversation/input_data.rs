//! The pure data of a chat input, without the live `AppContext`.
use crate::domain::client::{
    ImageUrl, MessageContent, MessageContentPart, MessageContentToolCalls,
};
use crate::domain::conversation::role::Role;
use crate::domain::session::messages::Exchange;
use crate::domain::session::state::Session;

use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct InputData {
    pub(crate) text: String,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) raw: (String, Vec<String>),
    pub(crate) last_reply: Option<String>,
    pub(crate) regenerate: bool,
    pub(crate) medias: Vec<String>,
    pub(crate) data_urls: HashMap<String, String>,
    /// One after the other.
    pub(crate) tool_rounds: Vec<MessageContentToolCalls>,
    pub(crate) role: Role,
    pub(crate) with_session: bool,
    pub(crate) with_agent: bool,
}

impl InputData {
    pub fn exchange(&self) -> Exchange<'_> {
        Exchange {
            role: &self.role,
            content: self.message_content(),
            tool_rounds: &self.tool_rounds,
            data_urls: &self.data_urls,
            regenerate: self.regenerate,
        }
    }

    pub fn tool_rounds(&self) -> &[MessageContentToolCalls] {
        &self.tool_rounds
    }

    pub fn last_reply(&self) -> Option<&str> {
        self.last_reply.as_deref()
    }

    pub fn role(&self) -> &Role {
        &self.role
    }

    pub fn refresh_role(&mut self, current_role: Role) {
        if current_role.name() == self.role.name() {
            self.role = current_role;
        }
    }

    pub fn set_regenerate(&mut self) {
        self.regenerate = true;
        self.tool_rounds.clear();
    }

    pub fn session<'a>(&self, session: &'a Option<Session>) -> Option<&'a Session> {
        if self.with_session {
            session.as_ref()
        } else {
            None
        }
    }

    pub fn session_mut<'a>(&self, session: &'a mut Option<Session>) -> Option<&'a mut Session> {
        if self.with_session {
            session.as_mut()
        } else {
            None
        }
    }

    pub fn message_content(&self) -> MessageContent {
        if self.medias.is_empty() {
            MessageContent::Text(self.text.clone())
        } else {
            let mut list: Vec<MessageContentPart> = self
                .medias
                .iter()
                .cloned()
                .map(|url| MessageContentPart::ImageUrl {
                    image_url: ImageUrl { url },
                })
                .collect();
            if !self.text.is_empty() {
                list.insert(
                    0,
                    MessageContentPart::Text {
                        text: self.text.clone(),
                    },
                );
            }
            MessageContent::Array(list)
        }
    }
}
