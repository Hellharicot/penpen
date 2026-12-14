use crate::chat::attachments::Attachments;
use crate::chat::delegate::delegate_declaration;
use crate::chat::role::{Role, RoleLike};
use crate::chat::session::{Session, mask_old_tool_outputs};
use crate::chat::{AppContext, Conversation, chat_completions, patch_messages};
use crate::client::{
    ChatCompletionsData, Client, FunctionDeclaration, ImageUrl, Message, MessageContent,
    MessageContentPart, MessageContentToolCalls, MessageRole, Model, ToolResult, init_client,
};
use crate::utils::{AbortSignal, strip_think_tag};

use anyhow::Result;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use std::collections::HashMap;

const SUMMARY_MAX_WIDTH: usize = 80;

#[derive(Debug, Clone)]
pub struct Input {
    config: AppContext,
    text: String,
    raw: (String, Vec<String>),
    patched_text: Option<String>,
    last_reply: Option<String>,
    regenerate: bool,
    medias: Vec<String>,
    data_urls: HashMap<String, String>,
    tool_calls: Option<MessageContentToolCalls>,
    role: Role,
    rag_name: Option<String>,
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
            patched_text: None,
            last_reply: None,
            regenerate: false,
            medias: Default::default(),
            data_urls: Default::default(),
            tool_calls: None,
            role,
            rag_name: None,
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

    pub fn data_urls(&self) -> HashMap<String, String> {
        self.data_urls.clone()
    }

    pub fn tool_calls(&self) -> &Option<MessageContentToolCalls> {
        &self.tool_calls
    }

    pub fn text(&self) -> String {
        match self.patched_text.clone() {
            Some(text) => text,
            None => self.text.clone(),
        }
    }

    pub fn clear_patch(&mut self) {
        self.patched_text = None;
    }

    pub fn stream(&self) -> bool {
        let config = self.config.conversation.read();
        let stream = match &config.agent {
            Some(agent) => agent.stream().unwrap_or(config.settings.run.read().stream),
            None => config.settings.run.read().stream,
        };
        stream && !self.role().model().no_stream()
    }

    pub fn last_reply(&self) -> Option<&str> {
        self.last_reply.as_deref()
    }

    pub fn regenerate(&self) -> bool {
        self.regenerate
    }

    pub fn set_regenerate(&mut self) {
        let role = self.config.conversation.read().extract_role();
        if role.name() == self.role().name() {
            self.role = role;
        }
        self.regenerate = true;
        self.tool_calls = None;
    }

    pub async fn use_embeddings(&mut self, abort_signal: AbortSignal) -> Result<()> {
        if self.text.is_empty() {
            return Ok(());
        }
        let rag = self.config.conversation.read().rag.clone();
        if let Some(rag) = rag {
            let result =
                Conversation::search_rag(&self.config, &rag, &self.text, abort_signal).await?;
            self.patched_text = Some(result);
            self.rag_name = Some(rag.name().to_string());
        }
        Ok(())
    }

    pub fn rag_name(&self) -> Option<&str> {
        self.rag_name.as_deref()
    }

    pub fn merge_tool_results(mut self, output: String, tool_results: Vec<ToolResult>) -> Self {
        match self.tool_calls.as_mut() {
            Some(exist_tool_results) => {
                exist_tool_results.merge(tool_results, output);
            }
            None => self.tool_calls = Some(MessageContentToolCalls::new(tool_results, output)),
        }
        self
    }

    pub fn context(&self) -> &AppContext {
        &self.config
    }

    pub fn create_client(&self) -> Result<Box<dyn Client>> {
        init_client(&self.config.settings.providers, self.role().model().clone())
    }

    pub async fn fetch_chat_text(&self) -> Result<String> {
        let client = self.create_client()?;
        let text = chat_completions(client.as_ref(), self).await?.text;
        let text = strip_think_tag(&text).to_string();
        Ok(text)
    }

    pub fn prepare_completion_data(
        &self,
        model: &Model,
        stream: bool,
    ) -> Result<ChatCompletionsData> {
        let mut messages = self.build_messages()?;
        if self
            .session(&self.config.conversation.read().session)
            .is_some()
        {
            let keep = self.config.settings.tools.read().tool_output_mask_keep_last;
            mask_old_tool_outputs(&mut messages, keep);
        }
        let system_prompt_date = self.config.settings.run.read().system_prompt_date;
        patch_messages(&mut messages, model, system_prompt_date);
        let conversation = self.config.conversation.read();
        let session = self.session(&conversation.session);
        let reintegrating = session
            .map(|s| s.has_compressed_messages())
            .unwrap_or(false);
        if let Err(err) = model.guard_max_input_tokens(&messages) {
            if reintegrating {
                let total_tokens = model.total_tokens(&messages);
                let max_input_tokens = model.data().max_input_tokens.unwrap_or(0);
                log::warn!(
                    "session context ({total_tokens} tokens) exceeds model max_input_tokens ({max_input_tokens}) \
                     after reintegrating compressed history — raise `compress_threshold` or lower `compress_keep_last`"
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
        let conversation = self.config.conversation.read();
        let mut functions = conversation.select_functions(self.role());
        if let Some(native_tools) = &self.config.native_tools {
            native_tools.describe(&mut functions, settings);
        }
        if self.with_agent {
            functions.extend(delegate_declaration(&conversation));
        }
        functions
    }

    pub fn build_messages(&self) -> Result<Vec<Message>> {
        let mut messages =
            if let Some(session) = self.session(&self.config.conversation.read().session) {
                session.build_messages(self)
            } else {
                self.role().build_messages(self)
            };
        if let Some(tool_calls) = &self.tool_calls {
            messages.push(Message::new(
                MessageRole::Assistant,
                MessageContent::ToolCalls(tool_calls.clone()),
            ))
        }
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

    pub fn with_agent(&self) -> bool {
        self.with_agent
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
            config.agent.is_some(),
        ),
    }
}
