//! The two lanes of CODE mode: the design, which the user talks to, and the build, which
//! runs on its own thread with a runtime of its own. Each thread knows its lane, so the UI
//! can tell the questions of the build from those of the design, and the log what each row
//! is about.
//!
//! The build has its own copy of the conversation: its pilot, its sessions, what it spent.
//! What the lanes share is the blackboard, whose files have one writer at a time (`lock`).
use crate::chat::AppContext;

use anyhow::{Context, Result};
use parking_lot::RwLock;

use std::cell::Cell;
use std::future::Future;
use std::sync::Arc;
use std::thread::JoinHandle;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lane {
    /// The specs, the audit and the plan: the user talks to it.
    #[default]
    Design,
    /// The deliverables, built and reviewed one at a time.
    Build,
}

impl Lane {
    pub fn index(self) -> usize {
        match self {
            Self::Design => 0,
            Self::Build => 1,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Design => "design",
            Self::Build => "build",
        }
    }
}

thread_local! {
    static LANE: Cell<Lane> = const { Cell::new(Lane::Design) };
}

/// The lane of the calling thread: the design, unless it belongs to the build.
pub fn current() -> Lane {
    LANE.with(Cell::get)
}

fn mark(lane: Lane) {
    LANE.with(|v| v.set(lane));
}

/// What the build works with: the same settings, tools and blackboard, and a copy of the
/// conversation of its own.
pub fn build_context(config: &AppContext) -> AppContext {
    let conversation = config.conversation.read().clone();
    AppContext {
        conversation: Arc::new(RwLock::new(conversation)),
        ..config.clone()
    }
}

/// Runs `work` with a copy of `config`, on a thread of its own whose runtime marks every
/// one of its threads as the build, those that wait for the user included.
pub fn spawn_build<F, Fut>(config: &AppContext, work: F) -> Result<JoinHandle<()>>
where
    F: FnOnce(AppContext) -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    let config = build_context(config);
    std::thread::Builder::new()
        .name("penpen-build".to_string())
        .spawn(move || {
            mark(Lane::Build);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .on_thread_start(|| mark(Lane::Build))
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(work(config)),
                Err(err) => crate::utils::ui::say!(Failed, "The build cannot start: {err}"),
            }
        })
        .context("Unable to start the build")
}

#[cfg(test)]
mod tests {
    use super::{Lane, build_context, current, spawn_build};
    use crate::chat::AppContext;
    use crate::harness::dev_state::{dev_state, dev_state_mut};

    #[test]
    fn the_build_has_its_own_conversation_and_knows_its_lane() {
        let config = AppContext::default();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%specifier%".into());
        let build = build_context(&config);
        dev_state_mut(&mut build.conversation.write()).pilot = Some("%lead%".into());
        let pilot = dev_state(&config.conversation.read()).pilot.clone();
        assert_eq!(pilot.as_deref(), Some("%specifier%"));

        assert_eq!(current(), Lane::Design);
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = spawn_build(&config, move |build| async move {
            let pilot = dev_state(&build.conversation.read()).pilot.clone();
            // Questions are asked from threads that wait for the user.
            let waiting = tokio::task::spawn_blocking(current).await.unwrap();
            sender.send((current(), waiting, pilot)).unwrap();
        })
        .unwrap();
        handle.join().unwrap();
        let (lane, waiting, pilot) = receiver.recv().unwrap();
        assert_eq!((lane, waiting), (Lane::Build, Lane::Build));
        assert_eq!(pilot.as_deref(), Some("%specifier%"), "a copy, as it was");
        assert_eq!(current(), Lane::Design);
    }

    #[test]
    fn usage_is_shared_between_design_and_build_and_resets_on_new_feature() {
        let config = AppContext::default();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("%planner%".into());
        let build = build_context(&config);
        dev_state_mut(&mut build.conversation.write())
            .usage
            .lock()
            .add(&crate::chat::TokenUsage {
                input_tokens: 1_500,
                output_tokens: 250,
                cost_usd: 0.02,
                requests: 1,
                ..Default::default()
            });
        let seen = dev_state(&config.conversation.read()).usage_snapshot();
        assert_eq!((seen.input_tokens, seen.output_tokens, seen.requests), (1_500, 250, 1));

        crate::harness::build::request_new_feature();
        assert!(crate::harness::repl::sync_new_feature(&config).unwrap());
        let after = dev_state(&config.conversation.read()).usage_snapshot();
        assert_eq!((after.input_tokens, after.output_tokens, after.requests), (0, 0, 0));
        assert_eq!(
            dev_state(&config.conversation.read()).pilot.as_deref(),
            Some("%specifier%")
        );
    }
}
