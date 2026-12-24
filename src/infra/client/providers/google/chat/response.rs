use super::request::FunctionCall;
use crate::infra::client::providers::helpers::nullable;

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    #[serde(default, deserialize_with = "nullable")]
    candidates: Vec<Candidate>,
    #[serde(default, deserialize_with = "nullable")]
    pub(super) usage_metadata: UsageMetadata,
    #[serde(default, deserialize_with = "nullable")]
    prompt_feedback: PromptFeedback,
    /// Instead of the rest, when a stream fails after its start.
    error: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    #[serde(default, deserialize_with = "nullable")]
    content: CandidateContent,
    finish_reason: Option<String>,
    finish_message: Option<String>,
}

#[derive(Default, Deserialize)]
struct CandidateContent {
    #[serde(default, deserialize_with = "nullable")]
    parts: Vec<ReplyPart>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReplyPart {
    pub(super) text: Option<String>,
    /// Whether the text is reasoning.
    #[serde(default)]
    pub(super) thought: bool,
    pub(super) function_call: Option<FunctionCall>,
    pub(super) thought_signature: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UsageMetadata {
    pub(super) prompt_token_count: Option<u64>,
    /// Without the reasoning.
    candidates_token_count: Option<u64>,
    thoughts_token_count: Option<u64>,
    pub(super) cached_content_token_count: Option<u64>,
}

impl UsageMetadata {
    /// Reasoning is paid as output.
    pub(super) fn output_tokens(&self) -> Option<u64> {
        let thoughts = self.thoughts_token_count;
        match self.candidates_token_count {
            Some(answer) => Some(answer + thoughts.unwrap_or_default()),
            None => thoughts,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptFeedback {
    block_reason: Option<String>,
}

impl Response {
    pub(super) fn take_parts(&mut self) -> Vec<ReplyPart> {
        let candidate = self.candidates.first_mut();
        candidate.map_or_else(Vec::new, |v| std::mem::take(&mut v.content.parts))
    }

    /// Whether the answer stopped at a limit. Fails if something else stopped it.
    pub(super) fn check(&self) -> Result<bool> {
        if let Some(error) = &self.error {
            let message = error["message"].as_str().unwrap_or("Gemini failed");
            bail!("{message} (status: {})", error["code"]);
        }
        if let Some(reason) = &self.prompt_feedback.block_reason {
            bail!("Gemini refused the message ({reason})");
        }
        let Some(candidate) = self.candidates.first() else {
            return Ok(false);
        };
        match candidate.finish_reason.as_deref() {
            None | Some("STOP" | "FINISH_REASON_UNSPECIFIED") => Ok(false),
            // The second one could go on with another request.
            Some("MAX_TOKENS" | "CONTINUATION") => Ok(true),
            Some(reason) => match &candidate.finish_message {
                Some(message) => bail!("Gemini stopped its answer: {message} ({reason})"),
                None => bail!("Gemini stopped its answer ({reason})"),
            },
        }
    }
}
