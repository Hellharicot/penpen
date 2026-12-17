//! Top-level TUI runner: owns the dedicated OS render/input thread and connects it to the
//! async Design command loop on the main Tokio runtime.
use super::app::{AppCommand, DisplayPrefs, StatusSnapshot, TuiApp};
use super::bridge::activate;
use super::event::{CircuitId, TuiEvent};
use super::input::EditStyle;
use super::terminal::TuiTerminal;
use super::view;
use crate::chat::{AppContext, Input};
use crate::config::paths;
use crate::config::ui_state::UiState;
use crate::config::watcher::{ConfigFiles, ConfigWatcher};
use crate::harness;
use crate::render::render_error;
use crate::repl::{
    complete_at_mention, complete_line, manage_attachments, run_repl_command, send_message,
};
use crate::utils::mascot;
use crate::utils::ui::{say, show};
use crate::utils::{AbortSignal, NO_COLOR, create_abort_signal, temp_file};

use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use std::time::{Duration, Instant};

enum UserAction {
    Submit(String),
    OpenFiles,
    Quit,
}

const FRAME_POLL: Duration = Duration::from_millis(16);
const STATUS_REFRESH: Duration = Duration::from_millis(500);

pub async fn run(
    config: &AppContext,
    enter_code: bool,
    first_message: Option<String>,
) -> Result<()> {
    let abort_signal = create_abort_signal();
    let files = ConfigFiles {
        config: paths::config_file(),
        clients: paths::clients_file(),
    };
    let mut config_watcher = Some(ConfigWatcher::start(files, config.settings.clone()));

    let (handle, event_rx, _ui_guard) = activate();
    let (action_tx, mut action_rx) = unbounded_channel::<UserAction>();

    let initial_style = EditStyle::from_config(&config.settings.tui.read().keybindings);
    let initial_prefs = load_initial_display_prefs(config, &paths::ui_state_file());
    let initial_status = read_status_snapshot(config);

    let thread_config = config.clone();
    let thread_abort = abort_signal.clone();
    let tui_thread = std::thread::Builder::new()
        .name("penpen-tui".into())
        .spawn(move || {
            run_ui_thread(
                thread_config,
                thread_abort,
                event_rx,
                action_tx,
                initial_style,
                initial_prefs,
                initial_status,
            )
        })?;

    let welcome = format!("Welcome to PenPen {}", env!("CARGO_PKG_VERSION"));
    mascot::hello(&["", &welcome, "Type \":help\" for help."]);

    // If PenPen started with an existing session (`-s <name>` or `start.session`), replay it.
    if !enter_code {
        let conv = config.conversation.read();
        if let Some(session) = &conv.session
            && !session.is_empty()
        {
            say!(Done, "Session: {}.", session.display_name());
            session.replay_history();
        }
    }

    let mut startup_ok = true;
    if enter_code {
        handle.set_busy(CircuitId::Design, true);
        if let Err(err) = harness::enter_dev_mode(config).await {
            render_error(err);
            startup_ok = false;
        } else if config.conversation.read().working_mode.is_dev() {
            if let Err(err) = harness::repl::resume_plan_if_needed(config) {
                render_error(err);
            }
            if let Err(err) = harness::repl::resume_build_if_needed(config) {
                render_error(err);
            }
        } else if first_message.is_some() {
            say!(Warning, "CODE mode was not started, so your message was not sent.");
            startup_ok = false;
        }
        handle.set_busy(CircuitId::Design, false);
    }

    if startup_ok
        && let Some(text) = first_message
    {
        let input = Input::from_str(config, &text, None);
        handle.user_message(CircuitId::Design, input.summary());
        handle.set_busy(CircuitId::Design, true);
        if let Err(err) = send_message(config, abort_signal.clone(), &text).await {
            render_error(err);
        }
        show!();
        handle.set_busy(CircuitId::Design, false);
    }

    while let Some(action) = action_rx.recv().await {
        match action {
            UserAction::Quit => break,
            UserAction::OpenFiles => {
                abort_signal.reset();
                if let Err(err) = manage_attachments(config, abort_signal.clone()).await {
                    render_error(err);
                }
            }
            UserAction::Submit(line) => {
                abort_signal.reset();
                mascot::set_mood(mascot::Eye::Open);
                if config.conversation.read().working_mode.is_dev() {
                    let _ = harness::repl::sync_new_feature(config);
                }
                handle.set_busy(CircuitId::Design, true);
                let result = run_repl_command(config, abort_signal.clone(), &line).await;
                let should_break = match result {
                    Ok(true) => true,
                    Ok(false) => false,
                    Err(err) => {
                        if abort_signal.aborted_ctrlc()
                            && err.to_string().to_lowercase().starts_with("aborted")
                        {
                            say!(Dim, "Interrupted.");
                        } else {
                            render_error(err);
                            show!();
                        }
                        false
                    }
                };
                handle.set_busy(CircuitId::Design, false);
                if should_break {
                    break;
                }
            }
        }
    }

    if config.conversation.read().working_mode.is_dev() {
        harness::plan::stop();
        harness::build::stop();
        harness::record_repo_state();
    }
    let exit_config = config.clone();
    let exit_result = tokio::task::spawn_blocking(move || {
        exit_config.conversation.write().exit_session()
    })
    .await?;

    handle.shutdown();
    if let Ok(Err(err)) = tui_thread.join() {
        log::warn!("TUI thread exited with error: {err}");
    }
    drop(_ui_guard);

    if let Some(watcher) = config_watcher.take() {
        watcher.stop();
    }
    exit_result?;
    Ok(())
}

fn load_initial_display_prefs(config: &AppContext, path: &std::path::Path) -> DisplayPrefs {
    let ui_state = UiState::load(path);
    let display = config.settings.display.read();
    DisplayPrefs {
        show_thinking: ui_state.show_thinking.unwrap_or(display.show_thinking),
        show_tools: ui_state.show_tools.unwrap_or(display.show_tools),
        show_progress: ui_state.show_progress.unwrap_or(true),
        split: ui_state.split.unwrap_or(false),
        mouse: ui_state.mouse.unwrap_or(true),
    }
}

fn persist_display_prefs_diff(
    config: &AppContext,
    path: &std::path::Path,
    before: DisplayPrefs,
    after: DisplayPrefs,
) {
    if before == after {
        return;
    }
    if before.show_thinking != after.show_thinking {
        config.settings.display.write().show_thinking = after.show_thinking;
    }
    if before.show_tools != after.show_tools {
        config.settings.display.write().show_tools = after.show_tools;
    }
    if let Err(err) = UiState::update_file(path, |state| {
        if before.show_thinking != after.show_thinking {
            state.show_thinking = Some(after.show_thinking);
        }
        if before.show_tools != after.show_tools {
            state.show_tools = Some(after.show_tools);
        }
        if before.show_progress != after.show_progress {
            state.show_progress = Some(after.show_progress);
        }
        if before.split != after.split {
            state.split = Some(after.split);
        }
        if before.mouse != after.mouse {
            state.mouse = Some(after.mouse);
        }
    }) {
        log::warn!("Failed to persist UI display preferences: {err:#}");
    }
}

fn run_ui_thread(
    config: AppContext,
    abort_signal: AbortSignal,
    mut event_rx: UnboundedReceiver<TuiEvent>,
    action_tx: UnboundedSender<UserAction>,
    initial_style: EditStyle,
    initial_prefs: DisplayPrefs,
    initial_status: StatusSnapshot,
) -> Result<()> {
    let mut terminal = TuiTerminal::enter(initial_prefs.mouse)?;
    let mut app = TuiApp::new(initial_style, initial_prefs.show_thinking, initial_prefs.mouse);
    app.input.set_history_file(paths::history_file());
    app.status = initial_status;
    app.apply_display_prefs(initial_prefs);
    app.trigger_mascot_speech(mascot::SpeechTrigger::Startup, Instant::now());
    let mut last_status = Instant::now();

    while !app.should_quit {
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
                    if matches!(
                        other,
                        TuiEvent::StreamEnd { .. }
                            | TuiEvent::Busy { busy: false, .. }
                            | TuiEvent::Show { .. }
                    ) {
                        need_status_refresh = true;
                    }
                    app.apply_event(other);
                }
            }
        }

        if app.should_quit {
            break;
        }

        if let Some(line) = app.take_ready_pending_input() {
            let _ = action_tx.send(UserAction::Submit(line));
        }

        if need_status_refresh || last_status.elapsed() >= STATUS_REFRESH {
            if let Some(snapshot) = try_read_status_snapshot(&config) {
                app.set_status(snapshot);
            } else {
                refresh_settings_into_status(&config, &mut app.status);
            }
            if let Some(tui) = config.settings.tui.try_read() {
                app.input.set_style(EditStyle::from_config(&tui.keybindings));
            }
            last_status = Instant::now();
        }

        app.tick_drag_scroll(Instant::now());
        terminal
            .terminal_mut()
            .draw(|frame| view::draw(frame, &mut app))?;

        if event::poll(FRAME_POLL)? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    let prefs_before = app.display_prefs();
                    let cmd = app.handle_key(key);
                    persist_display_prefs_diff(
                        &config,
                        &paths::ui_state_file(),
                        prefs_before,
                        app.display_prefs(),
                    );
                    match cmd {
                        AppCommand::None => {}
                        AppCommand::Submit(line) => {
                            let _ = action_tx.send(UserAction::Submit(line));
                        }
                        AppCommand::Complete => {
                            if let Some((line, byte_pos)) = app.input.completion_query() {
                                let candidates = if let Some(conv) = config.conversation.try_read() {
                                    complete_line(&conv, line, byte_pos)
                                } else {
                                    app.input.fallback_completions(app.status.flags)
                                };
                                app.input.set_completions(candidates);
                            }
                        }
                        AppCommand::LiveComplete => {
                            if let Some((line, byte_pos)) = app.input.completion_query() {
                                let candidates = complete_at_mention(line, byte_pos).unwrap_or_default();
                                app.input.set_completions_live(candidates);
                            } else {
                                app.input.completion = None;
                            }
                        }
                        AppCommand::OpenFiles => {
                            let _ = action_tx.send(UserAction::OpenFiles);
                        }
                        AppCommand::OpenEditor => {
                            open_input_in_editor(&config, &mut terminal, &mut app);
                            last_status = Instant::now();
                        }
                        AppCommand::Abort => {
                            if app.status.is_dev {
                                harness::routing::trigger_global_abort(&abort_signal);
                            } else {
                                abort_signal.set_ctrlc();
                            }
                        }
                        AppCommand::Quit => {
                            abort_signal.set_ctrld();
                            if action_tx.send(UserAction::Quit).is_err() {
                                break;
                            }
                        }
                        AppCommand::ToggleMouse(enabled) => {
                            let _ = terminal.set_mouse(enabled);
                        }
                        AppCommand::SetAutoMode(mode) => {
                            config.settings.set_auto_mode(mode);
                        }
                        AppCommand::Copy(text) => {
                            if let Err(err) = crate::utils::set_text(&text) {
                                app.set_notice(format!("Copy failed: {err}"));
                            }
                        }
                    }
                }
                Event::Paste(text) => {
                    app.handle_paste(&text);
                }
                Event::Mouse(mouse) => {
                    let prefs_before = app.display_prefs();
                    let cmd = app.handle_mouse(mouse);
                    persist_display_prefs_diff(
                        &config,
                        &paths::ui_state_file(),
                        prefs_before,
                        app.display_prefs(),
                    );
                    match cmd {
                    AppCommand::ToggleMouse(enabled) => {
                        let _ = terminal.set_mouse(enabled);
                    }
                    AppCommand::Submit(line) => {
                        let _ = action_tx.send(UserAction::Submit(line));
                    }
                    AppCommand::Abort => {
                        if app.status.is_dev {
                            harness::routing::trigger_global_abort(&abort_signal);
                        } else {
                            abort_signal.set_ctrlc();
                        }
                    }
                    AppCommand::SetAutoMode(mode) => {
                        config.settings.set_auto_mode(mode);
                    }
                    AppCommand::Copy(text) => {
                        if let Err(err) = crate::utils::set_text(&text) {
                            app.set_notice(format!("Copy failed: {err}"));
                        }
                    }
                    _ => {}
                    }
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
    }

    app.cancel_all_prompts();
    terminal.leave();
    Ok(())
}

fn compact_attachment_names(conv: &crate::chat::Conversation) -> Vec<String> {
    let Some(att) = &conv.attachments else {
        return Vec::new();
    };
    let cwd = std::env::current_dir().ok();
    att.sources()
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

fn read_status_snapshot(config: &AppContext) -> StatusSnapshot {
    let conv = config.conversation.read();
    let tui = config.settings.tui.read();
    let display = config.settings.display.read();
    let is_dev = conv.working_mode.is_dev();
    StatusSnapshot {
        segments: conv.status_segments(),
        style: tui.status_style.clone(),
        separator: tui.status_separator.clone(),
        palette: display.palette.clone(),
        color: display.highlight && !*NO_COLOR,
        flags: conv.state(),
        is_dev,
        plan_running: harness::plan::is_running(),
        build_running: harness::build::is_running(),
        progress: is_dev.then(harness::progress::current_snapshot).flatten(),
        auto_mode: config.settings.auto_mode(),
        auto_modes: tui.auto_modes.clone(),
        mascot_speech_chance: display.mascot_speech_chance,
        attachments: compact_attachment_names(&conv),
    }
}

fn try_read_status_snapshot(config: &AppContext) -> Option<StatusSnapshot> {
    let conv = config.conversation.try_read()?;
    let tui = config.settings.tui.try_read()?;
    let display = config.settings.display.try_read()?;
    let auto_mode = config.settings.run.try_read()?.auto_mode;
    let is_dev = conv.working_mode.is_dev();
    Some(StatusSnapshot {
        segments: conv.status_segments(),
        style: tui.status_style.clone(),
        separator: tui.status_separator.clone(),
        palette: display.palette.clone(),
        color: display.highlight && !*NO_COLOR,
        flags: conv.state(),
        is_dev,
        plan_running: harness::plan::is_running(),
        build_running: harness::build::is_running(),
        progress: is_dev.then(harness::progress::current_snapshot).flatten(),
        auto_mode,
        auto_modes: tui.auto_modes.clone(),
        mascot_speech_chance: display.mascot_speech_chance,
        attachments: compact_attachment_names(&conv),
    })
}

fn refresh_settings_into_status(config: &AppContext, status: &mut StatusSnapshot) {
    if let Some(display) = config.settings.display.try_read() {
        status.palette = display.palette.clone();
        status.color = display.highlight && !*NO_COLOR;
        status.mascot_speech_chance = display.mascot_speech_chance;
    }
    if let Some(tui) = config.settings.tui.try_read() {
        status.style = tui.status_style.clone();
        status.separator = tui.status_separator.clone();
        status.auto_modes = tui.auto_modes.clone();
    }
    if let Some(run) = config.settings.run.try_read() {
        status.auto_mode = run.auto_mode;
    }
    status.plan_running = harness::plan::is_running();
    status.build_running = harness::build::is_running();
    if status.is_dev {
        status.progress = harness::progress::current_snapshot();
    } else {
        status.progress = None;
    }
}

fn open_input_in_editor(config: &AppContext, terminal: &mut TuiTerminal, app: &mut TuiApp) {
    let editor = match config.settings.tui.read().editor() {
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
    use super::{
        DisplayPrefs, load_initial_display_prefs, persist_display_prefs_diff,
        trim_trailing_editor_newline,
    };
    use crate::chat::AppContext;
    use crate::config::ui_state::UiState;

    #[test]
    fn persist_display_prefs_diff_only_writes_changed_toggles_and_reloads() {
        let path = std::env::temp_dir().join(format!(
            "penpen-runner-prefs-test-{}.yaml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let ctx = AppContext::default();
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

        persist_display_prefs_diff(&ctx, &path, before, after);
        assert!(!ctx.settings.display.read().show_thinking);
        assert!(!ctx.settings.display.read().show_tools);

        let saved = UiState::load(&path);
        assert_eq!(saved.show_thinking, Some(false));
        assert_eq!(saved.show_tools, Some(false));
        assert_eq!(saved.show_progress, None);
        assert_eq!(saved.split, None);
        assert_eq!(saved.mouse, None);

        let reloaded = load_initial_display_prefs(&AppContext::default(), &path);
        assert_eq!(reloaded, after);
        let _ = std::fs::remove_file(&path);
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
}
