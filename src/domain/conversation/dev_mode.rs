//! The socket DEV mode plugs into a conversation. What runs DEV mode (the harness)
//! keeps its own state behind this trait; `chat` only asks what it shows.
use super::usage::TokenUsage;

use std::any::Any;
use std::fmt::Debug;

pub trait DevMode: Debug + Send + Sync {
    /// Variables for the prompt templates, such as `code_pilot`.
    fn prompt_variables(&self) -> Vec<(&'static str, String)>;

    /// The model DEV mode runs, shown as `{model}`, when it is not the DEV model.
    fn model_id(&self) -> Option<&str>;

    /// The reasoning override of the active DEV agent, shown as `{reasoning}`.
    fn reasoning(&self) -> Option<&serde_json::Value> {
        None
    }

    /// Tokens and cost spent in DEV mode.
    fn usage(&self) -> TokenUsage;

    /// LLM rounds run in DEV mode, shown as `{round}` when there is no session.
    fn rounds(&self) -> u64 {
        0
    }

    /// A request spent this in DEV mode. Cached tokens are in the input.
    fn record_usage(&mut self, spent: &TokenUsage);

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
    pub reasoning: Option<serde_json::Value>,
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

    fn reasoning(&self) -> Option<&serde_json::Value> {
        self.reasoning.as_ref()
    }

    fn usage(&self) -> TokenUsage {
        self.usage.clone()
    }

    fn rounds(&self) -> u64 {
        0
    }

    fn record_usage(&mut self, spent: &TokenUsage) {
        self.usage.add(spent);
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
