//! What was tried on each task of Phase 4: why it failed, and the advice for the next
//! attempt. In RAM only: a new phase starts from nothing.
use crate::domain::config::settings::HarnessLimits;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

static ATTEMPTS: LazyLock<Mutex<Attempts>> = LazyLock::new(Default::default);

#[derive(Debug)]
struct Attempt {
    failure: String,
    advice: Option<String>,
}

#[derive(Debug, Default)]
struct ScopeGaps {
    count: usize,
    /// What the outline misses, until it is written again.
    open: Option<String>,
}

#[derive(Debug, Default)]
struct Attempts {
    failures: HashMap<String, Vec<Attempt>>,
    gaps: HashMap<String, ScopeGaps>,
    /// The limits in force, as `config.yaml` said when they were last read.
    limits: HarnessLimits,
    /// When true, `report_task(done)` keeps failure history until deferred verification passes.
    defer_forget: bool,
}

impl Attempts {
    fn count(&self, task_id: &str) -> usize {
        self.failures.get(task_id).map_or(0, Vec::len)
    }

    fn record(&mut self, task_id: &str, failure: &str) -> usize {
        let attempts = self.failures.entry(task_id.to_string()).or_default();
        attempts.push(Attempt {
            failure: failure.trim().to_string(),
            advice: None,
        });
        attempts.len()
    }

    /// Ends an attempt that did not succeed, which counts once however often the agent
    /// reported it, and even if it did not.
    fn close(&mut self, task_id: &str, count_before: usize, unreported: &str) -> usize {
        if self.count(task_id) <= count_before {
            return self.record(task_id, unreported);
        }
        let attempts = self.failures.entry(task_id.to_string()).or_default();
        let repeated: Vec<String> = attempts
            .drain(count_before + 1..)
            .map(|v| v.failure)
            .collect();
        for failure in repeated {
            let first = &mut attempts[count_before].failure;
            *first = format!("{first}\n\n{failure}");
        }
        attempts.len()
    }

    fn report_gap(&mut self, task_id: &str, missing: &str) -> bool {
        let limit = self.limits.outline_gaps;
        let gaps = self.gaps.entry(task_id.to_string()).or_default();
        if gaps.count >= limit {
            return false;
        }
        gaps.count += 1;
        gaps.open = Some(missing.trim().to_string());
        true
    }

    fn advise(&mut self, task_id: &str, from: &str, advice: &str) {
        if let Some(attempt) = self.failures.get_mut(task_id).and_then(|v| v.last_mut()) {
            attempt.advice = Some(format!("{from}:\n{}", advice.trim()));
        }
    }

    fn describe(&self, task_id: &str) -> String {
        let mut text = String::new();
        for (i, attempt) in self.failures.get(task_id).into_iter().flatten().enumerate() {
            text += &format!("\n## Failed attempt {}\n\n{}\n", i + 1, attempt.failure);
            if let Some(advice) = &attempt.advice {
                text += &format!("\n**Advice from** {advice}\n");
            }
        }
        text
    }
}

fn attempts() -> MutexGuard<'static, Attempts> {
    ATTEMPTS.lock().unwrap_or_else(|err| err.into_inner())
}

/// Read again before each task, so a changed `config.yaml` applies to the next one.
pub fn use_limits(limits: &HarnessLimits) {
    attempts().limits = *limits;
}

/// Controls whether `report_task(done)` defers clearing failure history until an async oracle
/// confirms the committed snapshot.
pub fn set_defer_forget(defer: bool) {
    attempts().defer_forget = defer;
}

/// Clears failure history unless deferred async verification is still responsible for confirming
/// the task.
pub fn forget_task_if_verified(task_id: &str) {
    let mut state = attempts();
    if !state.defer_forget {
        state.failures.remove(task_id);
        state.gaps.remove(task_id);
    }
}

/// For the code that has no settings at hand, such as the tools of the blackboard.
pub fn limits() -> HarnessLimits {
    attempts().limits
}

pub fn failure_count(task_id: &str) -> usize {
    attempts().count(task_id)
}

/// Returns the number of failures so far.
pub fn record_failure(task_id: &str, failure: &str) -> usize {
    attempts().record(task_id, failure)
}

/// See [`Attempts::close`].
pub fn close_attempt(task_id: &str, count_before: usize, unreported: &str) -> usize {
    attempts().close(task_id, count_before, unreported)
}

/// For the agent that tries next.
pub fn advise(task_id: &str, from: &str, advice: &str) {
    attempts().advise(task_id, from, advice);
}

/// Empty if the task never failed.
pub fn describe_failures(task_id: &str) -> String {
    attempts().describe(task_id)
}

/// Returns whether the outline will be completed. Otherwise it is a failure like another.
pub fn report_scope_gap(task_id: &str, missing: &str) -> bool {
    attempts().report_gap(task_id, missing)
}

/// The user has looked at the task: its outline can be completed again.
pub fn allow_scope_gaps(task_id: &str) {
    if let Some(gaps) = attempts().gaps.get_mut(task_id) {
        gaps.count = 0;
    }
}

pub fn scope_gap(task_id: &str) -> Option<String> {
    attempts().gaps.get(task_id)?.open.clone()
}

pub fn close_scope_gap(task_id: &str) {
    if let Some(gaps) = attempts().gaps.get_mut(task_id) {
        gaps.open = None;
    }
}

pub fn forget_task(task_id: &str) {
    let mut attempts = attempts();
    attempts.failures.remove(task_id);
    attempts.gaps.remove(task_id);
}

pub fn forget_all() {
    *attempts() = Attempts::default();
}

#[cfg(test)]
mod tests {
    use super::Attempts;

    #[test]
    fn an_attempt_counts_once_whatever_was_reported() {
        let mut attempts = Attempts::default();
        assert_eq!(attempts.close("T-1", 0, "nothing reported"), 1);
        attempts.record("T-1", "first reason");
        attempts.record("T-1", "second reason");
        assert_eq!(attempts.close("T-1", 1, "unused"), 2);
        attempts.record("T-1", "third reason");
        assert_eq!(attempts.close("T-1", 2, "unused"), 3);
        let text = attempts.describe("T-1");
        assert!(text.contains("## Failed attempt 1\n\nnothing reported\n"));
        assert!(text.contains("## Failed attempt 2\n\nfirst reason\n\nsecond reason\n"));
        assert!(!text.contains("unused"));
        assert_eq!(attempts.count("T-2"), 0);
    }

    #[test]
    fn the_outline_is_not_completed_for_ever() {
        let mut attempts = Attempts::default();
        let reported: Vec<bool> = (0..3).map(|_| attempts.report_gap("T-1", "b.rs")).collect();
        assert_eq!(reported, [true, true, false]);
        assert_eq!(attempts.count("T-1"), 0);
        assert!(attempts.report_gap("T-2", "b.rs"));
    }

    #[test]
    fn advice_goes_with_the_last_failure() {
        let mut attempts = Attempts::default();
        attempts.record("T-1", "reason");
        attempts.advise("T-1", "PenSearch", "look in src");
        attempts.record("T-1", "other reason");
        let text = attempts.describe("T-1");
        let advice = text
            .find("**Advice from** PenSearch:\nlook in src")
            .unwrap();
        assert!(advice < text.find("## Failed attempt 2").unwrap());
        assert_eq!(attempts.describe("T-2"), "");
    }
}
