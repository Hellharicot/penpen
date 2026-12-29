//! The tokens of the last minute for one model. The time is given, so that tests set it.

use std::time::{Duration, Instant};

/// Providers do not say when they count a request: it counts while it runs, then for a minute.
pub(super) const WINDOW: Duration = Duration::from_secs(60);
/// Tokens for a byte of text, until a reply tells. High, as code has more than prose.
const FIRST_RATE: f64 = 1.0 / 3.0;
/// An answer, until one was seen.
const FIRST_OUTPUT: f64 = 1000.0;

#[derive(Debug)]
struct Entry {
    id: u64,
    tokens: u64,
    ended: Option<Instant>,
}

#[derive(Debug)]
pub(super) struct Budget {
    entries: Vec<Entry>,
    rate: f64,
    output: f64,
    has_seen_usage: bool,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            entries: vec![],
            rate: FIRST_RATE,
            output: FIRST_OUTPUT,
            has_seen_usage: false,
        }
    }
}

impl Budget {
    /// What a request of `size` bytes of text should take, its answer included.
    pub(super) fn estimate(&self, size: usize) -> u64 {
        (size as f64 * self.rate + self.output).ceil() as u64
    }

    /// Counts the request if it has room. One over the limit on its own goes when nothing
    /// else counts: it would wait forever otherwise.
    pub(super) fn admit(&mut self, now: Instant, id: u64, tokens: u64, limit: u64) -> bool {
        self.entries
            .retain(|v| v.ended.is_none_or(|ended| now < ended + WINDOW));
        let used: u64 = self.entries.iter().map(|v| v.tokens).sum();
        if !self.entries.is_empty() && used.saturating_add(tokens) > limit {
            return false;
        }
        self.entries.push(Entry {
            id,
            tokens,
            ended: None,
        });
        true
    }

    /// It ended: with the input and output of the reply when they are known, else as estimated.
    pub(super) fn end(&mut self, now: Instant, id: u64, size: usize, used: Option<(u64, u64)>) {
        let used = used.filter(|(input, _)| *input > 0);
        if let Some((input, output)) = used {
            self.learn(size, input, output);
        }
        if let Some(entry) = self.entries.iter_mut().find(|v| v.id == id) {
            entry.ended = Some(now);
            if let Some((input, output)) = used {
                entry.tokens = input.saturating_add(output);
            }
        }
    }

    /// Refused: it took nothing.
    pub(super) fn release(&mut self, id: u64) {
        self.entries.retain(|v| v.id != id);
    }

    fn learn(&mut self, size: usize, input: u64, output: u64) {
        let rate = (input as f64 / size.max(1) as f64).clamp(0.05, 1.5);
        let weight = if self.has_seen_usage { 0.3 } else { 1.0 };
        self.rate += (rate - self.rate) * weight;
        self.output += (output as f64 - self.output) * weight;
        self.has_seen_usage = true;
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, WINDOW};
    use std::time::{Duration, Instant};

    #[test]
    fn a_request_counts_while_it_runs_then_for_a_minute() {
        let (mut budget, start) = (Budget::default(), Instant::now());
        assert!(budget.admit(start, 1, 700, 1000));
        let later = start + WINDOW * 3;
        assert!(!budget.admit(later, 2, 400, 1000), "still running");
        budget.end(later, 1, 100, None);
        let almost = later + WINDOW - Duration::from_millis(1);
        assert!(!budget.admit(almost, 2, 400, 1000));
        assert!(budget.admit(later + WINDOW, 2, 400, 1000));
    }

    #[test]
    fn the_reply_replaces_the_estimate_input_cached_or_not_and_output() {
        let (mut budget, now) = (Budget::default(), Instant::now());
        assert!(budget.admit(now, 1, 900, 1000));
        budget.end(now, 1, 800, Some((200, 100)));
        assert!(budget.admit(now, 2, 700, 1000));
        assert!(!budget.admit(now, 3, 1, 1000));
    }

    #[test]
    fn the_estimate_follows_the_replies() {
        let mut budget = Budget::default();
        assert_eq!(budget.estimate(3000), 2000);
        budget.end(Instant::now(), 1, 4000, Some((1000, 50)));
        assert_eq!(budget.estimate(4000), 1050);
    }

    #[test]
    fn a_refused_request_takes_nothing_and_a_failed_one_its_estimate() {
        let (mut budget, now) = (Budget::default(), Instant::now());
        assert!(budget.admit(now, 1, 600, 1000));
        budget.release(1);
        assert!(budget.admit(now, 2, 1000, 1000));
        budget.end(now, 2, 10, None);
        assert!(!budget.admit(now, 3, 1, 1000));
    }

    #[test]
    fn one_request_over_the_limit_goes_alone() {
        let (mut budget, now) = (Budget::default(), Instant::now());
        assert!(budget.admit(now, 1, 5000, 1000));
        assert!(!budget.admit(now, 2, 1, 1000));
    }
}
