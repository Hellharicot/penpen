//! Top-level TUI runner: owns the dedicated OS render/input thread and connects it to the
//! async CODE-mode loop and per-tab CHAT-mode worker runtimes.
use super::app::{AppCommand, AtMentionExtractor, DisplayPrefs, StatusSnapshot, TuiApp};
use super::bridge::{self, TuiHandle, activate};
use super::event::{ChatTabId, CircuitId, FIRST_CHAT_TAB, TuiEvent};
use super::input::EditStyle;
use super::terminal::TuiTerminal;
use super::view;
use crate::base::{AbortSignal, NO_COLOR, create_abort_signal, temp_file};
use crate::domain::commands::catalog::{canonical_command, is_concurrent_plain_command};
use crate::domain::commands::completion::CompletionCandidate;
use crate::domain::commands::parse::parse_command;
use crate::domain::config::settings::{Settings, StatusSegment, TuiSettings};
use crate::domain::conversation::state_flags::StateFlags;
use crate::domain::conversation::usage::TokenUsage;
use crate::domain::harness::progress::HarnessProgress;
use crate::domain::session::state::QuitKind;
use crate::domain::ui_port::{self, render_error, say, show};
use crate::ui::mascot;

use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};
use parking_lot::RwLock;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StoredUiPrefs {
    pub show_thinking: Option<bool>,
    pub show_tools: Option<bool>,
    pub show_progress: Option<bool>,
    pub split: Option<bool>,
    pub mouse: Option<bool>,
}

type WatcherStarter = Arc<dyn Fn(&Settings) -> Box<dyn Send> + Send + Sync>;
type UiPrefsLoader = Arc<dyn Fn() -> StoredUiPrefs + Send + Sync>;
type UiPrefsSaver = Arc<dyn Fn(StoredUiPrefs) -> Result<()> + Send + Sync>;
type TextCopier = Arc<dyn Fn(&str) -> Result<()> + Send + Sync>;
type EditorFinder = Arc<dyn Fn(&TuiSettings) -> Result<String> + Send + Sync>;
type ModelSyncer =
    Arc<dyn Fn(Settings) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync>;
type AtMentionCompleter =
    Arc<dyn Fn(&str, usize) -> Option<Vec<CompletionCandidate>> + Send + Sync>;
type InlinePathCompleter = Arc<dyn Fn(&str, usize) -> Vec<CompletionCandidate> + Send + Sync>;

/// Snapshot of background CODE-mode lane status shown in the TUI status bar and sidebar.
#[derive(Debug, Clone, Default)]
pub struct HarnessStatus {
    pub plan_running: bool,
    pub build_running: bool,
    pub review_running: bool,
    pub progress: Option<HarnessProgress>,
}

/// Host interface to the CODE-mode harness so `ui/tui/` never imports `crate::infra::harness`.
pub trait TuiHarness: bridge::LaneProbe {
    fn build_is_running(&self) -> bool;
    fn phase_kickoff(&self, phase: &str) -> &'static str;
    fn record_repo_state(&self);
    fn stop_lanes(&self);
    fn trigger_global_abort(&self, abort: &AbortSignal);
    fn status_snapshot(&self, include_progress: bool) -> HarnessStatus;
    fn print_exit_summaries(
        &self,
        settings: &Settings,
        take_chat_log_dir: &dyn Fn() -> Option<PathBuf>,
    );
}

/// Host/infrastructure services injected into the TUI from the composition root (`main.rs`).
#[derive(Clone)]
pub struct TuiServices {
    pub history_file: PathBuf,
    pub start_watcher: WatcherStarter,
    pub load_ui_prefs: UiPrefsLoader,
    pub save_ui_prefs: UiPrefsSaver,
    pub copy_text: TextCopier,
    pub find_editor: EditorFinder,
    pub sync_models: ModelSyncer,
    pub extract_at_mentions: AtMentionExtractor,
    pub complete_at_mention: AtMentionCompleter,
    pub complete_inline_path: InlinePathCompleter,
    pub harness: Arc<dyn TuiHarness>,
}
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

enum UserAction {
    Submit {
        target: CircuitId,
        line: String,
    },
    Command {
        target: CircuitId,
        line: String,
    },
    OpenFiles {
        target: CircuitId,
    },
    NewChatTab(Option<String>),
    CloseChatTab(ChatTabId),
    /// A process quit whose plans must be prepared before workers are stopped.
    QuitWithKind(QuitKind),
}

pub type TuiFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuiFlow {
    Continue,
    Silent,
    Quit(QuitKind),
}

pub struct TabStatusFields {
    pub segments: Vec<(String, StatusSegment)>,
    pub flags: StateFlags,
    pub attachment_sources: Vec<String>,
}

/// Prepared per-conversation quit plan owned by the host until commit.
pub trait TuiQuitPlan: Send {
    fn is_cancelled(&self) -> bool;
    fn commit(self: Box<Self>) -> Result<()>;
}

/// Opaque handle to a chat tab or CODE-mode conversation context, keeping `ui/` decoupled
/// from `infra/chat/`.
pub trait TuiContext: std::fmt::Debug + Send + Sync {
    fn settings(&self) -> &Settings;
    fn tab_title(&self) -> String;
    fn try_tab_title(&self) -> Option<String>;
    fn open_session_name(&self) -> Option<String>;
    fn session_file_exists(&self, name: &str) -> bool;
    fn session_will_prompt_on_exit(&self) -> bool;
    fn replay_non_empty_session(&self, announce: bool);
    fn is_dev(&self) -> bool;
    fn set_working_mode_repl(&self) -> Result<()>;
    fn dev_usage_snapshot(&self) -> TokenUsage;
    fn input_summary(&self, text: &str) -> String;
    fn status_fields(&self) -> TabStatusFields;
    fn try_status_fields(&self) -> Option<TabStatusFields>;
    fn fork_chat_tab(&self) -> Arc<dyn TuiContext>;
    fn fork_code_context(&self) -> Arc<dyn TuiContext>;
    fn use_session(&self, name: Option<&str>) -> Result<()>;
    fn apply_start(&self) -> Result<()>;
    fn apply_start_agent(&self) -> Result<()>;
    fn exit_session(&self) -> Result<()>;
    fn plan_quit(&self, kind: QuitKind) -> Result<Box<dyn TuiQuitPlan>>;
    fn take_chat_log_dir(&self) -> Option<PathBuf>;

    fn manage_attachments(&self, abort_signal: AbortSignal) -> TuiFuture<'_, Result<()>>;
    fn run_repl_command_flow(
        &self,
        abort_signal: AbortSignal,
        line: &str,
    ) -> TuiFuture<'_, Result<TuiFlow>>;
    fn run_plain_command(&self, abort_signal: AbortSignal, line: &str) -> Result<TuiFlow>;
    fn send_message(&self, abort_signal: AbortSignal, text: &str) -> TuiFuture<'_, Result<()>>;
    fn complete_line(&self, line: &str, byte_pos: usize) -> Option<Vec<CompletionCandidate>>;
    fn enter_dev_mode(&self) -> TuiFuture<'_, Result<()>>;
    fn set_dev_pilot(&self, pilot: &str);
    fn resume_plan_if_needed(&self) -> Result<bool>;
    fn resume_build_if_needed(&self) -> Result<()>;
    fn start_pilot_session(
        &self,
        abort_signal: AbortSignal,
        pilot: &str,
        kickoff: String,
    ) -> TuiFuture<'_, Result<()>>;
    fn sync_new_feature(&self) -> Result<()>;

    #[cfg(test)]
    fn agent_name_for_test(&self) -> Option<String>;
    #[cfg(test)]
    fn use_agent_for_test(&self, name: &str) -> Result<()>;
}

fn quit_action_for_flow(flow: TuiFlow) -> Option<UserAction> {
    match flow {
        TuiFlow::Quit(kind) => Some(UserAction::QuitWithKind(kind)),
        TuiFlow::Continue | TuiFlow::Silent => None,
    }
}

enum TabWork {
    Submit(String),
    OpenFiles,
}

enum CodeWork {
    EnterDev { from_chat_tab: ChatTabId },
    FirstMessage(String),
    Submit(String),
    OpenFiles,
}

/// Shared registry of open chat tabs and the CODE-mode context, read non-blockingly by the
/// render thread for instant status bar updates, Tab completion, and per-tab `Ctrl+C` aborts.
#[derive(Clone)]
struct TabRegistry {
    is_dev: bool,
    active_chat_tab: ChatTabId,
    code_config: Arc<dyn TuiContext>,
    chat_tabs: Vec<(ChatTabId, Arc<dyn TuiContext>, AbortSignal)>,
}

impl TabRegistry {
    fn active_config(&self) -> Arc<dyn TuiContext> {
        if self.is_dev {
            return self.code_config.clone();
        }
        self.config_for(self.active_chat_tab)
            .unwrap_or_else(|| self.chat_tabs[0].1.clone())
    }

    fn config_for(&self, id: ChatTabId) -> Option<Arc<dyn TuiContext>> {
        self.chat_tabs
            .iter()
            .find(|(tab_id, _, _)| *tab_id == id)
            .map(|(_, cfg, _)| cfg.clone())
    }

    fn abort_for(&self, id: ChatTabId) -> Option<AbortSignal> {
        self.chat_tabs
            .iter()
            .find(|(tab_id, _, _)| *tab_id == id)
            .map(|(_, _, sig)| sig.clone())
    }

    fn chat_tab_titles(&self) -> Vec<(ChatTabId, String)> {
        self.chat_tabs
            .iter()
            .filter_map(|(id, cfg, _)| cfg.try_tab_title().map(|title| (*id, title)))
            .collect()
    }

    fn find_open_session(&self, name: &str) -> Option<ChatTabId> {
        self.chat_tabs.iter().find_map(|(id, cfg, _)| {
            (cfg.open_session_name().as_deref() == Some(name)).then_some(*id)
        })
    }
}

struct ChatTabWorker {
    id: ChatTabId,
    config: Arc<dyn TuiContext>,
    abort_signal: AbortSignal,
    busy: Arc<AtomicBool>,
    tx: Option<UnboundedSender<TabWork>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl ChatTabWorker {
    fn spawn(
        id: ChatTabId,
        config: Arc<dyn TuiContext>,
        abort_signal: AbortSignal,
        handle: TuiHandle,
        action_tx: UnboundedSender<UserAction>,
    ) -> Result<Self> {
        let (tx, rx) = unbounded_channel::<TabWork>();
        let worker_cfg = config.clone();
        let worker_abort = abort_signal.clone();
        let busy = Arc::new(AtomicBool::new(false));
        let worker_busy = busy.clone();
        let join = std::thread::Builder::new()
            .name(format!("penpen-chat-{id}"))
            .spawn(move || {
                bridge::set_current_chat_tab(Some(id));
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .on_thread_start(move || bridge::set_current_chat_tab(Some(id)))
                    .build();
                let Ok(runtime) = runtime else {
                    handle.error(CircuitId::Chat(id), "Unable to start chat tab worker");
                    return;
                };
                runtime.block_on(run_tab_worker_loop(
                    rx,
                    id,
                    worker_cfg,
                    worker_abort,
                    worker_busy,
                    handle,
                    action_tx,
                ));
            })?;
        Ok(Self {
            id,
            config,
            abort_signal,
            busy,
            tx: Some(tx),
            join: Some(join),
        })
    }

    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    fn send(&self, work: TabWork) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(work);
        }
    }

    async fn stop(mut self, handle: &TuiHandle) -> Arc<dyn TuiContext> {
        self.abort_signal.set_ctrlc();
        handle.cancel_prompts(CircuitId::Chat(self.id));
        self.tx.take();
        if let Some(join) = self.join.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = join.join();
            })
            .await;
        }
        self.config
    }
}

/// Dedicated worker for CODE mode's `Design` circuit so long-running LLM turns never block
/// the main `UserAction` loop (allowing concurrent `:commands` and immediate `:q`).
struct CodeWorker {
    abort_signal: AbortSignal,
    busy: Arc<AtomicBool>,
    tx: Option<UnboundedSender<CodeWork>>,
    join: Option<std::thread::JoinHandle<()>>,
}

async fn run_code_enter_dev(
    config: &Arc<dyn TuiContext>,
    worker_abort: &AbortSignal,
    registry: &Arc<RwLock<TabRegistry>>,
    handle: &TuiHandle,
    harness: &Arc<dyn TuiHarness>,
    from_chat_tab: ChatTabId,
) {
    match config.enter_dev_mode().await {
        Ok(()) if config.is_dev() => {
            registry.write().is_dev = true;
            handle.clear(CircuitId::Design);
            handle.select_circuit(CircuitId::Design);
            config.set_dev_pilot("_specifier");
            let plan_resumed = config.resume_plan_if_needed().unwrap_or_else(|err| {
                render_error(err);
                false
            });
            if let Err(err) = config.resume_build_if_needed() {
                render_error(err);
            }
            if !plan_resumed && !harness.build_is_running() {
                let kickoff = harness.phase_kickoff("specs");
                if let Err(err) = config
                    .start_pilot_session(worker_abort.clone(), "_specifier", kickoff.to_string())
                    .await
                {
                    render_error(err);
                }
            }
        }
        Ok(()) => {}
        Err(err) => {
            bridge::with_chat_tab(from_chat_tab, || {
                render_error(err);
                show!();
            });
        }
    }
}

async fn run_code_submit(
    config: &Arc<dyn TuiContext>,
    worker_abort: &AbortSignal,
    worker_busy: &Arc<AtomicBool>,
    handle: &TuiHandle,
    action_tx: &UnboundedSender<UserAction>,
    line: &str,
) {
    worker_abort.reset();
    mascot::set_mood(mascot::Eye::Open);
    if config.is_dev() {
        let _ = config.sync_new_feature();
    }
    worker_busy.store(true, Ordering::SeqCst);
    handle.set_busy(CircuitId::Design, true);
    let flow = match config
        .run_repl_command_flow(worker_abort.clone(), line)
        .await
    {
        Ok(flow) => Some(flow),
        Err(err) => {
            if worker_abort.aborted_ctrlc() && err.to_string().to_lowercase().starts_with("aborted")
            {
                say!(Dim, "Interrupted.");
            } else {
                render_error(err);
                show!();
            }
            None
        }
    };
    worker_busy.store(false, Ordering::SeqCst);
    handle.set_busy(CircuitId::Design, false);
    if let Some(flow) = flow
        && let Some(action) = quit_action_for_flow(flow)
    {
        // The coordinator owns shutdown; a quit-requesting worker
        // remains alive until the committed transaction stops it.
        let _ = action_tx.send(action);
    }
}

impl CodeWorker {
    fn spawn(
        config: Arc<dyn TuiContext>,
        abort_signal: AbortSignal,
        registry: Arc<RwLock<TabRegistry>>,
        handle: TuiHandle,
        action_tx: UnboundedSender<UserAction>,
        harness: Arc<dyn TuiHarness>,
    ) -> Result<Self> {
        let (tx, rx) = unbounded_channel::<CodeWork>();
        let worker_abort = abort_signal.clone();
        let busy = Arc::new(AtomicBool::new(false));
        let worker_busy = busy.clone();
        let join = std::thread::Builder::new()
            .name("penpen-code-design".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    handle.error(CircuitId::Design, "Unable to start CODE mode worker");
                    return;
                };
                runtime.block_on(run_code_worker_loop(
                    rx,
                    config,
                    worker_abort,
                    worker_busy,
                    registry,
                    handle,
                    action_tx,
                    harness,
                ));
            })?;
        Ok(Self {
            abort_signal,
            busy,
            tx: Some(tx),
            join: Some(join),
        })
    }

    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    fn send(&self, work: CodeWork) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(work);
        }
    }

    async fn stop(mut self, handle: &TuiHandle) {
        self.abort_signal.set_ctrlc();
        handle.cancel_prompts(CircuitId::Design);
        self.tx.take();
        if let Some(join) = self.join.take() {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = join.join();
            })
            .await;
        }
    }
}

struct ChatQuitPlan {
    id: ChatTabId,
    plan: Box<dyn TuiQuitPlan>,
}

/// A complete, committable process-quit plan.  It owns handles to the live
/// conversations, but planning never takes or writes one of their sessions.
struct QuitTransaction {
    chat_tabs: Vec<ChatQuitPlan>,
    code: Box<dyn TuiQuitPlan>,
}

enum QuitPreparation {
    Cancel,
    Commit(Box<QuitTransaction>),
}

impl QuitTransaction {
    /// Commit in open-tab order, followed by CODE.  A commit-time I/O error is
    /// reported, but is not represented as a filesystem rollback of earlier
    /// plans; cancellation is handled exclusively during preparation.
    fn commit(self) -> Result<()> {
        let QuitTransaction { chat_tabs, code } = self;
        let mut result = Ok(());
        for tab in chat_tabs {
            let res = bridge::with_chat_tab(tab.id, || tab.plan.commit());
            if result.is_ok() {
                result = res;
            }
        }
        let code_res = code.commit();
        if result.is_ok() {
            result = code_res;
        }
        result
    }
}

/// Prepare every open chat tab in registry order and then the CODE context.
/// No worker is stopped and no session is removed by this function.
fn prepare_quit_transaction(
    registry: &TabRegistry,
    code_config: &Arc<dyn TuiContext>,
    kind: QuitKind,
) -> Result<QuitPreparation> {
    let tabs = registry
        .chat_tabs
        .iter()
        .map(|(id, config, _)| (*id, config.clone()))
        .collect::<Vec<_>>();
    let mut chat_tabs = Vec::with_capacity(tabs.len());
    for (id, config) in tabs {
        let plan = bridge::with_chat_tab(id, || config.plan_quit(kind))?;
        if plan.is_cancelled() {
            return Ok(QuitPreparation::Cancel);
        }
        chat_tabs.push(ChatQuitPlan { id, plan });
    }

    let code_plan = code_config.plan_quit(kind)?;
    if code_plan.is_cancelled() {
        return Ok(QuitPreparation::Cancel);
    }
    Ok(QuitPreparation::Commit(Box::new(QuitTransaction {
        chat_tabs,
        code: code_plan,
    })))
}

/// Applies the runner's cancellation/error contract at the same production seam used by
/// the action loop. In particular, a cancelled request becomes retryable without touching
/// any worker or committing any of the plans prepared so far.
fn prepare_quit_request(
    registry: &TabRegistry,
    code_config: &Arc<dyn TuiContext>,
    kind: QuitKind,
    handle: &TuiHandle,
) -> Result<QuitPreparation> {
    let preparation = prepare_quit_transaction(registry, code_config, kind);
    if matches!(preparation, Ok(QuitPreparation::Cancel) | Err(_)) {
        ui_port::reset_quit_request();
        handle.reset_quit_request();
    }
    preparation
}

fn send_quit_request(action_tx: &UnboundedSender<UserAction>, kind: QuitKind) -> bool {
    action_tx.send(UserAction::QuitWithKind(kind)).is_ok()
}

/// Polls the background-request latch without shutting down the UI while preparation is
/// still cancellable. Returns false only when the action channel has closed.
fn poll_background_quit(app: &mut TuiApp, action_tx: &UnboundedSender<UserAction>) -> bool {
    if ui_port::quit_requested() && !app.quit_requested {
        app.quit_requested = true;
        return send_quit_request(action_tx, QuitKind::Ask);
    }
    true
}

/// Builds a fresh CHAT tab context from `base`, optionally opening `session_name`,
/// and applies `start.agent` when starting a fresh (not loaded from disk) session.
fn create_chat_tab_context(
    base: &Arc<dyn TuiContext>,
    session_name: Option<&str>,
) -> Result<Arc<dyn TuiContext>> {
    let tab_config = base.fork_chat_tab();
    let mut loaded_existing = false;
    if let Some(name) = session_name {
        loaded_existing = tab_config.session_file_exists(name);
        tab_config.use_session(Some(name))?;
    }
    if !loaded_existing {
        tab_config.apply_start_agent()?;
    }
    Ok(tab_config)
}

const FRAME_POLL: Duration = Duration::from_millis(16);
const STATUS_REFRESH: Duration = Duration::from_millis(500);

struct RunnerCoordinator {
    registry: Arc<RwLock<TabRegistry>>,
    workers: Vec<ChatTabWorker>,
    code_worker: CodeWorker,
    code_config: Arc<dyn TuiContext>,
    handle: TuiHandle,
    action_tx: UnboundedSender<UserAction>,
    services: TuiServices,
    next_tab_id: ChatTabId,
    tab1_needs_start: bool,
}

async fn run_tab_worker_loop(
    mut rx: UnboundedReceiver<TabWork>,
    id: ChatTabId,
    worker_cfg: Arc<dyn TuiContext>,
    worker_abort: AbortSignal,
    worker_busy: Arc<AtomicBool>,
    handle: TuiHandle,
    action_tx: UnboundedSender<UserAction>,
) {
    while let Some(work) = rx.recv().await {
        run_tab_work(
            work,
            id,
            &worker_cfg,
            &worker_abort,
            &worker_busy,
            &handle,
            &action_tx,
        )
        .await;
    }
}

async fn run_tab_work(
    work: TabWork,
    id: ChatTabId,
    worker_cfg: &Arc<dyn TuiContext>,
    worker_abort: &AbortSignal,
    worker_busy: &Arc<AtomicBool>,
    handle: &TuiHandle,
    action_tx: &UnboundedSender<UserAction>,
) {
    match work {
        TabWork::OpenFiles => {
            worker_abort.reset();
            if let Err(err) = worker_cfg.manage_attachments(worker_abort.clone()).await {
                render_error(err);
            }
        }
        TabWork::Submit(line) => {
            worker_abort.reset();
            mascot::set_mood(mascot::Eye::Open);
            worker_busy.store(true, Ordering::SeqCst);
            handle.set_busy(CircuitId::Chat(id), true);
            let result = worker_cfg
                .run_repl_command_flow(worker_abort.clone(), &line)
                .await;
            let flow = match result {
                Ok(flow) => Some(flow),
                Err(err) => {
                    if worker_abort.aborted_ctrlc()
                        && err.to_string().to_lowercase().starts_with("aborted")
                    {
                        say!(Dim, "Interrupted.");
                    } else {
                        render_error(err);
                        show!();
                    }
                    None
                }
            };
            worker_busy.store(false, Ordering::SeqCst);
            handle.set_busy(CircuitId::Chat(id), false);
            if let Some(flow) = flow {
                send_quit_action(action_tx, flow);
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Passes the CODE worker handles explicitly without allocating a wrapper struct per task"
)]
async fn run_code_worker_loop(
    mut rx: UnboundedReceiver<CodeWork>,
    config: Arc<dyn TuiContext>,
    worker_abort: AbortSignal,
    worker_busy: Arc<AtomicBool>,
    registry: Arc<RwLock<TabRegistry>>,
    handle: TuiHandle,
    action_tx: UnboundedSender<UserAction>,
    harness: Arc<dyn TuiHarness>,
) {
    while let Some(work) = rx.recv().await {
        run_code_work(
            work,
            &config,
            &worker_abort,
            &worker_busy,
            &registry,
            &handle,
            &action_tx,
            &harness,
        )
        .await;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Passes the CODE worker handles explicitly without allocating a wrapper struct per task"
)]
async fn run_code_work(
    work: CodeWork,
    config: &Arc<dyn TuiContext>,
    worker_abort: &AbortSignal,
    worker_busy: &Arc<AtomicBool>,
    registry: &Arc<RwLock<TabRegistry>>,
    handle: &TuiHandle,
    action_tx: &UnboundedSender<UserAction>,
    harness: &Arc<dyn TuiHarness>,
) {
    match work {
        CodeWork::OpenFiles => {
            worker_abort.reset();
            if let Err(err) = config.manage_attachments(worker_abort.clone()).await {
                render_error(err);
            }
        }
        CodeWork::EnterDev { from_chat_tab } => {
            worker_abort.reset();
            mascot::set_mood(mascot::Eye::Open);
            worker_busy.store(true, Ordering::SeqCst);
            handle.set_busy(CircuitId::Design, true);
            run_code_enter_dev(
                config,
                worker_abort,
                registry,
                handle,
                harness,
                from_chat_tab,
            )
            .await;
            worker_busy.store(false, Ordering::SeqCst);
            handle.set_busy(CircuitId::Design, false);
        }
        CodeWork::FirstMessage(text) => {
            worker_abort.reset();
            mascot::set_mood(mascot::Eye::Open);
            worker_busy.store(true, Ordering::SeqCst);
            handle.set_busy(CircuitId::Design, true);
            if let Err(err) = config.send_message(worker_abort.clone(), &text).await {
                render_error(err);
            }
            show!();
            worker_busy.store(false, Ordering::SeqCst);
            handle.set_busy(CircuitId::Design, false);
        }
        CodeWork::Submit(line) => {
            run_code_submit(config, worker_abort, worker_busy, handle, action_tx, &line).await;
        }
    }
}

fn remove_chat_tab_from_registry(reg: &mut TabRegistry, id: ChatTabId) {
    let Some(rpos) = reg.chat_tabs.iter().position(|(tid, _, _)| *tid == id) else {
        return;
    };
    reg.chat_tabs.remove(rpos);
    if reg.active_chat_tab == id {
        let next_idx = rpos.saturating_sub(1).min(reg.chat_tabs.len() - 1);
        reg.active_chat_tab = reg.chat_tabs[next_idx].0;
    }
}

fn send_quit_action(action_tx: &UnboundedSender<UserAction>, flow: TuiFlow) {
    if let Some(action) = quit_action_for_flow(flow) {
        // The coordinator owns shutdown; a quit-requesting worker
        // remains alive until the committed transaction stops it.
        let _ = action_tx.send(action);
    }
}

fn start_first_chat_tab(registry: &Arc<RwLock<TabRegistry>>) {
    let Some(tab1_cfg) = registry.read().config_for(FIRST_CHAT_TAB) else {
        return;
    };
    let _ = tab1_cfg.apply_start();
    bridge::with_chat_tab(FIRST_CHAT_TAB, || {
        tab1_cfg.replay_non_empty_session(false);
    });
}

fn refresh_status_if_unlocked(
    registry: &Arc<RwLock<TabRegistry>>,
    harness: &dyn TuiHarness,
    app: &mut TuiApp,
) {
    let Some(reg) = registry.try_read() else {
        return;
    };
    if let Some(snapshot) = try_read_status_snapshot(&reg, harness) {
        app.set_status(snapshot);
    } else {
        let active = reg.active_config();
        refresh_settings_into_status(&*active, harness, &mut app.status);
        app.status.is_dev = reg.is_dev;
        app.status.chat_tab_titles = reg.chat_tab_titles();
    }
    let active = reg.active_config();
    if let Some(tui) = active.settings().tui.try_read() {
        app.input
            .set_style(EditStyle::from_config(&tui.keybindings));
    }
}

impl RunnerCoordinator {
    fn handle_submit(&self, target: CircuitId, line: String) {
        let CircuitId::Chat(cur_id) = target else {
            self.code_worker.send(CodeWork::Submit(line));
            return;
        };
        if let Some(worker) = self.workers.iter().find(|w| w.id == cur_id) {
            worker.send(TabWork::Submit(line));
        } else {
            self.handle.set_busy(target, false);
        }
    }

    fn handle_open_files(&self, target: CircuitId) {
        match target {
            CircuitId::Chat(id) => self.open_chat_tab_files(id),
            _ if self.code_worker.is_busy() => {
                self.handle.notice(
                    "Wait for the current turn to finish (or Ctrl+C) before managing files",
                );
            }
            _ => self.code_worker.send(CodeWork::OpenFiles),
        }
    }

    fn open_chat_tab_files(&self, id: ChatTabId) {
        let Some(worker) = self.workers.iter().find(|w| w.id == id) else {
            return;
        };
        if worker.is_busy() {
            self.handle
                .notice("Wait for the current reply to finish (or Ctrl+C) before managing files");
        } else {
            worker.send(TabWork::OpenFiles);
        }
    }

    fn handle_new_chat_tab(&mut self, opt_arg: Option<String>) {
        let active_id = self.registry.read().active_chat_tab;
        if let Some(arg) = opt_arg.as_deref() {
            if let Some(existing_id) = self.registry.read().find_open_session(arg) {
                self.registry.write().active_chat_tab = existing_id;
                self.handle.select_chat_tab(existing_id);
                self.handle.notice(format!("Switched to open tab: {arg}"));
                return;
            }
            if let Ok(index) = arg.parse::<usize>()
                && index >= 1
                && index <= self.workers.len()
                && !self.workers[0].config.session_file_exists(arg)
            {
                let target_id = self.workers[index - 1].id;
                self.registry.write().active_chat_tab = target_id;
                self.handle.select_chat_tab(target_id);
                return;
            }
        }
        let tab_config = match create_chat_tab_context(&self.workers[0].config, opt_arg.as_deref())
        {
            Ok(cfg) => cfg,
            Err(err) => {
                self.handle
                    .error(CircuitId::Chat(active_id), format!("{err:#}"));
                return;
            }
        };
        let new_id = self.next_tab_id;
        self.next_tab_id += 1;
        let title = tab_config.tab_title();
        let tab_abort = create_abort_signal();
        let worker = match ChatTabWorker::spawn(
            new_id,
            tab_config.clone(),
            tab_abort.clone(),
            self.handle.clone(),
            self.action_tx.clone(),
        ) {
            Ok(w) => w,
            Err(err) => {
                self.handle
                    .error(CircuitId::Chat(active_id), format!("{err:#}"));
                return;
            }
        };
        self.workers.push(worker);
        {
            let mut reg = self.registry.write();
            reg.chat_tabs.push((new_id, tab_config.clone(), tab_abort));
            reg.active_chat_tab = new_id;
        }
        self.handle.add_chat_tab(new_id, title, true);
        bridge::with_chat_tab(new_id, || {
            if let Some(name) = opt_arg.as_deref() {
                say!(Done, "Session: {name}.");
                tab_config.replay_non_empty_session(false);
            } else {
                say!(Done, "New chat tab.");
            }
        });
    }

    async fn handle_close_chat_tab(&mut self, id: ChatTabId) {
        if self.workers.len() <= 1 {
            self.handle
                .notice("Last chat tab — use :new to reset or :exit to quit");
            return;
        }
        let Some(pos) = self.workers.iter().position(|w| w.id == id) else {
            return;
        };
        let worker = self.workers.remove(pos);
        let tab_config = worker.stop(&self.handle).await;
        if tab_config.session_will_prompt_on_exit() {
            self.registry.write().active_chat_tab = id;
            self.handle.select_chat_tab(id);
        }
        let exit_cfg = tab_config.clone();
        let exit_res = tokio::task::spawn_blocking(move || {
            bridge::with_chat_tab(id, || exit_cfg.exit_session())
        })
        .await;
        if let Ok(Err(err)) = exit_res {
            log::warn!("Failed to close session for tab {id}: {err:#}");
        }
        {
            let mut reg = self.registry.write();
            remove_chat_tab_from_registry(&mut reg, id);
        }
        self.handle.remove_chat_tab(id);
    }

    fn spawn_plain_command(&self, target: CircuitId, line: String) {
        let cfg = match target {
            CircuitId::Chat(cur_id) => self
                .registry
                .read()
                .config_for(cur_id)
                .unwrap_or_else(|| self.code_config.clone()),
            _ => self.code_config.clone(),
        };
        let cmd_handle = self.handle.clone();
        let cmd_action_tx = self.action_tx.clone();
        tokio::task::spawn_blocking(move || {
            let run = || {
                bridge::with_command_mode(|| cfg.run_plain_command(create_abort_signal(), &line))
            };
            let res = match target {
                CircuitId::Chat(cur_id) => bridge::with_chat_tab(cur_id, run),
                _ => run(),
            };
            match res {
                Ok(flow) => {
                    send_quit_action(&cmd_action_tx, flow);
                }
                Err(err) => {
                    let first = err
                        .to_string()
                        .lines()
                        .next()
                        .unwrap_or("Command failed")
                        .to_string();
                    cmd_handle.notice(first);
                }
            }
        });
    }

    fn switch_back_to_chat(&mut self) {
        if self.code_worker.is_busy() {
            self.handle
                .notice("Spec turn in progress — press Ctrl+C before switching to :chat");
            return;
        }
        let usage = self.code_config.dev_usage_snapshot();
        self.services.harness.record_repo_state();
        if let Err(err) = self.code_config.set_working_mode_repl() {
            self.handle.notice(format!("{err}"));
            return;
        }
        self.handle.clear(CircuitId::Design);
        self.handle.set_busy(CircuitId::Design, false);
        let active_id = {
            let mut reg = self.registry.write();
            reg.is_dev = false;
            reg.active_chat_tab
        };
        if self.tab1_needs_start {
            self.tab1_needs_start = false;
            start_first_chat_tab(&self.registry);
        }
        self.handle.select_chat_tab(active_id);
        self.handle.notice(format!(
            "Switched back to CHAT mode. CODE usage: {:.1}k/{:.1}k tok ~${:.3}",
            usage.input_tokens as f64 / 1000.0,
            usage.output_tokens as f64 / 1000.0,
            usage.cost_usd
        ));
    }

    fn handle_command(&mut self, target: CircuitId, line: String) {
        let parsed = parse_command(&line);
        // UI / inspection / config / control commands run immediately in parallel,
        // even while an LLM turn is streaming, and never pollute the chat buffer.
        if is_concurrent_plain_command(&line) {
            self.spawn_plain_command(target, line);
            return;
        }
        let CircuitId::Chat(cur_id) = target else {
            // Leaving CODE mode returns directly to the active CHAT tab with all tabs intact.
            if matches!(parsed, Some((":chat", None))) {
                self.switch_back_to_chat();
            } else if self.code_worker.is_busy() {
                let cmd_name = parsed.map_or(line.as_str(), |(c, _)| c);
                self.handle.notice(format!(
                    "Wait for the current turn to finish (or Ctrl+C) before running {cmd_name}"
                ));
            } else {
                self.code_worker.send(CodeWork::Submit(line));
            }
            return;
        };
        // Entering CODE mode from CHAT keeps all open chat tabs alive.
        if matches!(parsed, Some((":code", None))) {
            if self.code_worker.is_busy() {
                self.handle
                    .notice("CODE mode is busy — wait a moment or press Ctrl+C");
            } else {
                self.code_worker.send(CodeWork::EnterDev {
                    from_chat_tab: cur_id,
                });
            }
            return;
        }
        // Switching to a session that is already open in another tab jumps to it.
        if let Some((cmd, Some(name))) = parsed
            && canonical_command(cmd) == ":session"
        {
            let trimmed = name.trim();
            if let Some(other_id) = self.registry.read().find_open_session(trimmed)
                && other_id != cur_id
            {
                self.registry.write().active_chat_tab = other_id;
                self.handle.select_chat_tab(other_id);
                self.handle
                    .notice(format!("Switched to open tab: {trimmed}"));
                return;
            }
        }
        if let Some(worker) = self.workers.iter().find(|w| w.id == cur_id) {
            if worker.is_busy() {
                let cmd_name = parsed.map_or(line.as_str(), |(c, _)| c);
                self.handle.notice(format!(
                    "Wait for the current reply to finish (or Ctrl+C) before running {cmd_name}"
                ));
            } else {
                worker.send(TabWork::Submit(line));
            }
        }
    }
}

fn spawn_model_sync_thread(config: &Arc<dyn TuiContext>, services: &TuiServices) -> Result<()> {
    if !config.settings().run.read().sync_on_startup {
        return Ok(());
    }
    let settings = config.settings().clone();
    let sync_models = services.sync_models.clone();
    std::thread::Builder::new()
        .name("penpen-sync-models".into())
        .spawn(move || {
            bridge::set_current_chat_tab(Some(FIRST_CHAT_TAB));
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .on_thread_start(|| bridge::set_current_chat_tab(Some(FIRST_CHAT_TAB)))
                .build()
            else {
                log::warn!("Unable to start the model sync thread");
                return;
            };
            runtime.block_on(async move {
                if let Err(err) = sync_models(settings).await {
                    log::warn!("Could not sync the models: {err:#}");
                }
            });
        })?;
    Ok(())
}

async fn enter_initial_code_mode(
    code_config: &Arc<dyn TuiContext>,
    registry: &Arc<RwLock<TabRegistry>>,
    handle: &TuiHandle,
    has_first_message: bool,
) -> bool {
    let mut startup_ok = true;
    handle.set_busy(CircuitId::Design, true);
    if let Err(err) = code_config.enter_dev_mode().await {
        render_error(err);
        startup_ok = false;
    } else if code_config.is_dev() {
        registry.write().is_dev = true;
        handle.select_circuit(CircuitId::Design);
        if let Err(err) = code_config.resume_plan_if_needed() {
            render_error(err);
        }
        if let Err(err) = code_config.resume_build_if_needed() {
            render_error(err);
        }
    } else if has_first_message {
        say!(
            Warning,
            "CODE mode was not started, so your message was not sent."
        );
        startup_ok = false;
    }
    handle.set_busy(CircuitId::Design, false);
    startup_ok
}

impl RunnerCoordinator {
    async fn run_action_loop(
        &mut self,
        action_rx: &mut UnboundedReceiver<UserAction>,
    ) -> Option<Box<QuitTransaction>> {
        while let Some(action) = action_rx.recv().await {
            match action {
                UserAction::QuitWithKind(kind) => {
                    let registry_snapshot = self.registry.read().clone();
                    match prepare_quit_request(
                        &registry_snapshot,
                        &self.code_config,
                        kind,
                        &self.handle,
                    ) {
                        Ok(QuitPreparation::Commit(transaction)) => return Some(transaction),
                        Ok(QuitPreparation::Cancel) => continue,
                        Err(err) => self
                            .handle
                            .error(CircuitId::Design, format!("Quit failed: {err:#}")),
                    }
                }
                UserAction::OpenFiles { target } => self.handle_open_files(target),
                UserAction::NewChatTab(opt_arg) => self.handle_new_chat_tab(opt_arg),
                UserAction::CloseChatTab(id) => self.handle_close_chat_tab(id).await,
                UserAction::Command { target, line } => self.handle_command(target, line),
                UserAction::Submit { target, line } => self.handle_submit(target, line),
            }
        }
        None
    }
}

fn show_startup_banner(enter_code: bool, tab1_config: &Arc<dyn TuiContext>) {
    let welcome = format!("Welcome to PenPen {}", env!("CARGO_PKG_VERSION"));
    if enter_code {
        ui_port::mascot_hello(&["", &welcome, "Type \":help\" for help."]);
    } else {
        bridge::with_chat_tab(FIRST_CHAT_TAB, || {
            ui_port::mascot_hello(&["", &welcome, "Type \":help\" for help."]);
            tab1_config.replay_non_empty_session(true);
        });
    }
}

fn dispatch_first_message(
    coord: &RunnerCoordinator,
    tab1_config: &Arc<dyn TuiContext>,
    text: String,
) {
    if coord.registry.read().is_dev {
        let summary = coord.code_config.input_summary(&text);
        coord.handle.user_message(CircuitId::Design, summary);
        coord.code_worker.send(CodeWork::FirstMessage(text));
    } else {
        let summary = tab1_config.input_summary(&text);
        coord
            .handle
            .user_message(CircuitId::Chat(FIRST_CHAT_TAB), summary);
        coord.workers[0].send(TabWork::Submit(text));
    }
}

async fn finish_runner_shutdown(
    coord: RunnerCoordinator,
    tui_thread: std::thread::JoinHandle<Result<()>>,
    quit_transaction: Option<Box<QuitTransaction>>,
) -> Result<()> {
    coord.code_worker.stop(&coord.handle).await;
    if coord.code_config.is_dev() {
        coord.services.harness.stop_lanes();
        coord.services.harness.record_repo_state();
    }
    // Stop every worker before the first save or session removal.
    for worker in coord.workers {
        let _ = worker.stop(&coord.handle).await;
    }
    let exit_result: Result<()> = if let Some(transaction) = quit_transaction {
        match tokio::task::spawn_blocking(move || transaction.commit()).await {
            Ok(res) => res,
            Err(err) => Err(err.into()),
        }
    } else {
        Ok(())
    };
    coord.handle.shutdown();
    if let Ok(Err(err)) = tui_thread.join() {
        log::warn!("TUI thread exited with error: {err}");
    }
    exit_result
}

pub async fn run(
    config: Arc<dyn TuiContext>,
    enter_code: bool,
    first_message: Option<String>,
    services: TuiServices,
) -> Result<()> {
    let code_abort = create_abort_signal();
    let mut config_watcher = Some((services.start_watcher)(config.settings()));
    let (handle, event_rx, _ui_guard) = activate(services.harness.clone());
    let (action_tx, mut action_rx) = unbounded_channel::<UserAction>();

    let (tab1_config, code_config, tab1_needs_start) = if enter_code {
        (config.fork_chat_tab(), config.clone(), true)
    } else {
        (config.clone(), config.fork_code_context(), false)
    };
    let tab1_abort = create_abort_signal();
    let tab1_title = tab1_config.tab_title();
    let registry = Arc::new(RwLock::new(TabRegistry {
        is_dev: false,
        active_chat_tab: FIRST_CHAT_TAB,
        code_config: code_config.clone(),
        chat_tabs: vec![(FIRST_CHAT_TAB, tab1_config.clone(), tab1_abort.clone())],
    }));
    let workers = vec![ChatTabWorker::spawn(
        FIRST_CHAT_TAB,
        tab1_config.clone(),
        tab1_abort,
        handle.clone(),
        action_tx.clone(),
    )?];
    let code_worker = CodeWorker::spawn(
        code_config.clone(),
        code_abort.clone(),
        registry.clone(),
        handle.clone(),
        action_tx.clone(),
        services.harness.clone(),
    )?;

    let initial_style = EditStyle::from_config(&config.settings().tui.read().keybindings);
    let initial_prefs = load_initial_display_prefs(&*config, &*services.load_ui_prefs);
    let initial_status = read_status_snapshot(&registry.read(), &*services.harness);
    let (t_reg, t_abort, t_tx, t_svc) = (
        registry.clone(),
        code_abort.clone(),
        action_tx.clone(),
        services.clone(),
    );
    let tui_thread = std::thread::Builder::new()
        .name("penpen-tui".into())
        .spawn(move || {
            run_ui_thread(
                t_reg,
                t_abort,
                event_rx,
                t_tx,
                initial_style,
                initial_prefs,
                initial_status,
                tab1_title,
                t_svc,
            )
        })?;

    show_startup_banner(enter_code, &tab1_config);
    spawn_model_sync_thread(&config, &services)?;
    let startup_ok = if enter_code {
        enter_initial_code_mode(&code_config, &registry, &handle, first_message.is_some()).await
    } else {
        true
    };
    let mut coord = RunnerCoordinator {
        registry,
        workers,
        code_worker,
        code_config: code_config.clone(),
        handle,
        action_tx,
        services: services.clone(),
        next_tab_id: FIRST_CHAT_TAB + 1,
        tab1_needs_start,
    };
    if startup_ok && let Some(text) = first_message {
        dispatch_first_message(&coord, &tab1_config, text);
    }
    let quit_transaction = coord.run_action_loop(&mut action_rx).await;
    let exit_result = finish_runner_shutdown(coord, tui_thread, quit_transaction).await;
    drop(_ui_guard);
    drop(config_watcher.take());
    services
        .harness
        .print_exit_summaries(code_config.settings(), &|| code_config.take_chat_log_dir());
    exit_result
}

fn load_initial_display_prefs(
    config: &dyn TuiContext,
    load_ui_prefs: &dyn Fn() -> StoredUiPrefs,
) -> DisplayPrefs {
    let ui_state = load_ui_prefs();
    let display = config.settings().display.read();
    DisplayPrefs {
        show_thinking: ui_state.show_thinking.unwrap_or(display.show_thinking),
        show_tools: ui_state.show_tools.unwrap_or(display.show_tools),
        show_progress: ui_state.show_progress.unwrap_or(true),
        split: ui_state.split.unwrap_or(false),
        mouse: ui_state.mouse.unwrap_or(true),
    }
}

fn persist_display_prefs_diff(
    config: &dyn TuiContext,
    save_ui_prefs: &dyn Fn(StoredUiPrefs) -> Result<()>,
    before: DisplayPrefs,
    after: DisplayPrefs,
) {
    if before == after {
        return;
    }
    let mut patch = StoredUiPrefs::default();
    if before.show_thinking != after.show_thinking {
        config.settings().display.write().show_thinking = after.show_thinking;
        patch.show_thinking = Some(after.show_thinking);
    }
    if before.show_tools != after.show_tools {
        config.settings().display.write().show_tools = after.show_tools;
        patch.show_tools = Some(after.show_tools);
    }
    if before.show_progress != after.show_progress {
        patch.show_progress = Some(after.show_progress);
    }
    if before.split != after.split {
        patch.split = Some(after.split);
    }
    if before.mouse != after.mouse {
        patch.mouse = Some(after.mouse);
    }
    if let Err(err) = save_ui_prefs(patch) {
        log::warn!("Failed to persist UI display preferences: {err:#}");
    }
}

fn drain_tui_events(
    event_rx: &mut UnboundedReceiver<TuiEvent>,
    terminal: &mut TuiTerminal,
    registry: &Arc<RwLock<TabRegistry>>,
    app: &mut TuiApp,
) -> Result<bool> {
    let mut need_status_refresh = false;
    while let Ok(evt) = event_rx.try_recv() {
        match evt {
            TuiEvent::Suspend { ready, resume } => {
                terminal.suspend()?;
                let _ = ready.send(());
                let _ = resume.recv();
                terminal.resume()?;
                need_status_refresh = true;
            }
            other => {
                let sync_tab = matches!(
                    other,
                    TuiEvent::AddChatTab { .. }
                        | TuiEvent::RemoveChatTab { .. }
                        | TuiEvent::SelectChatTab { .. }
                );
                if sync_tab
                    || matches!(
                        other,
                        TuiEvent::StreamEnd { .. }
                            | TuiEvent::Busy { busy: false, .. }
                            | TuiEvent::Show { .. }
                            | TuiEvent::SelectCircuit { .. }
                    )
                {
                    need_status_refresh = true;
                }
                app.apply_event(other);
                if sync_tab {
                    registry.write().active_chat_tab = app.active_chat_tab;
                }
            }
        }
    }
    Ok(need_status_refresh)
}

struct UiLoopCtx<'a> {
    registry: &'a Arc<RwLock<TabRegistry>>,
    code_abort: &'a AbortSignal,
    action_tx: &'a UnboundedSender<UserAction>,
    services: &'a TuiServices,
    terminal: &'a mut TuiTerminal,
    app: &'a mut TuiApp,
    last_status: &'a mut Instant,
}

impl UiLoopCtx<'_> {
    fn handle_complete(&mut self, active_cfg: &dyn TuiContext) {
        let Some((line, byte_pos)) = self.app.input.completion_query() else {
            return;
        };
        let candidates = active_cfg.complete_line(line, byte_pos).unwrap_or_else(|| {
            self.app
                .input
                .fallback_completions(self.app.status.flags, &*self.services.complete_inline_path)
        });
        self.app.input.set_completions(candidates);
        if self.app.input.completion.is_none()
            && self.app.input.has_active_at_mention()
            && let Some((line, byte_pos)) = self.app.input.completion_query()
        {
            let next = (self.services.complete_at_mention)(line, byte_pos).unwrap_or_default();
            self.app.input.set_completions_live(next);
        }
    }

    fn handle_app_command(&mut self, active_cfg: &dyn TuiContext, cmd: AppCommand) -> bool {
        match cmd {
            AppCommand::None => {}
            AppCommand::Submit(line) => {
                let target = self.app.submit_target();
                let _ = self.action_tx.send(UserAction::Submit { target, line });
            }
            AppCommand::Command(line) => {
                let target = self.app.submit_target();
                let _ = self.action_tx.send(UserAction::Command { target, line });
            }
            AppCommand::Complete => self.handle_complete(active_cfg),
            AppCommand::LiveComplete => {
                if let Some((line, byte_pos)) = self.app.input.completion_query() {
                    let candidates =
                        (self.services.complete_at_mention)(line, byte_pos).unwrap_or_default();
                    self.app.input.set_completions_live(candidates);
                } else {
                    self.app.input.completion = None;
                }
            }
            AppCommand::OpenFiles => {
                let target = self.app.submit_target();
                let _ = self.action_tx.send(UserAction::OpenFiles { target });
            }
            AppCommand::OpenEditor => {
                open_input_in_editor(active_cfg, self.services, self.terminal, self.app);
                *self.last_status = Instant::now();
            }
            AppCommand::Abort => {
                if self.app.status.is_dev {
                    self.services.harness.trigger_global_abort(self.code_abort);
                } else if let Some(sig) = self.registry.read().abort_for(self.app.active_chat_tab) {
                    sig.set_ctrlc();
                }
            }
            AppCommand::Quit => {
                // Keep the request cancellable: Escape must not abort CODE work.
                if !send_quit_request(self.action_tx, QuitKind::Ask) {
                    return false;
                }
            }
            AppCommand::ToggleMouse(enabled) => {
                let _ = self.terminal.set_mouse(enabled);
            }
            AppCommand::SetAutoMode(mode) => {
                active_cfg.settings().set_auto_mode(mode);
            }
            AppCommand::Copy(text) => {
                if let Err(err) = (self.services.copy_text)(&text) {
                    self.app.set_notice(format!("Copy failed: {err}"));
                }
            }
            AppCommand::NewChatTab(arg) => {
                let _ = self.action_tx.send(UserAction::NewChatTab(arg));
            }
            AppCommand::CloseChatTab(id) => {
                let _ = self.action_tx.send(UserAction::CloseChatTab(id));
            }
            AppCommand::SelectChatTab(id) => {
                self.registry.write().active_chat_tab = id;
                if let Some(snapshot) =
                    try_read_status_snapshot(&self.registry.read(), &*self.services.harness)
                {
                    self.app.set_status(snapshot);
                    *self.last_status = Instant::now();
                }
            }
        }
        true
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "worker runner helper forwards services and tab state"
)]
fn run_ui_thread(
    registry: Arc<RwLock<TabRegistry>>,
    code_abort: AbortSignal,
    mut event_rx: UnboundedReceiver<TuiEvent>,
    action_tx: UnboundedSender<UserAction>,
    initial_style: EditStyle,
    initial_prefs: DisplayPrefs,
    initial_status: StatusSnapshot,
    initial_tab_title: String,
    services: TuiServices,
) -> Result<()> {
    let mut terminal = TuiTerminal::enter(initial_prefs.mouse)?;
    let mut app = TuiApp::new(
        initial_style,
        initial_prefs.show_thinking,
        initial_prefs.mouse,
    );
    app.input.set_history_file(services.history_file.clone());
    app.extract_at_mentions = services.extract_at_mentions.clone();
    if let Some(first) = app.chat_tab_mut(FIRST_CHAT_TAB) {
        first.title = initial_tab_title;
    }
    app.status = initial_status;
    app.apply_display_prefs(initial_prefs);
    app.trigger_mascot_speech(mascot::SpeechTrigger::Startup, Instant::now());
    let mut last_status = Instant::now();

    while !app.should_quit {
        let need_status_refresh =
            drain_tui_events(&mut event_rx, &mut terminal, &registry, &mut app)?;
        if app.should_quit || !poll_background_quit(&mut app, &action_tx) {
            break;
        }
        for (target, line) in app.take_ready_pending_inputs() {
            let _ = action_tx.send(UserAction::Submit { target, line });
        }
        if need_status_refresh || last_status.elapsed() >= STATUS_REFRESH {
            refresh_status_if_unlocked(&registry, &*services.harness, &mut app);
            last_status = Instant::now();
        }
        app.tick_drag_scroll(Instant::now());
        terminal
            .terminal_mut()
            .draw(|frame| view::draw(frame, &mut app))?;
        if !event::poll(FRAME_POLL)? {
            continue;
        }
        let cmd = match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let prefs_before = app.display_prefs();
                let cmd = app.handle_key(key);
                let active_cfg = registry.read().active_config();
                persist_display_prefs_diff(
                    &*active_cfg,
                    &*services.save_ui_prefs,
                    prefs_before,
                    app.display_prefs(),
                );
                Some((active_cfg, cmd))
            }
            Event::Paste(text) => {
                app.handle_paste(&text);
                None
            }
            Event::Mouse(mouse) => {
                let prefs_before = app.display_prefs();
                let cmd = app.handle_mouse(mouse);
                let active_cfg = registry.read().active_config();
                persist_display_prefs_diff(
                    &*active_cfg,
                    &*services.save_ui_prefs,
                    prefs_before,
                    app.display_prefs(),
                );
                Some((active_cfg, cmd))
            }
            _ => None,
        };
        if let Some((active_cfg, cmd)) = cmd {
            let mut ctx = UiLoopCtx {
                registry: &registry,
                code_abort: &code_abort,
                action_tx: &action_tx,
                services: &services,
                terminal: &mut terminal,
                app: &mut app,
                last_status: &mut last_status,
            };
            if !ctx.handle_app_command(&*active_cfg, cmd) {
                break;
            }
        }
    }

    app.cancel_all_prompts();
    terminal.leave();
    Ok(())
}

fn compact_attachment_names(sources: &[String]) -> Vec<String> {
    if sources.is_empty() {
        return Vec::new();
    }
    let cwd = std::env::current_dir().ok();
    sources
        .iter()
        .map(|src| {
            if let Some(cwd) = &cwd
                && let Ok(rel) = std::path::Path::new(src).strip_prefix(cwd)
            {
                return rel.display().to_string();
            }
            src.clone()
        })
        .collect()
}

fn read_status_snapshot(registry: &TabRegistry, harness: &dyn TuiHarness) -> StatusSnapshot {
    let config = registry.active_config();
    let fields = config.status_fields();
    let settings = config.settings();
    let tui = settings.tui.read();
    let display = settings.display.read();
    let harness_cfg = settings.harness.read();
    let is_dev = registry.is_dev;
    let lane_status = harness.status_snapshot(is_dev);
    StatusSnapshot {
        segments: fields.segments,
        style: tui.status_style.clone(),
        separator: tui.status_separator.clone(),
        palette: display.palette.clone(),
        color: display.highlight && !*NO_COLOR,
        flags: fields.flags,
        is_dev,
        plan_running: lane_status.plan_running,
        build_running: lane_status.build_running,
        review_running: lane_status.review_running,
        reviews_enabled: harness_cfg.reviews_enabled(),
        code_split: harness_cfg.split.clone(),
        progress: lane_status.progress,
        auto_mode: settings.auto_mode(),
        auto_modes: tui.auto_modes.clone(),
        mascot_speech_chance: display.mascot_speech_chance,
        attachments: compact_attachment_names(&fields.attachment_sources),
        chat_tab_titles: registry.chat_tab_titles(),
    }
}

fn try_read_status_snapshot(
    registry: &TabRegistry,
    harness: &dyn TuiHarness,
) -> Option<StatusSnapshot> {
    let config = registry.active_config();
    let fields = config.try_status_fields()?;
    let settings = config.settings();
    let tui = settings.tui.try_read()?;
    let display = settings.display.try_read()?;
    let auto_mode = settings.run.try_read()?.auto_mode;
    let harness_cfg = settings.harness.try_read()?;
    let is_dev = registry.is_dev;
    let lane_status = harness.status_snapshot(is_dev);
    Some(StatusSnapshot {
        segments: fields.segments,
        style: tui.status_style.clone(),
        separator: tui.status_separator.clone(),
        palette: display.palette.clone(),
        color: display.highlight && !*NO_COLOR,
        flags: fields.flags,
        is_dev,
        plan_running: lane_status.plan_running,
        build_running: lane_status.build_running,
        review_running: lane_status.review_running,
        reviews_enabled: harness_cfg.reviews_enabled(),
        code_split: harness_cfg.split.clone(),
        progress: lane_status.progress,
        auto_mode,
        auto_modes: tui.auto_modes.clone(),
        mascot_speech_chance: display.mascot_speech_chance,
        attachments: compact_attachment_names(&fields.attachment_sources),
        chat_tab_titles: registry.chat_tab_titles(),
    })
}

fn refresh_settings_into_status(
    config: &dyn TuiContext,
    harness: &dyn TuiHarness,
    status: &mut StatusSnapshot,
) {
    let settings = config.settings();
    if let Some(display) = settings.display.try_read() {
        status.palette = display.palette.clone();
        status.color = display.highlight && !*NO_COLOR;
        status.mascot_speech_chance = display.mascot_speech_chance;
    }
    if let Some(tui) = settings.tui.try_read() {
        status.style = tui.status_style.clone();
        status.separator = tui.status_separator.clone();
        status.auto_modes = tui.auto_modes.clone();
    }
    if let Some(run) = settings.run.try_read() {
        status.auto_mode = run.auto_mode;
    }
    if let Some(harness_cfg) = settings.harness.try_read() {
        status.reviews_enabled = harness_cfg.reviews_enabled();
        status.code_split = harness_cfg.split.clone();
    }
    let lane_status = harness.status_snapshot(status.is_dev);
    status.plan_running = lane_status.plan_running;
    status.build_running = lane_status.build_running;
    status.review_running = lane_status.review_running;
    status.progress = lane_status.progress;
}

fn open_input_in_editor(
    config: &dyn TuiContext,
    services: &TuiServices,
    terminal: &mut TuiTerminal,
    app: &mut TuiApp,
) {
    let editor = match (services.find_editor)(&config.settings().tui.read()) {
        Ok(cmd) => cmd,
        Err(err) => {
            app.set_notice(format!("Editor unavailable: {err}"));
            return;
        }
    };
    let path = temp_file("-tui-input-", ".md");
    if let Err(err) = std::fs::write(&path, app.input.text()) {
        app.set_notice(format!("Failed to write temp file: {err}"));
        return;
    }
    if let Err(err) = terminal.suspend() {
        let _ = std::fs::remove_file(&path);
        app.set_notice(format!("Failed to suspend TUI: {err}"));
        return;
    }
    let status = std::process::Command::new(&editor).arg(&path).status();
    let _ = terminal.resume();

    match status {
        Ok(st) if st.success() => {
            if let Ok(mut edited) = std::fs::read_to_string(&path) {
                trim_trailing_editor_newline(&mut edited);
                app.input.load_text(&edited);
                app.set_notice("Loaded buffer from editor");
            }
        }
        Ok(st) => {
            app.set_notice(format!("Editor exited with status {st}"));
        }
        Err(err) => {
            app.set_notice(format!("Failed to launch {editor}: {err}"));
        }
    }
    let _ = std::fs::remove_file(&path);
}

fn trim_trailing_editor_newline(text: &mut String) {
    if text.ends_with("\r\n") {
        text.truncate(text.len() - 2);
    } else if text.ends_with('\n') {
        text.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::StoredUiPrefs;
    use super::{
        ChatTabWorker, DisplayPrefs, QuitPreparation, TabRegistry, TabWork, TuiApp, UserAction,
        create_chat_tab_context, load_initial_display_prefs, persist_display_prefs_diff,
        poll_background_quit, prepare_quit_request, quit_action_for_flow, send_quit_request,
        trim_trailing_editor_newline,
    };
    use crate::base::create_abort_signal;
    use crate::domain::client::{Message, MessageContent, MessageRole};
    use crate::domain::session::state::QuitKind;
    use crate::domain::ui_port::{self as ui, recorder};
    use crate::infra::chat::{
        AppContext, Conversation, test_session_store, with_test_sessions_dir,
    };
    use crate::ui::tui::app::AppCommand;
    use crate::ui::tui::bridge::TuiHandle;
    use crate::ui::tui::event::{ChatTabId, FIRST_CHAT_TAB, TuiEvent};
    use crate::ui::tui::input::EditStyle;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    static NEXT_QUIT_RUNNER_DIR: AtomicU64 = AtomicU64::new(0);

    fn quit_runner_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-runner-quit-{label}-{}-{}",
            std::process::id(),
            NEXT_QUIT_RUNNER_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn set_quit_runner_session(
        context: &AppContext,
        name: &str,
        text: Option<&str>,
        save_session: Option<bool>,
        dirty: bool,
    ) {
        let mut conversation = context.conversation.write();
        let mut session = conversation.new_session(Some(name));
        if dirty {
            let current = session.save_session();
            session.set_save_session(Some(!current.unwrap_or(false)));
            session.set_save_session(save_session);
        }
        if let Some(text) = text {
            session.messages_mut().push(Message::new(
                MessageRole::User,
                MessageContent::Text(text.into()),
            ));
        }
        conversation.session = Some(session);
    }

    fn quit_runner_tab(
        name: &str,
        text: Option<&str>,
        save_session: Option<bool>,
        dirty: bool,
    ) -> AppContext {
        let context =
            AppContext::new(Conversation::default().with_session_store(test_session_store()));
        set_quit_runner_session(&context, name, text, save_session, dirty);
        context
    }

    fn quit_runner_registry(
        tabs: Vec<AppContext>,
        code: AppContext,
    ) -> (TabRegistry, std::sync::Arc<dyn super::TuiContext>) {
        let code_ctx = crate::tui_context(code);
        let registry = TabRegistry {
            is_dev: false,
            active_chat_tab: FIRST_CHAT_TAB,
            code_config: code_ctx.clone(),
            chat_tabs: tabs
                .into_iter()
                .enumerate()
                .map(|(index, config)| {
                    (
                        (index + 1) as ChatTabId,
                        crate::tui_context(config),
                        create_abort_signal(),
                    )
                })
                .collect(),
        };
        (registry, code_ctx)
    }

    fn next_quit_action(actions: &mut UnboundedReceiver<UserAction>) -> UserAction {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match actions.try_recv() {
                Ok(action) => return action,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("quit action was not dispatched: {err}"),
            }
        }
    }

    fn assert_ask_quit(action: UserAction) {
        assert!(matches!(action, UserAction::QuitWithKind(QuitKind::Ask)));
    }

    fn apply_events(app: &mut TuiApp, events: &mut UnboundedReceiver<TuiEvent>) {
        while let Ok(event) = events.try_recv() {
            app.apply_event(event);
        }
    }

    fn join_test_worker(mut worker: ChatTabWorker) {
        worker.tx.take();
        if let Some(join) = worker.join.take() {
            join.join().unwrap();
        }
    }

    fn stop_test_worker(worker: ChatTabWorker, handle: &TuiHandle) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(worker.stop(handle));
    }

    /// Drives the real plain-command flow and its production action conversion, then the
    /// same coordinator preparation helper used by the runner action loop.
    fn prepare_plain_quit(
        command: &str,
        config: &AppContext,
        registry: &TabRegistry,
        code: &std::sync::Arc<dyn super::TuiContext>,
        handle: &TuiHandle,
        answers: &[&str],
    ) -> QuitPreparation {
        let (action_tx, mut action_rx) = unbounded_channel();
        let mut prepared = None;
        recorder::record(answers, || {
            let flow = crate::tui_context(config.clone())
                .run_plain_command(create_abort_signal(), command)
                .unwrap();
            let action = quit_action_for_flow(flow).unwrap();
            action_tx.send(action).unwrap();
            let kind = match next_quit_action(&mut action_rx) {
                UserAction::QuitWithKind(kind) => kind,
                _ => panic!("plain command dispatched a non-quit action"),
            };
            prepared = Some(prepare_quit_request(registry, code, kind, handle).unwrap());
        });
        prepared.unwrap()
    }

    #[test]
    fn persist_display_prefs_diff_only_writes_changed_toggles_and_reloads() {
        let saved = std::cell::RefCell::new(StoredUiPrefs::default());
        let ctx = crate::tui_context(AppContext::default());
        let before = DisplayPrefs {
            show_thinking: true,
            show_tools: true,
            show_progress: true,
            split: false,
            mouse: true,
        };
        let after = DisplayPrefs {
            show_thinking: false,
            show_tools: false,
            ..before
        };

        persist_display_prefs_diff(
            &*ctx,
            &|patch| {
                *saved.borrow_mut() = patch;
                Ok(())
            },
            before,
            after,
        );
        assert!(!ctx.settings().display.read().show_thinking);
        assert!(!ctx.settings().display.read().show_tools);

        let saved_val = *saved.borrow();
        assert_eq!(saved_val.show_thinking, Some(false));
        assert_eq!(saved_val.show_tools, Some(false));
        assert_eq!(saved_val.show_progress, None);
        assert_eq!(saved_val.split, None);
        assert_eq!(saved_val.mouse, None);

        let reloaded =
            load_initial_display_prefs(&*crate::tui_context(AppContext::default()), &|| saved_val);
        assert_eq!(reloaded, after);
    }

    #[test]
    fn trims_unix_and_windows_trailing_newline_without_truncating_text() {
        for (input, expected) in [
            ("hello\n", "hello"),
            ("hello\r\n", "hello"),
            ("é\n", "é"),
            ("\n", ""),
            ("\r\n", ""),
            ("a\nb\n", "a\nb"),
            ("no newline", "no newline"),
            ("", ""),
        ] {
            let mut buf = input.to_string();
            trim_trailing_editor_newline(&mut buf);
            assert_eq!(buf, expected, "input={input:?}");
        }
    }

    #[test]
    fn tab_registry_isolates_chat_tabs_tracks_titles_and_finds_open_sessions() {
        let tab1 =
            AppContext::new(Conversation::default().with_session_store(test_session_store()));
        tab1.conversation.write().ensure_session();
        tab1.conversation
            .write()
            .use_session(Some("alpha"))
            .unwrap();
        let tab2 = tab1.fork_chat_tab();
        tab2.conversation.write().use_session(Some("beta")).unwrap();
        let tab3 = tab1.fork_chat_tab();
        // Toolkit activation in tab1 must not leak to tab2/tab3.
        tab1.tool_registry
            .write()
            .active_toolkits
            .insert("web".into());
        assert!(!tab2.tool_registry.read().active_toolkits.contains("web"));

        let reg = TabRegistry {
            is_dev: false,
            active_chat_tab: 2,
            code_config: crate::tui_context(tab1.fork_code_context()),
            chat_tabs: vec![
                (
                    FIRST_CHAT_TAB,
                    crate::tui_context(tab1),
                    create_abort_signal(),
                ),
                (2, crate::tui_context(tab2), create_abort_signal()),
                (3, crate::tui_context(tab3), create_abort_signal()),
            ],
        };
        assert_eq!(
            reg.chat_tab_titles(),
            vec![
                (1, "alpha".to_string()),
                (2, "beta".to_string()),
                (3, "Chat".to_string()),
            ]
        );
        assert_eq!(reg.find_open_session("alpha"), Some(1));
        assert_eq!(reg.find_open_session("beta"), Some(2));
        assert_eq!(reg.find_open_session("gamma"), None);
        assert_eq!(
            reg.active_config().open_session_name().as_deref(),
            Some("beta")
        );
    }

    #[test]
    fn new_chat_tab_applies_start_agent_and_preserves_existing_roles() {
        #[derive(Debug)]
        struct FakeAgentStore;

        impl crate::domain::conversation::agents::AgentStore for FakeAgentStore {
            fn list_agents(&self) -> Vec<String> {
                vec!["coder".into(), "reviewer".into()]
            }

            fn list_user_agents(&self) -> Vec<String> {
                Vec::new()
            }

            fn agent_text(&self, name: &str) -> Option<String> {
                match name {
                    "reviewer" | "coder" => Some(format!("Prompt for {name}")),
                    _ => None,
                }
            }

            fn agent_file(&self, name: &str) -> PathBuf {
                PathBuf::from(format!("{name}.md"))
            }

            fn seed_user_agent_if_built_in(&self, name: &str) -> anyhow::Result<PathBuf> {
                Ok(self.agent_file(name))
            }
        }

        let base = crate::tui_context(AppContext::new(
            crate::infra::chat::Conversation::default()
                .with_agent_store(std::sync::Arc::new(FakeAgentStore))
                .with_session_store(test_session_store()),
        ));
        base.settings().start.write().agent = Some("reviewer".into());

        // Fresh unnamed tab inherits `start.agent`.
        let tab = create_chat_tab_context(&base, None).unwrap();
        assert_eq!(tab.agent_name_for_test().as_deref(), Some("reviewer"));
        assert_eq!(tab.tab_title(), "@reviewer");

        // Fresh named tab (not on disk) also inherits `start.agent`.
        let named = create_chat_tab_context(&base, Some("fresh-default-agent-tab")).unwrap();
        assert_eq!(named.agent_name_for_test().as_deref(), Some("reviewer"));
        assert_eq!(named.tab_title(), "fresh-default-agent-tab");

        // Re-applying `apply_start_agent` must not overwrite an explicitly chosen agent.
        named.use_agent_for_test("coder").unwrap();
        named.apply_start_agent().unwrap();
        assert_eq!(named.agent_name_for_test().as_deref(), Some("coder"));

        // Without `start.agent`, new tabs start plain.
        base.settings().start.write().agent = None;
        let plain = create_chat_tab_context(&base, None).unwrap();
        assert_eq!(plain.agent_name_for_test(), None);
        assert_eq!(plain.tab_title(), "Chat");

        // Invalid `start.agent` surfaces a clear error.
        base.settings().start.write().agent = Some("no-such-agent-xyz".into());
        let err = create_chat_tab_context(&base, None).unwrap_err();
        assert!(format!("{err:#}").contains("Invalid `start.agent`"));
    }

    #[test]
    fn quit_background_later_tab_escape_is_atomic_and_keeps_real_workers_alive() {
        let dir = quit_runner_dir("background-atomic");
        ui::reset_quit_request();
        with_test_sessions_dir(dir.clone(), || {
            let first = quit_runner_tab("first", Some("first tab"), None, true);
            let second = quit_runner_tab("second", Some("second tab"), None, true);
            let code = AppContext::default();
            let (registry, code) =
                quit_runner_registry(vec![first.clone(), second.clone()], code.clone());
            let (handle, mut events) = TuiHandle::channel();
            let (action_tx, mut actions) = unbounded_channel();
            let mut workers = registry
                .chat_tabs
                .iter()
                .map(|(id, config, abort)| {
                    ChatTabWorker::spawn(
                        *id,
                        config.clone(),
                        abort.clone(),
                        handle.clone(),
                        action_tx.clone(),
                    )
                    .unwrap()
                })
                .collect::<Vec<_>>();
            let mut app = TuiApp::new(EditStyle::Emacs, true, true);

            ui::request_quit();
            assert!(poll_background_quit(&mut app, &action_tx));
            assert!(app.quit_requested);
            assert_ask_quit(next_quit_action(&mut actions));

            // The first tab answers Yes; the later tab receives Escape (no more answers).
            let mut cancelled = None;
            recorder::record(&["yes"], || {
                cancelled =
                    Some(prepare_quit_request(&registry, &code, QuitKind::Ask, &handle).unwrap());
            });
            assert!(matches!(cancelled, Some(QuitPreparation::Cancel)));
            apply_events(&mut app, &mut events);
            assert!(!app.quit_requested);
            assert!(!ui::quit_requested());
            assert!(!dir.exists(), "an earlier Yes must not be written");
            for (context, worker) in [&first, &second].into_iter().zip(&workers) {
                let conversation = context.conversation.read();
                let session = conversation.session.as_ref().unwrap();
                assert!(session.dirty());
                assert_eq!(session.messages().len(), 1);
                drop(conversation);
                assert!(!worker.join.as_ref().unwrap().is_finished());
                assert!(!worker.abort_signal.aborted());
            }

            // Both latches were reset by the production cancellation path, so the same
            // background entry point can request another transaction.
            ui::request_quit();
            assert!(poll_background_quit(&mut app, &action_tx));
            assert_ask_quit(next_quit_action(&mut actions));

            for worker in workers.drain(..) {
                join_test_worker(worker);
            }
        });
        ui::reset_quit_request();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn quit_plain_command_no_discards_without_writing() {
        let dir = quit_runner_dir("discard");
        with_test_sessions_dir(dir.clone(), || {
            let tab = quit_runner_tab("discarded", Some("unsaved"), None, true);
            let code = AppContext::default();
            let (registry, code) = quit_runner_registry(vec![tab.clone()], code.clone());
            let (handle, _events) = TuiHandle::channel();
            let prepared = prepare_plain_quit(":q", &tab, &registry, &code, &handle, &["no"]);
            match prepared {
                QuitPreparation::Commit(transaction) => transaction.commit().unwrap(),
                QuitPreparation::Cancel => panic!("No must discard, not cancel"),
            }
            assert!(!dir.exists());
            assert!(tab.conversation.read().session.is_none());
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn quit_q_and_exit_clean_and_empty_entry_points_skip_prompts() {
        for (index, command) in [":q", ":exit"].into_iter().enumerate() {
            let dir = quit_runner_dir(&format!("clean-empty-{index}"));
            with_test_sessions_dir(dir.clone(), || {
                let clean = quit_runner_tab("clean", Some("already saved"), None, false);
                let empty = quit_runner_tab("empty", None, None, true);
                let code = AppContext::default();
                let (registry, code) =
                    quit_runner_registry(vec![clean.clone(), empty.clone()], code.clone());
                let (handle, _events) = TuiHandle::channel();
                // No answers: any prompt would cancel instead of committing immediately.
                let prepared = prepare_plain_quit(command, &clean, &registry, &code, &handle, &[]);
                match prepared {
                    QuitPreparation::Commit(transaction) => transaction.commit().unwrap(),
                    QuitPreparation::Cancel => panic!("clean sessions must not prompt"),
                }
                assert!(!dir.exists());
                assert!(clean.conversation.read().session.is_none());
                assert!(empty.conversation.read().session.is_none());
            });
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn quit_plain_command_yes_saves_for_every_save_policy() {
        for (index, policy) in [None, Some(true), Some(false)].into_iter().enumerate() {
            let dir = quit_runner_dir(&format!("policy-{index}"));
            with_test_sessions_dir(dir.clone(), || {
                let tab = quit_runner_tab("policy", Some("dirty"), policy, true);
                let code = AppContext::default();
                let (registry, code) = quit_runner_registry(vec![tab.clone()], code.clone());
                let (handle, _events) = TuiHandle::channel();
                let prepared =
                    prepare_plain_quit(":exit", &tab, &registry, &code, &handle, &["yes"]);
                match prepared {
                    QuitPreparation::Commit(transaction) => transaction.commit().unwrap(),
                    QuitPreparation::Cancel => panic!("Yes must save and commit"),
                }
                assert!(dir.join("policy.yaml").exists());
                assert!(tab.conversation.read().session.is_none());
            });
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn quit_ctrld_escape_preserves_session_and_real_worker_for_retry() {
        let dir = quit_runner_dir("ctrld-cancel");
        with_test_sessions_dir(dir.clone(), || {
            let tab = quit_runner_tab("worker", None, None, true);
            let code = AppContext::default();
            let (registry, code) = quit_runner_registry(vec![tab.clone()], code.clone());
            let code_abort = create_abort_signal();
            let (handle, mut events) = TuiHandle::channel();
            let (worker_actions, mut worker_action_rx) = unbounded_channel();
            let worker = ChatTabWorker::spawn(
                FIRST_CHAT_TAB,
                crate::tui_context(tab.clone()),
                create_abort_signal(),
                handle.clone(),
                worker_actions,
            )
            .unwrap();

            // A real command worker emits the typed quit action but remains in its loop.
            worker.send(TabWork::Submit(":q".into()));
            assert_ask_quit(next_quit_action(&mut worker_action_rx));
            assert!(!worker.join.as_ref().unwrap().is_finished());

            // Make the session dirty after the command, as an active conversation would be.
            set_quit_runner_session(&tab, "worker", Some("unsaved"), None, true);
            let mut app = TuiApp::new(EditStyle::Emacs, true, true);
            let command = app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
            assert!(matches!(command, AppCommand::Quit));
            let (action_tx, mut actions) = unbounded_channel();
            assert!(send_quit_request(&action_tx, QuitKind::Ask));
            assert_ask_quit(next_quit_action(&mut actions));
            assert!(app.quit_requested);
            assert!(
                !code_abort.aborted(),
                "Ctrl+D must not abort a cancellable quit"
            );

            let mut cancelled = None;
            recorder::record(&[], || {
                cancelled =
                    Some(prepare_quit_request(&registry, &code, QuitKind::Ask, &handle).unwrap());
            });
            assert!(matches!(cancelled, Some(QuitPreparation::Cancel)));
            apply_events(&mut app, &mut events);
            assert!(!app.quit_requested);
            assert!(!dir.exists());
            assert!(!worker.join.as_ref().unwrap().is_finished());
            assert!(!worker.abort_signal.aborted());
            assert!(!code_abort.aborted());
            {
                let conversation = tab.conversation.read();
                let session = conversation.session.as_ref().unwrap();
                assert!(session.dirty());
                assert_eq!(session.messages().len(), 1);
            }

            // The same worker accepts another command after cancellation.
            set_quit_runner_session(&tab, "worker", None, None, false);
            worker.send(TabWork::Submit(":exit".into()));
            assert_ask_quit(next_quit_action(&mut worker_action_rx));
            join_test_worker(worker);
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wq_runner_saves_all_dirty_tabs_and_keeps_clean_or_empty_tabs() {
        let dir = quit_runner_dir("wq-all-tabs");
        with_test_sessions_dir(dir.clone(), || {
            let first = quit_runner_tab("first", Some("first unsaved"), Some(false), true);
            let second = quit_runner_tab("second", Some("second unsaved"), None, true);
            let clean = quit_runner_tab("clean", Some("already saved"), None, false);
            let empty = quit_runner_tab("empty", None, None, true);
            let unnamed =
                AppContext::new(Conversation::default().with_session_store(test_session_store()));
            {
                let mut conversation = unnamed.conversation.write();
                conversation.ensure_session();
                let session = conversation.session.as_mut().unwrap();
                session.set_save_session(Some(false));
                session.messages_mut().push(Message::new(
                    MessageRole::User,
                    MessageContent::Text("unnamed unsaved".into()),
                ));
            }
            let code = quit_runner_tab("code-context", Some("code unsaved"), Some(false), true);
            let (registry, code_ctx) = quit_runner_registry(
                vec![
                    first.clone(),
                    second.clone(),
                    clean.clone(),
                    empty.clone(),
                    unnamed.clone(),
                ],
                code.clone(),
            );
            let (handle, _events) = TuiHandle::channel();

            let prepared = prepare_plain_quit(":wq", &first, &registry, &code_ctx, &handle, &[]);
            let transaction = match prepared {
                QuitPreparation::Commit(transaction) => transaction,
                QuitPreparation::Cancel => panic!("SaveAndQuit must not be cancellable"),
            };
            assert!(!dir.exists(), "planning must not write any tab");
            for context in [&first, &second, &clean, &empty, &unnamed, &code] {
                assert!(context.conversation.read().session.is_some());
            }

            let mut result = None;
            recorder::record(&[], || result = Some(transaction.commit()));
            result.unwrap().unwrap();
            assert!(dir.join("first.yaml").is_file());
            assert!(dir.join("second.yaml").is_file());
            assert!(dir.join("code-context.yaml").is_file());
            assert!(!dir.join("clean.yaml").exists());
            assert!(!dir.join("empty.yaml").exists());
            let archives = std::fs::read_dir(dir.join("_"))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(archives.len(), 1, "the unnamed tab must auto-archive");
            for context in [&first, &second, &clean, &empty, &unnamed, &code] {
                assert!(context.conversation.read().session.is_none());
            }
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wq_runner_write_failure_is_an_error_and_preserves_the_session() {
        let dir = quit_runner_dir("wq-runner-write-failure");
        with_test_sessions_dir(dir.clone(), || {
            let tab = quit_runner_tab("blocked", Some("do not lose"), Some(false), true);
            let code = AppContext::default();
            let (registry, code) = quit_runner_registry(vec![tab.clone()], code.clone());
            let (handle, _events) = TuiHandle::channel();
            let prepared = prepare_plain_quit(":wq", &tab, &registry, &code, &handle, &[]);
            let transaction = match prepared {
                QuitPreparation::Commit(transaction) => transaction,
                QuitPreparation::Cancel => panic!("SaveAndQuit must not be cancellable"),
            };

            // A directory at the destination makes the planned write fail without
            // relying on platform-specific permission bits.
            let path = tab.conversation.read().session_file("blocked");
            std::fs::create_dir_all(&path).unwrap();
            let mut result = None;
            recorder::record(&[], || result = Some(transaction.commit()));
            assert!(result.unwrap().is_err());
            let conversation = tab.conversation.read();
            let session = conversation.session.as_ref().unwrap();
            assert!(session.dirty());
            assert_eq!(session.messages().len(), 1);
            assert_eq!(session.messages()[0].content.to_text(), "do not lose");
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wq_runner_worker_waits_for_commit_and_escape_cannot_cancel_it() {
        let dir = quit_runner_dir("wq-worker-commit");
        with_test_sessions_dir(dir.clone(), || {
            let tab = quit_runner_tab("worker", Some("unsaved"), Some(false), true);
            let code = AppContext::default();
            let (registry, code) = quit_runner_registry(vec![tab.clone()], code.clone());
            let (handle, _events) = TuiHandle::channel();
            let (action_tx, mut actions) = unbounded_channel();
            let (id, config, abort) = &registry.chat_tabs[0];
            let worker_abort = abort.clone();
            let worker = ChatTabWorker::spawn(
                *id,
                config.clone(),
                abort.clone(),
                handle.clone(),
                action_tx,
            )
            .unwrap();

            worker.send(TabWork::Submit(":wq".into()));
            let kind = match next_quit_action(&mut actions) {
                UserAction::QuitWithKind(kind) => kind,
                _ => panic!("worker dispatched a non-quit action"),
            };
            assert!(matches!(kind, QuitKind::SaveAndQuit));
            assert!(!worker.join.as_ref().unwrap().is_finished());
            assert!(!worker_abort.aborted());

            let mut preparation = None;
            recorder::record(&[], || {
                preparation = Some(prepare_quit_request(&registry, &code, kind, &handle).unwrap());
            });
            let transaction = match preparation.unwrap() {
                QuitPreparation::Commit(transaction) => transaction,
                QuitPreparation::Cancel => panic!("SaveAndQuit must not be cancellable"),
            };
            assert!(!dir.exists());
            assert!(!worker.join.as_ref().unwrap().is_finished());
            assert!(!worker_abort.aborted());
            assert!(tab.conversation.read().session.as_ref().unwrap().dirty());

            // Once Commit has been selected, an Escape key event is not another
            // quit request and cannot turn the prepared transaction into Cancel.
            let mut app = TuiApp::new(EditStyle::Emacs, true, true);
            let escape = app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            assert!(matches!(escape, AppCommand::None));
            assert!(!app.should_quit);

            stop_test_worker(worker, &handle);
            assert!(worker_abort.aborted());
            let mut result = None;
            recorder::record(&[], || result = Some(transaction.commit()));
            result.unwrap().unwrap();
            assert!(dir.join("worker.yaml").is_file());
            assert!(tab.conversation.read().session.is_none());
            assert!(!app.should_quit);
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wq_ordinary_q_escape_cancels_and_allows_retry() {
        let dir = quit_runner_dir("wq-ordinary-q-cancel");
        with_test_sessions_dir(dir.clone(), || {
            let tab = quit_runner_tab("retry", Some("unsaved"), None, true);
            let code = AppContext::default();
            let (registry, code) = quit_runner_registry(vec![tab.clone()], code.clone());
            let (handle, _events) = TuiHandle::channel();
            let (action_tx, mut actions) = unbounded_channel();
            let (id, config, abort) = &registry.chat_tabs[0];
            let worker_abort = abort.clone();
            let worker = ChatTabWorker::spawn(
                *id,
                config.clone(),
                abort.clone(),
                handle.clone(),
                action_tx,
            )
            .unwrap();

            worker.send(TabWork::Submit(":q".into()));
            assert_ask_quit(next_quit_action(&mut actions));
            let mut cancelled = None;
            // No recorder answer is Escape in the ordinary Ask flow.
            recorder::record(&[], || {
                cancelled =
                    Some(prepare_quit_request(&registry, &code, QuitKind::Ask, &handle).unwrap());
            });
            assert!(matches!(cancelled, Some(QuitPreparation::Cancel)));
            assert!(!dir.exists());
            assert!(tab.conversation.read().session.as_ref().unwrap().dirty());
            assert!(!worker.join.as_ref().unwrap().is_finished());
            assert!(!worker_abort.aborted());

            // The same worker and session can retry :q, answer Yes, and commit.
            worker.send(TabWork::Submit(":q".into()));
            assert_ask_quit(next_quit_action(&mut actions));
            let mut retry = None;
            recorder::record(&["yes"], || {
                retry =
                    Some(prepare_quit_request(&registry, &code, QuitKind::Ask, &handle).unwrap());
            });
            let transaction = match retry.unwrap() {
                QuitPreparation::Commit(transaction) => transaction,
                QuitPreparation::Cancel => panic!("Yes must commit the retry"),
            };
            assert!(!dir.exists());
            assert!(!worker.join.as_ref().unwrap().is_finished());
            stop_test_worker(worker, &handle);
            transaction.commit().unwrap();
            assert!(dir.join("retry.yaml").is_file());
            assert!(tab.conversation.read().session.is_none());
        });
        let _ = std::fs::remove_dir_all(dir);
    }
}
