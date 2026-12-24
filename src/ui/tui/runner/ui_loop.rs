use super::super::app::{AppCommand, DisplayPrefs, StatusSnapshot, TuiApp};
use super::super::event::{FIRST_CHAT_TAB, TuiEvent};
use super::super::input::EditStyle;
use super::super::terminal::TuiTerminal;
use super::super::view;
use super::quit::{poll_background_quit, send_quit_request};
use super::status::{open_input_in_editor, refresh_settings_into_status, try_read_status_snapshot};
use super::types::{StoredUiPrefs, TabRegistry, TuiServices, UserAction};
use crate::base::AbortSignal;
use crate::domain::session::state::QuitKind;
use crate::domain::tui_host::{TuiContext, TuiHarness};
use crate::ui::mascot;

use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};
use parking_lot::RwLock;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use std::sync::Arc;
use std::time::{Duration, Instant};

const FRAME_POLL: Duration = Duration::from_millis(16);
const STATUS_REFRESH: Duration = Duration::from_millis(500);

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

pub(super) fn load_initial_display_prefs(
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

pub(super) fn persist_display_prefs_diff(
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

pub(super) struct UiInit {
    pub(super) style: EditStyle,
    pub(super) prefs: DisplayPrefs,
    pub(super) status: StatusSnapshot,
    pub(super) tab_title: String,
}

pub(super) fn run_ui_thread(
    registry: Arc<RwLock<TabRegistry>>,
    code_abort: AbortSignal,
    mut event_rx: UnboundedReceiver<TuiEvent>,
    action_tx: UnboundedSender<UserAction>,
    init: UiInit,
    services: TuiServices,
) -> Result<()> {
    let UiInit {
        style: initial_style,
        prefs: initial_prefs,
        status: initial_status,
        tab_title: initial_tab_title,
    } = init;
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
