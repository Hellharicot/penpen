use super::super::bridge::{self, TuiHandle, activate};
use super::super::event::{CircuitId, FIRST_CHAT_TAB};
use super::super::input::EditStyle;
use super::coordinator::RunnerCoordinator;
use super::quit::QuitTransaction;
use super::status::read_status_snapshot;
use super::types::{CodeWork, TabRegistry, TabWork, TuiServices, UserAction};
use super::ui_loop::{UiInit, load_initial_display_prefs, run_ui_thread};
use super::workers::{ChatTabWorker, CodeWorker};
use crate::base::create_abort_signal;
use crate::domain::tui_host::TuiContext;
use crate::domain::ui_port::{self, render_error, say};

use anyhow::Result;
use parking_lot::RwLock;
use tokio::sync::mpsc::unbounded_channel;

use std::sync::Arc;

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
                UiInit {
                    style: initial_style,
                    prefs: initial_prefs,
                    status: initial_status,
                    tab_title: tab1_title,
                },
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
