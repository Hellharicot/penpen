//! Tokens and cost spent in a session, including by the tools that call models.
use super::Session;

impl Session {
    /// `cost` is unknown when the model has no price.
    pub fn add_usage(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost: Option<f64>,
    ) {
        self.total_input_tokens += input_tokens;
        self.total_cached_tokens += cached_tokens;
        self.total_output_tokens += output_tokens;
        if let Some(cost) = cost {
            *self.total_cost_usd.get_or_insert_default() += cost;
        }
        self.dirty = true;
    }

    /// Sessions did not always keep their cost: the best guess is the price of their model.
    pub(super) fn guess_missing_cost(&mut self) {
        if self.total_cost_usd.is_none() && self.total_input_tokens > 0 {
            self.total_cost_usd = self.model.calculate_cost(
                self.total_input_tokens,
                self.total_cached_tokens,
                self.total_output_tokens,
                0,
            );
        }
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

    pub fn usage_tokens(&self) -> (u64, u64, u64) {
        (
            self.total_input_tokens + self.subagent_input_tokens,
            self.total_cached_tokens + self.subagent_cached_tokens,
            self.total_output_tokens + self.subagent_output_tokens,
        )
    }

    pub fn total_cost(&self) -> Option<f64> {
        match (self.total_cost_usd, self.subagent_cost_usd > 0.0) {
            (Some(c), _) => Some(c + self.subagent_cost_usd),
            (None, true) => Some(self.subagent_cost_usd),
            (None, false) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Session;
    use crate::client::Model;

    fn model(input_price: Option<f64>) -> Model {
        let mut model = Model::new("test", "test-model");
        model.data_mut().input_price = input_price;
        model.data_mut().output_price = input_price;
        model
    }

    #[test]
    fn each_request_keeps_its_cost_when_the_model_changes() {
        let mut session = Session::default();
        session.add_usage(10, 0, 0, None);
        assert_eq!(session.total_cost(), None);
        session.model = model(Some(1.0));
        session.add_usage(100, 0, 0, Some(0.5));
        session.model = model(Some(1000.0));
        session.add_usage(100, 0, 0, Some(2.0));
        session.add_subagent_usage(5, 0, 0, 0.25);
        assert_eq!(session.total_cost(), Some(2.75));
        session.guess_missing_cost();
        assert_eq!(session.total_cost(), Some(2.75), "it is not missing");
        session.clear_messages();
        assert_eq!(session.total_cost(), None);
    }

    #[test]
    fn a_session_from_before_costs_were_kept_has_one() {
        let mut session = Session {
            total_input_tokens: 1_000_000,
            model: model(Some(3.0)),
            ..Default::default()
        };
        session.guess_missing_cost();
        assert_eq!(session.total_cost(), Some(3.0));
    }
}
