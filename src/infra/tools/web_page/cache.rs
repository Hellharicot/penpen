//! The pages of this run, so that reading on or searching does not fetch them again.

use parking_lot::Mutex;

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const KEPT_FOR: Duration = Duration::from_secs(30 * 60);
const MAX_KEPT_BYTES: usize = 32_000_000;

static PAGES: LazyLock<Mutex<Pages>> = LazyLock::new(Default::default);

#[derive(Debug, Clone)]
pub struct Cached {
    /// Where the redirections ended.
    pub final_url: String,
    pub text: Arc<str>,
}

#[derive(Debug, Default)]
struct Pages {
    /// The oldest first.
    kept: VecDeque<(String, Instant, Cached)>,
}

impl Pages {
    fn get(&mut self, now: Instant, key: &str) -> Option<Cached> {
        self.kept.retain(|(_, since, _)| now < *since + KEPT_FOR);
        let found = self.kept.iter().find(|(kept, ..)| kept == key);
        found.map(|(.., page)| page.clone())
    }

    fn keep(&mut self, now: Instant, key: String, page: Cached) {
        self.kept.retain(|(kept, ..)| *kept != key);
        self.kept.push_back((key, now, page));
        while self.kept.iter().map(|(.., v)| v.text.len()).sum::<usize>() > MAX_KEPT_BYTES {
            self.kept.pop_front();
        }
    }
}

/// `key` is the address without its fragment, and what it was read with.
pub fn cached_page(key: &str) -> Option<Cached> {
    PAGES.lock().get(Instant::now(), key)
}

pub fn keep_page(key: String, page: Cached) {
    PAGES.lock().keep(Instant::now(), key, page);
}

#[cfg(test)]
mod tests {
    use super::{Cached, KEPT_FOR, MAX_KEPT_BYTES, Pages};
    use std::time::Instant;

    #[test]
    fn pages_are_kept_for_a_while_and_within_a_size() {
        let (mut pages, now) = (Pages::default(), Instant::now());
        let page = |size: usize| Cached {
            final_url: "u".into(),
            text: "x".repeat(size).into(),
        };
        pages.keep(now, "a".into(), page(MAX_KEPT_BYTES / 2));
        assert!(pages.get(now, "a").is_some());
        pages.keep(now, "b".into(), page(MAX_KEPT_BYTES / 2));
        pages.keep(now, "c".into(), page(2));
        assert!(pages.get(now, "a").is_none(), "the oldest left");
        assert!(pages.get(now, "b").is_some());
        assert!(pages.get(now + KEPT_FOR, "b").is_none());
    }
}
