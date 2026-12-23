//! What requests spend. Each one is recorded by `record_request`, whoever made it, and shown as
//! three figures: the turn, the totals, and the context, which is only that of the last request.
use crate::domain::client::{ChatCompletionsOutput, Model};
use crate::domain::conversation::usage::{ContextSize, Request, TokenUsage};
use crate::infra::chat::Conversation;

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
    use crate::domain::client::{ChatCompletionsOutput, Model};
    use crate::domain::conversation::dev_mode::FakeDevMode;
    use crate::domain::conversation::usage::{
        ContextSize, Request, cache_hit_rate, cost_delta, format_cost, token_delta,
    };
    use crate::infra::chat::Conversation;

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
