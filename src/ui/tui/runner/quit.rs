use super::super::app::TuiApp;
use super::super::bridge::{self, TuiHandle};
use super::super::event::ChatTabId;
use super::types::{TabRegistry, UserAction};
use crate::domain::session::state::QuitKind;
use crate::domain::tui_host::{TuiContext, TuiQuitPlan};
use crate::domain::ui_port;

use anyhow::Result;
use tokio::sync::mpsc::UnboundedSender;

use std::sync::Arc;

struct ChatQuitPlan {
    id: ChatTabId,
    plan: Box<dyn TuiQuitPlan>,
}

/// A complete, committable process-quit plan.  It owns handles to the live
/// conversations, but planning never takes or writes one of their sessions.
pub(super) struct QuitTransaction {
    chat_tabs: Vec<ChatQuitPlan>,
    code: Box<dyn TuiQuitPlan>,
}

pub(super) enum QuitPreparation {
    Cancel,
    Commit(Box<QuitTransaction>),
}

impl QuitTransaction {
    /// Commit in open-tab order, followed by CODE.  A commit-time I/O error is
    /// reported, but is not represented as a filesystem rollback of earlier
    /// plans; cancellation is handled exclusively during preparation.
    pub(super) fn commit(self) -> Result<()> {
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
pub(super) fn prepare_quit_request(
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

pub(super) fn send_quit_request(action_tx: &UnboundedSender<UserAction>, kind: QuitKind) -> bool {
    action_tx.send(UserAction::QuitWithKind(kind)).is_ok()
}

/// Polls the background-request latch without shutting down the UI while preparation is
/// still cancellable. Returns false only when the action channel has closed.
pub(super) fn poll_background_quit(
    app: &mut TuiApp,
    action_tx: &UnboundedSender<UserAction>,
) -> bool {
    if ui_port::quit_requested() && !app.quit_requested {
        app.quit_requested = true;
        return send_quit_request(action_tx, QuitKind::Ask);
    }
    true
}
