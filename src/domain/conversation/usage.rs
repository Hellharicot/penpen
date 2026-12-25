//! What requests spend: token counts, cost formatting, context window size, and request kinds.
use crate::domain::client::{ChatCompletionsOutput, Model};

use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};

/// Tokens and cost added up over several calls.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
    pub requests: u64,
    /// A model had no price: the cost is only that of the others.
    pub has_unknown_cost: bool,
}

impl TokenUsage {
    /// `None` when the provider did not say.
    pub(crate) fn of_request(model: &Model, output: &ChatCompletionsOutput) -> Option<Self> {
        let (input_tokens, output_tokens) = (output.input_tokens?, output.output_tokens?);
        let cached_tokens = output.cached_tokens.unwrap_or(0);
        let cost = model.calculate_cost(
            input_tokens,
            cached_tokens,
            output_tokens,
            output.cache_write_extra,
        );
        Some(Self {
            input_tokens,
            output_tokens,
            cached_tokens,
            cost_usd: cost.unwrap_or(0.0),
            requests: 1,
            has_unknown_cost: cost.is_none(),
        })
    }

    pub fn add(&mut self, other: &Self) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cached_tokens += other.cached_tokens;
        self.cost_usd += other.cost_usd;
        self.requests += other.requests;
        self.has_unknown_cost |= other.has_unknown_cost;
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

/// With four decimals, or as many as a very small cost needs.
pub fn format_cost(cost: f64) -> String {
    if cost == 0.0 || cost >= 0.0001 {
        return format!("{cost:.4}");
    }
    let text = format!("{cost:.8}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The cost delta of the last turn for `:stats`: `+0.048` (trailing zeros trimmed).
pub fn cost_delta(delta: f64) -> String {
    let text = format_cost(delta);
    let text = match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.'),
        false => &text,
    };
    format!("+{text}")
}

/// How full the window of the model is: what its last request read and wrote.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextSize {
    pub tokens: u64,
    pub max: Option<usize>,
    /// Counted here, as no request tells yet.
    pub is_estimated: bool,
}

impl ContextSize {
    /// 0 without a known limit.
    pub fn percent(&self) -> f64 {
        match self.max {
            Some(max) if max > 0 => (self.tokens as f64 / max as f64 * 10_000.0).round() / 100.0,
            _ => 0.0,
        }
    }
}

impl Display for ContextSize {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if self.is_estimated {
            write!(f, "about ")?;
        }
        write!(f, "{}", self.tokens)?;
        match self.max {
            Some(max) => write!(f, " of {max} ({}%)", self.percent()),
            None => Ok(()),
        }
    }
}

/// What a request was for, which says where it counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// An answer in the conversation.
    Reply,
    /// A summary of the session: spent for it, but not its context.
    Compression,
    /// An agent of CODE mode.
    CodeAgent,
}
