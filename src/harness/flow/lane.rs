//! The three lanes of CODE mode:
//! - `Design` (foreground): the specs, which the user talks to (`_specifier`).
//! - `Plan` (background): audit and planning of a locked increment (`_auditor`, `_planner`).
//! - `Build` (background): the deliverables, built and reviewed one at a time (`_lead`, `_reviewer`).
//!
//! Each thread knows its lane, so the UI can route output and prompts to the right circuit,
//! and the activity log knows what each row is about. Each background lane gets its own copy
//! of the conversation (its pilot, its sessions) while sharing token usage and the blackboard
//! (whose files have one writer at a time via `lock`).
use crate::chat::AppContext;

use anyhow::{Context, Result};
use parking_lot::RwLock;

use std::cell::Cell;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lane {
    /// The specs: the user talks to `_specifier`.
    #[default]
    Design,
    /// Audit and planning of a locked increment (`_auditor`, `_planner`).
    Plan,
    /// The deliverables, built and reviewed one at a time.
    Build,
}

impl Lane {
    pub const COUNT: usize = 3;

    pub fn index(self) -> usize {
        match self {
            Self::Design => 0,
            Self::Plan => 1,
            Self::Build => 2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Design => "design",
            Self::Plan => "plan",
            Self::Build => "build",
        }
    }

    pub fn is_background(self) -> bool {
        self != Self::Design
    }
}

thread_local! {
    static LANE: Cell<Lane> = const { Cell::new(Lane::Design) };
}

/// Whether the single sequential `Build` lane is currently running the review phase
/// (`_reviewer` or `_tester`), visible from every thread of the lane (including
/// blocking prompt threads) so the TUI routes events to the Review tab.
static BUILD_IN_REVIEW: AtomicBool = AtomicBool::new(false);
static BUILD_GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn set_build_in_review(in_review: bool) {
    BUILD_IN_REVIEW.store(in_review, Ordering::Relaxed);
}

pub fn build_in_review() -> bool {
    BUILD_IN_REVIEW.load(Ordering::Relaxed)
}

/// Per-lane count of active global-prompt scopes (e.g. the feature closing menu or an explicit
/// follow-up comment prompt), indexed by `Lane::index()`. Stored in atomics so blocking prompt
/// threads spawned inside a lane's Tokio runtime observe the same state as the lane's async task.
static GLOBAL_PROMPTS: [AtomicUsize; Lane::COUNT] = [
    AtomicUsize::new(0),
    AtomicUsize::new(0),
    AtomicUsize::new(0),
];

/// RAII guard that marks prompts asked on the current lane as global (open immediately regardless
/// of which CODE tab/pane is currently focused) until dropped.
pub struct GlobalPromptsGuard {
    lane: usize,
}

impl Drop for GlobalPromptsGuard {
    fn drop(&mut self) {
        GLOBAL_PROMPTS[self.lane].fetch_sub(1, Ordering::Relaxed);
    }
}

pub fn global_prompts_guard() -> GlobalPromptsGuard {
    let lane = current().index();
    GLOBAL_PROMPTS[lane].fetch_add(1, Ordering::Relaxed);
    GlobalPromptsGuard { lane }
}

pub fn global_prompts() -> bool {
    GLOBAL_PROMPTS[current().index()].load(Ordering::Relaxed) > 0
}

/// The lane of the calling thread: `Design`, unless it belongs to `Plan` or `Build`.
pub fn current() -> Lane {
    LANE.with(Cell::get)
}

fn mark(lane: Lane) {
    LANE.with(|v| v.set(lane));
}

#[cfg(test)]
pub fn set_current_for_test(lane: Lane) {
    mark(lane);
}

/// What a background lane works with: the same settings, tools and blackboard, and a copy
/// of the conversation of its own (sharing the `Arc<Mutex<TokenUsage>>`).
pub fn lane_context(config: &AppContext) -> AppContext {
    let conversation = config.conversation.read().clone();
    AppContext {
        conversation: Arc::new(RwLock::new(conversation)),
        ..config.clone()
    }
}

/// Alias kept for tests.
#[cfg(test)]
pub fn build_context(config: &AppContext) -> AppContext {
    lane_context(config)
}

fn spawn_lane<F, Fut>(
    lane: Lane,
    thread_name: &str,
    config: &AppContext,
    work: F,
) -> Result<JoinHandle<()>>
where
    F: FnOnce(AppContext) -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    let config = lane_context(config);
    let label = lane.as_str();
    std::thread::Builder::new()
        .name(thread_name.to_string())
        .spawn(move || {
            mark(lane);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .on_thread_start(move || mark(lane))
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(work(config)),
                Err(err) => crate::utils::ui::say!(Failed, "The {label} lane cannot start: {err}"),
            }
        })
        .with_context(|| format!("Unable to start the {label} lane"))
}

/// Runs `work` with a copy of `config` on the Plan lane thread whose runtime marks every
/// one of its threads (including blocking prompt threads) as `Lane::Plan`.
pub fn spawn_plan<F, Fut>(config: &AppContext, work: F) -> Result<JoinHandle<()>>
where
    F: FnOnce(AppContext) -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    spawn_lane(Lane::Plan, "penpen-plan", config, work)
}

/// Runs `work` with a copy of `config`, on a thread of its own whose runtime marks every
/// one of its threads as the build, those that wait for the user included.
pub fn spawn_build<F, Fut>(config: &AppContext, work: F) -> Result<JoinHandle<()>>
where
    F: FnOnce(AppContext) -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    let generation = BUILD_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    struct ResetReview(u64);
    impl Drop for ResetReview {
        fn drop(&mut self) {
            // A queued Build may already have started Review when the previous lane exits.
            if BUILD_GENERATION.load(Ordering::SeqCst) == self.0 {
                set_build_in_review(false);
            }
        }
    }
    spawn_lane(Lane::Build, "penpen-build", config, move |ctx| async move {
        set_build_in_review(false);
        let _reset = ResetReview(generation);
        work(ctx).await;
    })
}

#[cfg(test)]
mod tests {
    use super::{Lane, build_context, current, spawn_build, spawn_plan};
    use crate::chat::AppContext;
    use crate::harness::flow::dev_state::{dev_state, dev_state_mut};

    #[test]
    fn global_prompts_guard_is_per_lane_visible_across_blocking_and_resets_on_drop() {
        use super::{global_prompts, global_prompts_guard};
        assert!(!global_prompts());
        let config = AppContext::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = spawn_build(&config, move |_| async move {
            let before = global_prompts();
            let (inside_async, inside_blocking) = {
                let _guard = global_prompts_guard();
                let a = global_prompts();
                let b = tokio::task::spawn_blocking(global_prompts).await.unwrap();
                (a, b)
            };
            let after = global_prompts();
            tx.send((before, inside_async, inside_blocking, after))
                .unwrap();
        })
        .unwrap();
        handle.join().unwrap();
        assert_eq!(rx.recv().unwrap(), (false, true, true, false));
        assert!(!global_prompts(), "design lane was never affected");
    }

    #[test]
    fn build_in_review_is_visible_across_threads_and_resets_on_exit() {
        use super::{build_in_review, set_build_in_review};
        let config = AppContext::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = spawn_build(&config, move |_| async move {
            let initial = build_in_review();
            set_build_in_review(true);
            let on_runtime = build_in_review();
            let on_blocking = tokio::task::spawn_blocking(build_in_review).await.unwrap();
            tx.send((initial, on_runtime, on_blocking)).unwrap();
        })
        .unwrap();
        handle.join().unwrap();
        assert_eq!(rx.recv().unwrap(), (false, true, true));
        assert!(!build_in_review(), "resets once the build lane ends");
    }

    #[test]
    fn the_build_has_its_own_conversation_and_knows_its_lane() {
        let config = AppContext::default();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("_specifier".into());
        let build = build_context(&config);
        dev_state_mut(&mut build.conversation.write()).pilot = Some("_lead".into());
        let pilot = dev_state(&config.conversation.read()).pilot.clone();
        assert_eq!(pilot.as_deref(), Some("_specifier"));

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
        assert_eq!(pilot.as_deref(), Some("_specifier"), "a copy, as it was");
        assert_eq!(current(), Lane::Design);
    }

    #[test]
    fn plan_lane_has_its_own_conversation_and_knows_its_lane() {
        let config = AppContext::default();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("_specifier".into());
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = spawn_plan(&config, move |plan| async move {
            dev_state_mut(&mut plan.conversation.write()).pilot = Some("_auditor".into());
            let waiting = tokio::task::spawn_blocking(current).await.unwrap();
            let pilot = dev_state(&plan.conversation.read()).pilot.clone();
            sender.send((current(), waiting, pilot)).unwrap();
        })
        .unwrap();
        handle.join().unwrap();
        let (lane, waiting, pilot) = receiver.recv().unwrap();
        assert_eq!((lane, waiting), (Lane::Plan, Lane::Plan));
        assert_eq!(pilot.as_deref(), Some("_auditor"));
        assert_eq!(
            dev_state(&config.conversation.read()).pilot.as_deref(),
            Some("_specifier"),
            "design pilot is untouched"
        );
        assert_eq!(current(), Lane::Design);
    }

    #[test]
    fn usage_is_shared_between_design_and_build_and_resets_on_new_feature() {
        let config = AppContext::default();
        dev_state_mut(&mut config.conversation.write()).pilot = Some("_planner".into());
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
        assert_eq!(
            (seen.input_tokens, seen.output_tokens, seen.requests),
            (1_500, 250, 1)
        );

        crate::harness::flow::build::request_new_feature();
        assert!(crate::harness::flow::pipeline::sync_new_feature(&config).unwrap());
        let after = dev_state(&config.conversation.read()).usage_snapshot();
        assert_eq!(
            (after.input_tokens, after.output_tokens, after.requests),
            (0, 0, 0)
        );
        assert_eq!(
            dev_state(&config.conversation.read()).pilot.as_deref(),
            Some("_specifier")
        );
    }
}
