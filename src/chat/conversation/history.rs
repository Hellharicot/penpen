use crate::chat::{Conversation, Input};
use crate::client::ToolResult;

use anyhow::Result;

/// The answer that a turn gets when it failed after some of its tools ran.
pub(in crate::chat) const STOPPED: &str =
    "(This turn stopped before its end. The tool calls above did run.)";

/// The end of an answer that the user stopped.
const CANCELLED: &str = "(The user stopped this reply.)";

#[derive(Debug, Clone)]
pub struct LastMessage {
    pub input: Input,
    pub output: String,
    pub continuous: bool,
    /// It has no answer, and is not in the session: `:retry` sends it again as it is.
    is_unanswered: bool,
}

impl LastMessage {
    pub fn new(input: Input, output: String) -> Self {
        Self {
            input,
            output,
            continuous: true,
            is_unanswered: false,
        }
    }

    /// What `:retry` sends.
    pub fn to_retry(&self) -> Input {
        let mut input = self.input.clone();
        match self.is_unanswered {
            true => input.refresh_role(),
            false => input.set_regenerate(),
        }
        input
    }
}

impl Conversation {
    pub fn before_chat_completion(&mut self, input: &Input) -> Result<()> {
        self.last_message = Some(LastMessage {
            is_unanswered: true,
            ..LastMessage::new(input.clone(), String::new())
        });
        Ok(())
    }

    /// The turn failed. What its tools did is done, so the model must still know of it.
    pub fn keep_failed_turn(&mut self, input: &Input) -> Result<()> {
        if input.tool_rounds().is_empty() {
            return Ok(());
        }
        self.save_message(input, STOPPED)?;
        self.last_message = Some(LastMessage {
            // Without a session, only the input has these rounds.
            is_unanswered: input.session(&self.session).is_none(),
            ..LastMessage::new(input.clone(), String::new())
        });
        Ok(())
    }

    /// The user stopped the reply: what they said, and what they saw of the answer, stay.
    pub fn keep_cancelled_turn(&mut self, input: &Input, answer: &str) -> Result<()> {
        let output = format!("{answer}\n\n{CANCELLED}");
        self.save_message(input, output.trim_start())
    }

    pub fn after_chat_completion(
        &mut self,
        input: &Input,
        output: &str,
        tool_results: &[ToolResult],
    ) -> Result<()> {
        if !tool_results.is_empty() {
            return Ok(());
        }
        self.last_message = Some(LastMessage::new(input.clone(), output.to_string()));
        self.save_message(input, output)
    }

    pub(in crate::chat) fn discontinuous_last_message(&mut self) {
        if let Some(last_message) = self.last_message.as_mut() {
            last_message.continuous = false;
        }
    }

    pub(in crate::chat) fn save_message(&mut self, input: &Input, output: &str) -> Result<()> {
        if let Some(session) = input.session_mut(&mut self.session) {
            session.add_message(input.exchange(), output)?;
        }
        Ok(())
    }
}
