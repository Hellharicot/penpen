//! When to send again what a provider refused with a 429.

use std::time::Duration;

/// Past that, it is not a limit by the minute.
pub(super) const GIVE_UP_AFTER: Duration = Duration::from_secs(300);
const FIRST_DELAY: Duration = Duration::from_secs(2);
const LONGEST_DELAY: Duration = Duration::from_secs(60);

/// The delay before retry `retry`, from 1, or `None` to give up. `asked` is what the provider
/// asked for, `waited` the time since it first refused, `spread` from 0 to 1.
pub(super) fn next_delay(
    retry: usize,
    asked: Option<Duration>,
    waited: Duration,
    spread: f64,
) -> Option<Duration> {
    let delay = match asked.filter(|v| !v.is_zero()) {
        Some(asked) => asked,
        None => {
            let doublings = retry.saturating_sub(1).min(5) as u32;
            let delay = (FIRST_DELAY * 2u32.pow(doublings)).min(LONGEST_DELAY);
            // Others that share the key wait too: not all at the same instant.
            delay + delay.mul_f64(0.25 * spread.clamp(0.0, 1.0))
        }
    };
    // The header can say anything: no addition that could overflow.
    (delay <= GIVE_UP_AFTER.saturating_sub(waited)).then_some(delay)
}

#[cfg(test)]
mod tests {
    use super::{GIVE_UP_AFTER, next_delay};
    use std::time::Duration;

    #[test]
    fn what_the_provider_asks_wins_over_the_backoff() {
        let secs = Duration::from_secs;
        let backoff = |retry| next_delay(retry, None, Duration::ZERO, 0.0);
        assert_eq!(backoff(1), Some(secs(2)));
        assert_eq!(backoff(2), Some(secs(4)));
        assert_eq!(backoff(6), Some(secs(60)));
        assert_eq!(backoff(usize::MAX), Some(secs(60)));
        let asked = |delay| next_delay(3, Some(delay), Duration::ZERO, 1.0);
        assert_eq!(asked(secs(7)), Some(secs(7)));
        assert_eq!(asked(Duration::ZERO), Some(secs(10)));
    }

    #[test]
    fn it_gives_up_on_what_is_no_limit_by_the_minute() {
        let secs = Duration::from_secs;
        assert_eq!(next_delay(1, Some(secs(3600)), Duration::ZERO, 0.0), None);
        assert_eq!(
            next_delay(1, Some(Duration::MAX), Duration::ZERO, 0.0),
            None
        );
        assert_eq!(next_delay(1, None, GIVE_UP_AFTER, 0.0), None);
    }
}
