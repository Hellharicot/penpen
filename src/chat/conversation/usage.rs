use crate::chat::Conversation;
use crate::client::Model;

/// Compteur global RAM des tokens/coût du harnais DEV (tous pilotes confondus).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HarnessUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

impl HarnessUsage {
    pub fn add(&mut self, input_tokens: u64, output_tokens: u64, cost_usd: f64) {
        self.input_tokens += input_tokens;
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
            self.record_harness_usage(input_tokens, output_tokens, cost);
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
            self.record_harness_usage(input_tokens, output_tokens, cost);
        }
        Self::append_usage_ipc(input_tokens, cached_tokens, output_tokens, cost);
    }

    /// Accumule l'usage tokens/coût du harnais DEV (compteur global RAM).
    pub fn record_harness_usage(&mut self, input_tokens: u64, output_tokens: u64, cost_usd: f64) {
        self.dev.usage.add(input_tokens, output_tokens, cost_usd);
    }

    /// Variante avec tokens cachés : alimente aussi `cached_tokens` de
    /// `harness_usage` (source unique de l'affichage post-tour pilote).
    pub fn record_harness_usage_full(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) {
        self.dev.usage.input_tokens += input_tokens;
        self.dev.usage.cached_tokens += cached_tokens;
        self.dev.usage.output_tokens += output_tokens;
        self.dev.usage.cost_usd += cost_usd;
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
