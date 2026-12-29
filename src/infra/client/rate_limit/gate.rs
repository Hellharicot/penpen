//! What all the requests for one model and key share. Each lane has a runtime of its own, so
//! they share a lock and look at it again, rather than wake each other.
use super::budget::Budget;

use parking_lot::Mutex;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// By model and key, for the whole process.
static GATES: LazyLock<Mutex<HashMap<String, Arc<Gate>>>> = LazyLock::new(Default::default);

const POLL: Duration = Duration::from_millis(100);

#[derive(Debug, Default)]
struct State {
    budget: Budget,
    /// The oldest goes first, or small requests would always pass before a large one.
    queue: VecDeque<u64>,
    paused_until: Option<Instant>,
    last_id: u64,
}

#[derive(Debug, Default)]
pub(super) struct Gate {
    state: Mutex<State>,
}

/// A request that was let through. Dropped, it counts as estimated: the provider may have
/// counted it, even if it failed or was interrupted.
pub(super) struct Permit {
    gate: Arc<Gate>,
    id: u64,
    size: usize,
    is_settled: bool,
}

/// Its place in the queue, left when the wait ends or is interrupted.
struct Place<'a> {
    gate: &'a Gate,
    id: u64,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.gate.state.lock().queue.retain(|v| *v != self.id);
    }
}

impl Gate {
    pub(super) fn of(key: String) -> Arc<Self> {
        GATES.lock().entry(key).or_default().clone()
    }

    /// Waits for the end of a pause and, with a limit, for room in it. `on_full` is called once
    /// if the limit is what makes it wait.
    pub(super) async fn enter(
        self: &Arc<Self>,
        size: usize,
        limit: Option<u64>,
        mut on_full: impl FnMut(),
    ) -> Permit {
        let id = {
            let mut state = self.state.lock();
            state.last_id += 1;
            let id = state.last_id;
            if limit.is_some() {
                state.queue.push_back(id);
            }
            id
        };
        let _place = Place { gate: self, id };
        let mut was_full = false;
        loop {
            match self.try_enter(id, size, limit) {
                Entry::Open => break,
                Entry::Full if !was_full => {
                    was_full = true;
                    on_full();
                }
                Entry::Full | Entry::Paused => {}
            }
            tokio::time::sleep(POLL).await;
        }
        Permit {
            gate: self.clone(),
            id,
            size,
            is_settled: false,
        }
    }

    fn try_enter(&self, id: u64, size: usize, limit: Option<u64>) -> Entry {
        let now = Instant::now();
        let mut state = self.state.lock();
        if state.paused_until.is_some_and(|until| now < until) {
            return Entry::Paused;
        }
        let Some(limit) = limit else {
            return Entry::Open;
        };
        if state.queue.front() != Some(&id) {
            return Entry::Full;
        }
        let tokens = state.budget.estimate(size);
        if !state.budget.admit(now, id, tokens, limit) {
            return Entry::Full;
        }
        // Here, so that the next one does not wait for this one to be polled again.
        state.queue.pop_front();
        Entry::Open
    }

    /// For all the lanes: the others would be refused too.
    pub(super) fn pause(&self, delay: Duration) {
        let until = Instant::now() + delay;
        let mut state = self.state.lock();
        if state.paused_until.is_none_or(|v| v < until) {
            state.paused_until = Some(until);
        }
    }
}

enum Entry {
    Open,
    Paused,
    Full,
}

impl Permit {
    pub(super) fn done(mut self, used: Option<(u64, u64)>) {
        self.is_settled = true;
        let mut state = self.gate.state.lock();
        state.budget.end(Instant::now(), self.id, self.size, used);
    }

    pub(super) fn refused(mut self) {
        self.is_settled = true;
        self.gate.state.lock().budget.release(self.id);
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if !self.is_settled {
            let mut state = self.gate.state.lock();
            state.budget.end(Instant::now(), self.id, self.size, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Gate;

    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn a_large_request_is_not_passed_by_small_ones() {
        let gate = Arc::new(Gate::default());
        let limit = Some(10_000);
        let running = gate.enter(15_000, limit, || {}).await;
        let large = gate.enter(21_000, limit, || {});
        tokio::pin!(large);
        let short = Duration::from_millis(250);
        assert!(tokio::time::timeout(short, &mut large).await.is_err());
        // It alone would have room.
        let small = tokio::time::timeout(short, gate.enter(3, limit, || {})).await;
        assert!(small.is_err());
        running.refused();
        assert!(tokio::time::timeout(short, &mut large).await.is_ok());
    }

    #[tokio::test]
    async fn an_interrupted_wait_leaves_the_queue() {
        let gate = Arc::new(Gate::default());
        let limit = Some(10_000);
        let running = gate.enter(24_000, limit, || {}).await;
        let short = Duration::from_millis(150);
        let interrupted = tokio::time::timeout(short, gate.enter(9000, limit, || {})).await;
        assert!(interrupted.is_err());
        assert!(gate.state.lock().queue.is_empty());
        running.refused();
        assert!(
            tokio::time::timeout(short, gate.enter(3, limit, || {}))
                .await
                .is_ok()
        );
    }

    #[test]
    fn a_pause_holds_the_other_lanes_without_any_limit() {
        let gate = Arc::new(Gate::default());
        let pause = Duration::from_millis(400);
        let start = Instant::now();
        gate.pause(pause);
        let lanes: Vec<_> = (0..3).map(|_| start_lane(gate.clone(), start)).collect();
        for lane in lanes {
            assert!(lane.join().unwrap() >= pause);
        }
    }

    /// A thread with a runtime of its own, as each lane has.
    fn start_lane(gate: Arc<Gate>, start: Instant) -> std::thread::JoinHandle<Duration> {
        let nothing = || {};
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(gate.enter(10, None, nothing)).done(None);
            start.elapsed()
        })
    }
}
