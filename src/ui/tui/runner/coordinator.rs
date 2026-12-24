use super::super::bridge::{self, TuiHandle};
use super::super::event::{ChatTabId, CircuitId, FIRST_CHAT_TAB};
use super::quit::{QuitPreparation, QuitTransaction, prepare_quit_request};
use super::types::{CodeWork, TabRegistry, TabWork, TuiServices, UserAction};
use super::worker_loops::{remove_chat_tab_from_registry, send_quit_action};
use super::workers::{ChatTabWorker, CodeWorker};
use crate::base::create_abort_signal;
use crate::domain::commands::catalog::{canonical_command, is_concurrent_plain_command};
use crate::domain::commands::parse::parse_command;
use crate::domain::tui_host::TuiContext;
use crate::domain::ui_port::say;

use anyhow::Result;
use parking_lot::RwLock;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use std::sync::Arc;

/// Builds a fresh CHAT tab context from `base`, optionally opening `session_name`,
/// and applies `start.agent` when starting a fresh (not loaded from disk) session.
pub(super) fn create_chat_tab_context(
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

pub(super) struct RunnerCoordinator {
    pub(super) registry: Arc<RwLock<TabRegistry>>,
    pub(super) workers: Vec<ChatTabWorker>,
    pub(super) code_worker: CodeWorker,
    pub(super) code_config: Arc<dyn TuiContext>,
    pub(super) handle: TuiHandle,
    pub(super) action_tx: UnboundedSender<UserAction>,
    pub(super) services: TuiServices,
    pub(super) next_tab_id: ChatTabId,
    pub(super) tab1_needs_start: bool,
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

    pub(super) async fn run_action_loop(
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
