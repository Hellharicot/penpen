//! What requests spend. Each one is recorded by `record_request`, whoever made it, and shown as
//! three figures: the turn, the totals, and the context, which is only that of the last request.
use crate::chat::Conversation;
use crate::client::{ChatCompletionsOutput, Model};

use std::fmt::{Display, Formatter};

/// Tokens and cost added up over several calls.
#[derive(Debug, Clone, Default, PartialEq)]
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
    fn of_request(model: &Model, output: &ChatCompletionsOutput) -> Option<Self> {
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

impl Conversation {
    /// Returns what it spent, if the provider said.
    pub fn record_request(
        &mut self,
        request: Request,
        model: &Model,
        output: &ChatCompletionsOutput,
    ) -> Option<TokenUsage> {
        let spent = TokenUsage::of_request(model, output)?;
        let context = spent.input_tokens + spent.output_tokens;
        let in_code_mode = request == Request::CodeAgent || self.working_mode.is_dev();
        if request != Request::CodeAgent
            && let Some(session) = self.session.as_mut()
        {
            session.add_usage(
                spent.input_tokens,
                spent.cached_tokens,
                spent.output_tokens,
                (!spent.has_unknown_cost).then_some(spent.cost_usd),
            );
            if request == Request::Reply {
                session.set_context(Some(context));
            }
        }
        if in_code_mode && let Some(dev) = self.dev.as_mut() {
            dev.record_usage(&spent);
        }
        if request != Request::Compression {
            self.last_context = Some(ContextSize {
                tokens: context,
                max: model.max_input_tokens(),
                is_estimated: false,
            });
        }
        self.add_to_turn(&spent);
        Some(spent)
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
            if usage.has_unknown_cost {
                session.set_cost_incomplete();
            }
        }
        self.add_to_turn(&usage);
    }

    /// The user sent something. The turn before is shown until this one spends.
    pub fn end_turn(&mut self) {
        self.is_turn_over = true;
    }

    /// For what starts from zero: another session or mode, or a new feature.
    pub fn forget_turn(&mut self) {
        self.last_turn_usage = None;
        self.last_context = None;
        self.is_turn_over = false;
    }

    fn add_to_turn(&mut self, spent: &TokenUsage) {
        if std::mem::take(&mut self.is_turn_over) {
            self.last_turn_usage = None;
        }
        self.last_turn_usage.get_or_insert_default().add(spent);
    }
}

#[cfg(test)]
mod tests {
    use super::{ContextSize, Request, cache_hit_rate, cost_delta, format_cost, token_delta};
    use crate::chat::{Conversation, FakeDevMode};
    use crate::client::{ChatCompletionsOutput, Model};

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
        assert_eq!(cost_delta(0.0), "+0");
        assert_eq!(cost_delta(10.0), "+10");
    }

    #[test]
    fn small_costs_are_not_shown_as_nothing() {
        assert_eq!(format_cost(0.0), "0.0000");
        assert_eq!(format_cost(1.5), "1.5000");
        assert_eq!(format_cost(0.000_005_2), "0.0000052");
        assert_eq!(cost_delta(0.000_005_2), "+0.0000052");
    }

    fn spent(input: u64) -> ChatCompletionsOutput {
        ChatCompletionsOutput {
            input_tokens: Some(input),
            output_tokens: Some(10),
            ..ChatCompletionsOutput::new("")
        }
    }

    #[test]
    fn a_turn_adds_up_all_its_requests() {
        let mut conversation = Conversation::default();
        conversation.use_session(None).unwrap();
        let model = Model::new("test", "model");
        conversation.record_request(Request::Reply, &model, &spent(5));
        conversation.end_turn();
        let turn = |v: &Conversation| v.last_turn_usage.clone().unwrap().input_tokens;
        assert_eq!(turn(&conversation), 5, "shown until the next one spends");
        for input in [10, 20, 30] {
            conversation.record_request(Request::Reply, &model, &spent(input));
        }
        conversation.record_request(Request::Compression, &model, &spent(7));
        assert_eq!(turn(&conversation), 67);

        let session = conversation.session.as_ref().unwrap();
        assert_eq!(session.usage_tokens(), (72, 0, 50));
        let context = session.context_size();
        assert_eq!(
            (context.tokens, context.is_estimated),
            (40, false),
            "of the last reply"
        );

        conversation.empty_session().unwrap();
        assert!(conversation.last_turn_usage.is_none());
    }

    #[test]
    fn what_agents_spend_in_code_mode_is_not_of_a_session() {
        let mut conversation = Conversation::default();
        conversation.dev = Some(Box::new(FakeDevMode::default()));
        let model = Model::new("test", "model");
        conversation.record_request(Request::CodeAgent, &model, &spent(5));
        let usage = conversation.dev.as_ref().unwrap().usage();
        assert_eq!((usage.input_tokens, usage.requests), (5, 1));
        assert!(usage.has_unknown_cost, "the model has no price");
    }

    #[test]
    fn the_context_is_a_part_of_the_window() {
        let mut context = ContextSize {
            tokens: 30_100,
            max: Some(40_000),
            is_estimated: false,
        };
        assert_eq!(context.to_string(), "30100 of 40000 (75.25%)");
        context.max = None;
        assert_eq!(
            (context.percent(), context.to_string()),
            (0.0, "30100".to_string())
        );
    }
}
