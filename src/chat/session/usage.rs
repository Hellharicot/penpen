//! Tokens and cost spent in a session, including by the tools that call models.
use super::Session;

impl Session {
    pub fn add_usage(&mut self, input_tokens: u64, cached_tokens: u64, output_tokens: u64) {
        self.total_input_tokens += input_tokens;
        self.total_cached_tokens += cached_tokens;
        self.total_output_tokens += output_tokens;
        self.dirty = true;
    }

    pub fn add_subagent_usage(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost: f64,
    ) {
        self.subagent_input_tokens += input_tokens;
        self.subagent_cached_tokens += cached_tokens;
        self.subagent_output_tokens += output_tokens;
        self.subagent_cost_usd += cost;
        self.dirty = true;
    }

    /// Token usage accumulated by the sub-agents (input, cached, output).
    #[allow(dead_code)]
    pub fn subagent_usage_tokens(&self) -> (u64, u64, u64) {
        (
            self.subagent_input_tokens,
            self.subagent_cached_tokens,
            self.subagent_output_tokens,
        )
    }

    /// USD cost accumulated by the sub-agents.
    #[allow(dead_code)]
    pub fn subagent_cost(&self) -> f64 {
        self.subagent_cost_usd
    }

    pub fn usage_tokens(&self) -> (u64, u64, u64) {
        (
            self.total_input_tokens + self.subagent_input_tokens,
            self.total_cached_tokens + self.subagent_cached_tokens,
            self.total_output_tokens + self.subagent_output_tokens,
        )
    }

    pub fn total_cost(&self) -> Option<f64> {
        let own = self.model.calculate_cost(
            self.total_input_tokens,
            self.total_cached_tokens,
            self.total_output_tokens,
        );
        match (own, self.subagent_cost_usd > 0.0) {
            (Some(c), _) => Some(c + self.subagent_cost_usd),
            (None, true) => Some(self.subagent_cost_usd),
            (None, false) => None,
        }
    }
}
