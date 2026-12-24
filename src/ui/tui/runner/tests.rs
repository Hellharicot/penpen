use super::super::app::{AppCommand, DisplayPrefs, TuiApp};
use super::super::bridge::TuiHandle;
use super::super::event::{ChatTabId, FIRST_CHAT_TAB, TuiEvent};
use super::super::input::EditStyle;
use super::coordinator::create_chat_tab_context;
use super::quit::{QuitPreparation, poll_background_quit, prepare_quit_request, send_quit_request};
use super::status::trim_trailing_editor_newline;
use super::types::{StoredUiPrefs, TabRegistry, TabWork, UserAction, quit_action_for_flow};
use super::ui_loop::{load_initial_display_prefs, persist_display_prefs_diff};
use super::workers::ChatTabWorker;
use crate::base::create_abort_signal;
use crate::domain::client::{Message, MessageContent, MessageRole};
use crate::domain::session::state::QuitKind;
use crate::domain::tui_host::TuiContext;
use crate::domain::ui_port::{self as ui, recorder};
use crate::infra::chat::{AppContext, Conversation, test_session_store, with_test_sessions_dir};
use crate::infra::harness::tui_host::tui_context;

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
    let context = AppContext::new(Conversation::default().with_session_store(test_session_store()));
    set_quit_runner_session(&context, name, text, save_session, dirty);
    context
}

fn quit_runner_registry(
    tabs: Vec<AppContext>,
    code: AppContext,
) -> (TabRegistry, std::sync::Arc<dyn TuiContext>) {
    let code_ctx = tui_context(code);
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
                    tui_context(config),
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
    code: &std::sync::Arc<dyn TuiContext>,
    handle: &TuiHandle,
    answers: &[&str],
) -> QuitPreparation {
    let (action_tx, mut action_rx) = unbounded_channel();
    let mut prepared = None;
    recorder::record(answers, || {
        let flow = tui_context(config.clone())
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
    let ctx = tui_context(AppContext::default());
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

    let reloaded = load_initial_display_prefs(&*tui_context(AppContext::default()), &|| saved_val);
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
    let tab1 = AppContext::new(Conversation::default().with_session_store(test_session_store()));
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
        code_config: tui_context(tab1.fork_code_context()),
        chat_tabs: vec![
            (FIRST_CHAT_TAB, tui_context(tab1), create_abort_signal()),
            (2, tui_context(tab2), create_abort_signal()),
            (3, tui_context(tab3), create_abort_signal()),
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

    let base = tui_context(AppContext::new(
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
            let prepared = prepare_plain_quit(":exit", &tab, &registry, &code, &handle, &["yes"]);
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
            tui_context(tab.clone()),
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
            retry = Some(prepare_quit_request(&registry, &code, QuitKind::Ask, &handle).unwrap());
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
