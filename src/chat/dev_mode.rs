//! The socket DEV mode plugs into a conversation. What runs DEV mode (the harness)
//! keeps its own state behind this trait; `chat` only asks what it shows.
use crate::chat::TokenUsage;

use std::any::Any;
use std::fmt::Debug;

pub trait DevMode: Debug + Send + Sync {
    /// Variables for the prompt templates, such as `code_pilot`.
    fn prompt_variables(&self) -> Vec<(&'static str, String)>;

    /// The model DEV mode runs, shown as `{model}`, when it is not the DEV model.
    fn model_id(&self) -> Option<&str>;

    /// Tokens and cost spent in DEV mode.
    fn usage(&self) -> TokenUsage;

    /// LLM rounds run in DEV mode, shown as `{round}` when there is no session.
    fn rounds(&self) -> u64 {
        0
    }

    /// A chat turn spent this in DEV mode. Cached tokens included, so the last-turn
    /// delta shown by `:stats` matches the totals.
    fn record_usage(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    );

    /// The user went back to CHAT: nothing of DEV mode applies there.
    fn leave(&mut self) {}

    fn clone_box(&self) -> Box<dyn DevMode>;

    /// For the owner of the state to get its own type back.
    fn as_any(&self) -> &dyn Any;

    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// Stands in for the harness in `chat`'s tests.
#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub struct FakeDevMode {
    pub pilot: Option<String>,
    pub model: Option<String>,
    pub usage: TokenUsage,
}

#[cfg(test)]
impl DevMode for FakeDevMode {
    fn prompt_variables(&self) -> Vec<(&'static str, String)> {
        let pilot = self.pilot.clone();
        pilot.map(|v| ("code_pilot", v)).into_iter().collect()
    }

    fn model_id(&self) -> Option<&str> {
        self.model.as_deref()
    }

    fn usage(&self) -> TokenUsage {
        self.usage.clone()
    }

    fn rounds(&self) -> u64 {
        0
    }

    fn record_usage(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) {
        self.usage
            .add(input_tokens, cached_tokens, output_tokens, cost_usd);
    }

    fn clone_box(&self) -> Box<dyn DevMode> {
        Box::new(self.clone())
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
