//! The build lane in the background, while the user talks to the design.
//!
//! - What it does shows as one line per step, above the line the user types.
//! - What it asks waits in a queue: `:answer` hands the terminal over to it for one whole
//!   question, such as a commit to approve with its diff, then takes it back.
//! - `:stop` stops it, and `:resume` starts it again from where it was.
//!
//! The rest of what it shows is dropped from the screen: it is in the log and in the
//! sessions of its agents.
use crate::base::{AbortSignal, create_abort_signal};
use crate::infra::chat::AppContext;
use crate::infra::harness::lane::Lane;
use crate::infra::harness::runtime::lanes;
use crate::infra::harness::runtime::turns;

use anyhow::Result;
use parking_lot::Mutex;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static RUNNING: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static FINAL_REVIEW_ACTIVE: AtomicBool = AtomicBool::new(false);
static FINAL_REVIEW_INCREMENT: Mutex<Option<String>> = Mutex::new(None);
/// The task or deliverable whose work the user stopped: the lead asks how to go on.
static STOPPED_ON: Mutex<Option<String>> = Mutex::new(None);

pub fn set_final_review_active(active: bool) {
    FINAL_REVIEW_ACTIVE.store(active, Ordering::SeqCst);
}

pub fn final_review_active() -> bool {
    FINAL_REVIEW_ACTIVE.load(Ordering::SeqCst)
}

pub fn set_final_review_increment(increment: Option<String>) {
    *FINAL_REVIEW_INCREMENT.lock() = increment;
}

pub fn final_review_increment() -> Option<String> {
    FINAL_REVIEW_INCREMENT.lock().clone()
}

/// One line in the Build circuit of the TUI, or plain text outside it.
pub fn step(text: &str) {
    turns::step(Lane::Build, text);
}

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

/// Starts the build in the background with `work`, unless it runs already. Returns whether
/// it started. `on_exit` runs after `RUNNING` is false, so a queued lane can start without the
/// previous lane clearing its new `RUNNING` flag when it returns.
pub fn start<F, Fut>(config: &AppContext, work: F, on_exit: fn()) -> Result<bool>
where
    F: FnOnce(AppContext, AbortSignal) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Ok(false);
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    turns::install_lane_ui();
    let signal = create_abort_signal();
    turns::set_signal(Lane::Build, signal.clone());
    let started = lanes::spawn_build(config, move |build| async move {
        work(build, signal).await;
        RUNNING.store(false, Ordering::SeqCst);
        GENERATION.fetch_add(1, Ordering::SeqCst);
        on_exit();
    });
    if let Err(err) = started {
        RUNNING.store(false, Ordering::SeqCst);
        return Err(err);
    }
    Ok(true)
}

/// As CTRL+C did when the build ran in front: it stops where it is. Returns whether it ran.
pub fn stop() -> bool {
    if !is_running() {
        return false;
    }
    turns::stop(Lane::Build);
    true
}

/// The feature was closed by the build: the design starts a new one on the next message.
static NEW_FEATURE: AtomicBool = AtomicBool::new(false);

/// The feature is closed: the design starts a new one with the user's next message.
pub fn request_new_feature() {
    NEW_FEATURE.store(true, Ordering::SeqCst);
}

pub fn new_feature_pending() -> bool {
    NEW_FEATURE.load(Ordering::SeqCst)
}

pub fn clear_new_feature() {
    NEW_FEATURE.store(false, Ordering::SeqCst);
}

/// The user stopped the work on `id`: the build asks them how the lead goes on.
pub fn stopped_on(id: &str) {
    *STOPPED_ON.lock() = Some(id.to_string());
}

pub fn take_stopped_on() -> Option<String> {
    STOPPED_ON.lock().take()
}

#[cfg(test)]
mod tests {
    use crate::infra::chat::AppContext;
    use crate::infra::harness::lane::Lane;
    use crate::infra::harness::runtime::turns::{set_signal, turn_async, waiting};

    #[tokio::test]
    async fn a_reply_is_drained_until_done_while_its_sender_lives() {
        use crate::domain::client::SseEvent;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(SseEvent::Text("hello".into())).unwrap();
        tx.send(SseEvent::Done).unwrap();
        let drained = crate::infra::chat::drain_stream(rx);
        let drained = tokio::time::timeout(std::time::Duration::from_secs(1), drained);
        assert!(drained.await.is_ok(), "it waited for the sender to go");
        drop(tx);
    }

    #[test]
    fn stop_wakes_a_waiting_question() {
        let (sender, receiver) = std::sync::mpsc::channel();
        let signal = crate::base::create_abort_signal();
        set_signal(Lane::Build, signal.clone());
        super::RUNNING.store(true, std::sync::atomic::Ordering::SeqCst);
        let handle = crate::infra::harness::runtime::lanes::spawn_build(
            &AppContext::default(),
            move |_| async move {
                let got = turn_async("Run `cargo run`?").await;
                sender.send(got.is_some()).unwrap();
            },
        )
        .unwrap();
        while waiting().is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(super::stop());
        handle.join().unwrap();
        super::RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
        // Or the next test would find the build stopped.
        set_signal(Lane::Build, crate::base::create_abort_signal());
        assert!(!receiver.recv().unwrap(), "aborted turn must return None");
        assert!(
            waiting().is_empty(),
            "aborted question must be removed from queue"
        );
    }
}
