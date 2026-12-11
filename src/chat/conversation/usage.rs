use crate::chat::Conversation;
use crate::client::Model;

/// Tokens and cost added up over several calls.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

impl TokenUsage {
    pub fn add(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) {
        self.input_tokens += input_tokens;
        self.cached_tokens += cached_tokens;
        self.output_tokens += output_tokens;
        self.cost_usd += cost_usd;
    }
}

impl Conversation {
    pub fn record_token_usage(
        &mut self,
        model: &Model,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
    ) {
        let cost = model
            .calculate_cost(input_tokens, cached_tokens, output_tokens)
            .unwrap_or(0.0);
        if let Some(session) = self.session.as_mut() {
            session.add_usage(input_tokens, cached_tokens, output_tokens);
        }
        if self.working_mode.is_dev() {
            self.record_dev_usage(input_tokens, output_tokens, cost);
        }
        Self::append_usage_ipc(input_tokens, cached_tokens, output_tokens, cost);
    }

    pub fn record_subagent_usage(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost: f64,
    ) {
        if let Some(session) = self.session.as_mut() {
            session.add_subagent_usage(input_tokens, cached_tokens, output_tokens, cost);
        }
        if self.working_mode.is_dev() {
            self.record_dev_usage(input_tokens, output_tokens, cost);
        }
        Self::append_usage_ipc(input_tokens, cached_tokens, output_tokens, cost);
    }

    /// What DEV mode spent: counted by whatever runs it.
    fn record_dev_usage(&mut self, input_tokens: u64, output_tokens: u64, cost_usd: f64) {
        if let Some(dev) = self.dev.as_mut() {
            dev.record_usage(input_tokens, output_tokens, cost_usd);
        }
    }

    pub(in crate::chat) fn append_usage_ipc(
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost: f64,
    ) {
        if let Ok(path) = std::env::var("PENPEN_USAGE_FILE")
            && !path.is_empty()
            && let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        {
            let line = serde_json::json!({
                "input": input_tokens,
                "cached": cached_tokens,
                "output": output_tokens,
                "cost": cost,
            });
            let _ = std::io::Write::write_all(
                &mut file,
                format!(
                    "{line}
"
                )
                .as_bytes(),
            );
        }
    }
}
