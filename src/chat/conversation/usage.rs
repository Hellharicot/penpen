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

    /// `cached / input`, with cached a subset of input; 0.0 when nothing was read.
    pub fn cache_hit_rate(&self) -> f64 {
        cache_hit_rate(self.input_tokens, self.cached_tokens)
    }
}

/// `cached / input` (cached ⊆ input), 0.0 when `input == 0`.
pub fn cache_hit_rate(input_tokens: u64, cached_tokens: u64) -> f64 {
    if input_tokens == 0 {
        0.0
    } else {
        cached_tokens as f64 / input_tokens as f64
    }
}

/// The delta of the last turn for `:stats`: `+12000`.
pub fn token_delta(delta: u64) -> String {
    format!("+{delta}")
}

/// The cost delta of the last turn for `:stats`: `+0.048` (trailing zeros trimmed).
pub fn cost_delta(delta: f64) -> String {
    let text = format!("{delta:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("+{text}")
}

impl Conversation {
    pub fn record_token_usage(
        &mut self,
        model: &Model,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cache_write_extra: u64,
    ) {
        let cost = model
            .calculate_cost(
                input_tokens,
                cached_tokens,
                output_tokens,
                cache_write_extra,
            )
            .unwrap_or(0.0);
        if let Some(session) = self.session.as_mut() {
            session.add_usage(input_tokens, cached_tokens, output_tokens);
            session.add_cache_write(cache_write_extra);
        }
        self.last_turn_usage = Some(TokenUsage {
            input_tokens,
            cached_tokens,
            output_tokens,
            cost_usd: cost,
        });
        if self.working_mode.is_dev() {
            self.record_dev_usage(input_tokens, cached_tokens, output_tokens, cost);
        }
    }

    /// What an agent that was called spent, at the price of its own model.
    pub fn record_subagent_usage(&mut self, usage: TokenUsage) {
        if let Some(session) = self.session.as_mut() {
            session.add_subagent_usage(
                usage.input_tokens,
                usage.cached_tokens,
                usage.output_tokens,
                usage.cost_usd,
            );
        }
        self.last_turn_usage = Some(usage);
    }

    /// What DEV mode spent: counted by whatever runs it. Cached tokens included, so
    /// the last-turn delta of `:stats` matches the totals.
    fn record_dev_usage(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) {
        if let Some(dev) = self.dev.as_mut() {
            dev.record_usage(input_tokens, cached_tokens, output_tokens, cost_usd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{cache_hit_rate, cost_delta, token_delta};

    #[test]
    fn cache_hit_rate_is_cached_over_input() {
        assert_eq!(cache_hit_rate(100, 80), 0.8);
        assert_eq!(cache_hit_rate(200, 0), 0.0);
        assert_eq!(cache_hit_rate(3, 3), 1.0);
    }

    #[test]
    fn cache_hit_rate_is_zero_without_input() {
        assert_eq!(cache_hit_rate(0, 0), 0.0);
        assert_eq!(cache_hit_rate(0, 10), 0.0);
    }

    #[test]
    fn deltas_are_formatted_like_the_stats_example() {
        assert_eq!(token_delta(12_000), "+12000");
        assert_eq!(token_delta(0), "+0");
        assert_eq!(cost_delta(0.048), "+0.048");
        assert_eq!(cost_delta(0.05), "+0.05");
        assert_eq!(cost_delta(2.0), "+2");
    }
}
