//! The plan lane in the background: runs `_auditor` and `_planner` on a locked increment
//! while the user continues talking to `_specifier` in the Design lane, and while the Build
//! lane builds earlier deliverables.
//!
//! - What it does shows in the Plan circuit of the TUI, or as `plan │ ...` steps outside it.
//! - What it asks (audit gate, or questions from `_auditor` / `_planner`) queues like the
//!   build lane (`Alt+A` / `:answer`).
//! - `:stop plan` stops it, and `:resume plan` starts it again from where it was.
use crate::chat::AppContext;
use crate::harness::flow::build::LaneUi;
use crate::harness::flow::lanes;
use crate::utils::ui::{Message, Terminal, Ui};
use crate::utils::{AbortSignal, create_abort_signal};

use anyhow::Result;
use parking_lot::Mutex;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static RUNNING: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static SIGNAL: Mutex<Option<AbortSignal>> = Mutex::new(None);
static ACTIVE_INCREMENT: Mutex<Option<String>> = Mutex::new(None);

/// One line in the Plan circuit of the TUI, or plain text outside it.
pub fn step(text: &str) {
    let summary = text.lines().next().unwrap_or_default();
    if crate::utils::ui::step(summary) {
        return;
    }
    Terminal.show(Message::Text(format!("  plan │ {summary}")));
}

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

pub fn active_increment() -> Option<String> {
    ACTIVE_INCREMENT.lock().clone()
}

#[cfg(test)]
pub fn set_active_increment_for_test(increment: Option<String>) {
    *ACTIVE_INCREMENT.lock() = increment;
}

pub fn is_stopped() -> bool {
    SIGNAL.lock().as_ref().is_some_and(|s| s.aborted_ctrlc())
}

/// Starts the plan lane in the background with `work`, unless it runs already.
/// Returns whether it started. `on_exit` runs after the lane and its increment are released.
pub fn start<F, Fut>(
    config: &AppContext,
    increment: Option<String>,
    work: F,
    on_exit: fn(),
) -> Result<bool>
where
    F: FnOnce(AppContext, AbortSignal) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(false);
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    if !crate::utils::ui::is_tui() {
        crate::utils::ui::set_ui(Box::new(LaneUi));
    }
    let signal = create_abort_signal();
    *SIGNAL.lock() = Some(signal.clone());
    *ACTIVE_INCREMENT.lock() = increment;
    let started = lanes::spawn_plan(config, move |plan| async move {
        work(plan, signal).await;
        *ACTIVE_INCREMENT.lock() = None;
        RUNNING.store(false, Ordering::SeqCst);
        GENERATION.fetch_add(1, Ordering::SeqCst);
        on_exit();
    });
    if let Err(err) = started {
        *ACTIVE_INCREMENT.lock() = None;
        RUNNING.store(false, Ordering::SeqCst);
        return Err(err);
    }
    Ok(true)
}

/// Stops the running plan lane and cancels any prompt waiting for the user.
/// Returns whether it was running.
pub fn stop() -> bool {
    if !is_running() {
        return false;
    }
    if let Some(signal) = SIGNAL.lock().as_ref() {
        signal.set_ctrlc();
    }
    crate::utils::ui::cancel_plan_prompts();
    crate::harness::flow::build::notify_queue();
    true
}

#[cfg(test)]
mod tests {
    use super::{active_increment, is_running, start, stop};
    use crate::chat::AppContext;
    use crate::harness::flow::build::{turn_async, waiting};

    #[test]
    fn plan_lane_tracks_running_increment_and_stop_wakes_waiting_question() {
        let (tx, rx) = std::sync::mpsc::channel();
        let started = start(
            &AppContext::default(),
            Some("I-1".into()),
            move |_, _| async move {
                let got = turn_async("Audit verdict: GO. Proceed to Plan?").await;
                tx.send(got.is_some()).unwrap();
            },
            || {},
        )
        .unwrap();
        assert!(started);
        assert!(is_running());
        assert_eq!(active_increment().as_deref(), Some("I-1"));
        while waiting().is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(stop());
        assert!(!rx.recv().unwrap(), "aborted turn must return None");
        while is_running() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(active_increment().is_none());
        assert!(waiting().is_empty());
    }
}
