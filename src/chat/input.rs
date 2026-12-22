use crate::chat::attachments::Attachments;
use crate::chat::delegate::delegate_declaration;
use crate::chat::role::{Role, RoleLike};
use crate::chat::session::{Exchange, Session, mask_old_tool_outputs};
use crate::chat::{AppContext, Conversation, patch_messages, patch_messages_with_date};
use crate::client::{
    ChatCompletionsData, Client, FunctionDeclaration, ImageUrl, Message, MessageContent,
    MessageContentPart, MessageContentToolCalls, MessageRole, Model, ToolResult, init_client,
};

use anyhow::Result;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use std::collections::HashMap;

const SUMMARY_MAX_WIDTH: usize = 80;

#[derive(Debug, Clone)]
pub struct Input {
    config: AppContext,
    text: String,
    #[cfg_attr(not(test), allow(dead_code))]
    raw: (String, Vec<String>),
    last_reply: Option<String>,
    regenerate: bool,
    medias: Vec<String>,
    data_urls: HashMap<String, String>,
    /// One after the other.
    tool_rounds: Vec<MessageContentToolCalls>,
    role: Role,
    with_session: bool,
    with_agent: bool,
}

impl Input {
    pub fn from_str(config: &AppContext, text: &str, role: Option<Role>) -> Self {
        let (role, with_session, with_agent) = resolve_role(&config.conversation.read(), role);
        Self {
            config: config.clone(),
            text: text.to_string(),
            raw: (text.to_string(), vec![]),
            last_reply: None,
            regenerate: false,
            medias: Default::default(),
            data_urls: Default::default(),
            tool_rounds: vec![],
            role,
            with_session,
            with_agent,
        }
    }

    pub fn with_attachments(config: &AppContext, text: &str, attachments: Attachments) -> Self {
        let message = attachments.message(text);
        let Attachments {
            sources,
            last_reply,
            medias,
            data_urls,
            ..
        } = attachments;
        Self {
            text: message,
            raw: (text.to_string(), sources),
            last_reply,
            medias,
            data_urls,
            ..Self::from_str(config, text, None)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.medias.is_empty()
    }

    /// What a session keeps of this input, and sends from it.
    pub fn exchange(&self) -> Exchange<'_> {
        Exchange {
            role: self.role(),
            content: self.message_content(),
            tool_rounds: &self.tool_rounds,
            data_urls: &self.data_urls,
            regenerate: self.regenerate,
        }
    }

    pub fn tool_rounds(&self) -> &[MessageContentToolCalls] {
        &self.tool_rounds
    }

    pub fn text(&self) -> String {
        self.text.clone()
    }

    pub fn stream(&self) -> bool {
        let config = self.config.conversation.read();
        let stream = config.settings.run.read().stream;
        stream && !self.role().model().no_stream()
    }

    pub fn last_reply(&self) -> Option<&str> {
        self.last_reply.as_deref()
    }

    /// The user may have changed the model since.
    pub fn refresh_role(&mut self) {
        let role = self.config.conversation.read().extract_role();
        if role.name() == self.role().name() {
            self.role = role;
        }
    }

    pub fn set_regenerate(&mut self) {
        self.refresh_role();
        self.regenerate = true;
        self.tool_rounds.clear();
    }

    /// The same, with what the model said and the results of the tools it called.
    pub fn with_tool_round(mut self, text: String, tool_results: Vec<ToolResult>) -> Self {
        let round = MessageContentToolCalls::new(tool_results, text);
        self.tool_rounds.push(round);
        self
    }

    /// Of this turn, the last one first.
    pub fn earlier_results(&self) -> impl Iterator<Item = &[ToolResult]> {
        self.tool_rounds
            .iter()
            .rev()
            .map(|v| v.tool_results.as_slice())
    }

    pub fn context(&self) -> &AppContext {
        &self.config
    }

    pub fn create_client(&self) -> Result<Box<dyn Client>> {
        init_client(&self.config.settings.providers, self.role().model().clone())
    }

    pub fn prepare_completion_data(
        &self,
        model: &Model,
        stream: bool,
    ) -> Result<ChatCompletionsData> {
        self.prepare_completion_data_with_date(model, stream, &crate::utils::current_date())
    }

    pub(crate) fn prepare_completion_data_with_date(
        &self,
        model: &Model,
        stream: bool,
        current_date: &str,
    ) -> Result<ChatCompletionsData> {
        let system_prompt_date = self.config.settings.run.read().system_prompt_date;
        let session_date = {
            let mut conversation = self.config.conversation.write();
            self.session_mut(&mut conversation.session)
                .and_then(|session| {
                    if system_prompt_date {
                        session.adopt_prompt_date();
                        session.initialize_prompt_date(current_date)
                    } else {
                        session.prompt_date()
                    }
                })
        };

        let mut messages = self.build_messages()?;
        if self
            .session(&self.config.conversation.read().session)
            .is_some()
        {
            let keep = self.config.settings.tools.read().tool_output_mask_keep_last;
            mask_old_tool_outputs(&mut messages, keep);
        }
        if let Some(date) = session_date {
            patch_messages_with_date(&mut messages, model, system_prompt_date, &date);
        } else {
            patch_messages(&mut messages, model, system_prompt_date);
        }
        let conversation = self.config.conversation.read();
        let session = self.session(&conversation.session);
        let is_compressed = session
            .map(|s| s.has_compressed_messages())
            .unwrap_or(false);
        if let Err(err) = model.guard_max_input_tokens(&messages) {
            if is_compressed {
                let total_tokens = model.total_tokens(&messages);
                let max_input_tokens = model.data().max_input_tokens.unwrap_or(0);
                log::warn!(
                    "session context ({total_tokens} tokens) exceeds model max_input_tokens ({max_input_tokens}) \
                     although it is compressed — lower `compress_threshold` or `compress_keep_last`"
                );
            } else {
                return Err(err);
            }
        }
        let (temperature, top_p) = (self.role().temperature(), self.role().top_p());
        drop(conversation);
        let functions = Some(self.functions()).filter(|v| !v.is_empty());
        Ok(ChatCompletionsData {
            messages,
            temperature,
            top_p,
            functions,
            stream,
        })
    }

    /// What the model may call, as things are now: it can load toolkits between two calls.
    pub fn functions(&self) -> Vec<FunctionDeclaration> {
        let settings = &self.config.settings;
        if !settings.tools.read().function_calling {
            return vec![];
        }
        let root = self.config.project().unwrap_or_default();
        if let Some(native_tools) = &self.config.native_tools {
            self.config
                .tool_registry
                .write()
                .sync_native_toolkits(native_tools.toolkits(settings, &root));
        }
        let conversation = self.config.conversation.read();
        let mut functions = conversation.select_functions(self.role());
        if let Some(native_tools) = &self.config.native_tools {
            native_tools.describe(&mut functions, settings, &root);
        }
        if self.with_agent {
            functions.extend(delegate_declaration(&conversation));
        }
        functions
    }

    pub fn build_messages(&self) -> Result<Vec<Message>> {
        let mut messages =
            if let Some(session) = self.session(&self.config.conversation.read().session) {
                session.build_messages(self.exchange())
            } else {
                self.role().build_messages(self.message_content())
            };
        messages.extend(self.tool_rounds.iter().map(|round| {
            let content = MessageContent::ToolCalls(round.clone());
            Message::new(MessageRole::Assistant, content)
        }));
        Ok(messages)
    }

    pub fn role(&self) -> &Role {
        &self.role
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

    pub fn summary(&self) -> String {
        let text: String = self
            .text
            .trim()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if text.width_cjk() > SUMMARY_MAX_WIDTH {
            let mut sum_width = 0;
            let mut chars = vec![];
            for c in text.chars() {
                sum_width += c.width_cjk().unwrap_or(1);
                if sum_width > SUMMARY_MAX_WIDTH - 3 {
                    chars.extend(['.', '.', '.']);
                    break;
                }
                chars.push(c);
            }
            chars.into_iter().collect()
        } else {
            text
        }
    }

    #[cfg(test)]
    pub fn raw(&self) -> String {
        let (text, files) = &self.raw;
        let mut segments = files.to_vec();
        if !segments.is_empty() {
            segments.insert(0, ":file".into());
        }
        if !text.is_empty() {
            if !segments.is_empty() {
                segments.push("--".into());
            }
            segments.push(text.clone());
        }
        segments.join(" ")
    }

    pub fn message_content(&self) -> MessageContent {
        if self.medias.is_empty() {
            MessageContent::Text(self.text())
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
                list.insert(0, MessageContentPart::Text { text: self.text() });
            }
            MessageContent::Array(list)
        }
    }
}

fn resolve_role(config: &Conversation, role: Option<Role>) -> (Role, bool, bool) {
    match role {
        Some(v) => (v, false, false),
        None => (
            config.extract_role(),
            config.session.is_some(),
            config.agent_name().is_some(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::Input;
    use crate::chat::AppContext;
    use crate::client::{ToolCall, ToolResult};

    use serde_json::{Value, json};

    #[test]
    fn a_tool_round_goes_after_the_others() {
        let messages = |input: &Input| -> Vec<Value> {
            let messages = input.build_messages().unwrap();
            messages.iter().map(|v| json!(v)).collect()
        };
        let mut input = Input::from_str(&AppContext::default(), "go", None);
        for name in ["one", "two", "three"] {
            let before = messages(&input);
            let call = ToolCall::new(name.into(), json!({}), None);
            let results = vec![ToolResult::new(call, json!("done"))];
            input = input.with_tool_round(String::new(), results);
            let after = messages(&input);
            assert_eq!(after.len(), before.len() + 1);
            assert_eq!(after[..before.len()], before[..]);
        }
    }
}
