use super::super::app::AtMentionExtractor;
use super::super::event::{ChatTabId, CircuitId};
use crate::base::AbortSignal;
use crate::domain::commands::completion::CompletionCandidate;
use crate::domain::config::settings::{Settings, TuiSettings};
use crate::domain::session::state::QuitKind;
use crate::domain::tui_host::{TuiContext, TuiFlow, TuiHarness};

use anyhow::Result;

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

pub(super) enum UserAction {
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

pub(super) fn quit_action_for_flow(flow: TuiFlow) -> Option<UserAction> {
    match flow {
        TuiFlow::Quit(kind) => Some(UserAction::QuitWithKind(kind)),
        TuiFlow::Continue | TuiFlow::Silent => None,
    }
}

pub(super) enum TabWork {
    Submit(String),
    OpenFiles,
}

pub(super) enum CodeWork {
    EnterDev { from_chat_tab: ChatTabId },
    FirstMessage(String),
    Submit(String),
    OpenFiles,
}

/// Shared registry of open chat tabs and the CODE-mode context, read non-blockingly by the
/// render thread for instant status bar updates, Tab completion, and per-tab `Ctrl+C` aborts.
#[derive(Clone)]
pub(super) struct TabRegistry {
    pub(super) is_dev: bool,
    pub(super) active_chat_tab: ChatTabId,
    pub(super) code_config: Arc<dyn TuiContext>,
    pub(super) chat_tabs: Vec<(ChatTabId, Arc<dyn TuiContext>, AbortSignal)>,
}

impl TabRegistry {
    pub(super) fn active_config(&self) -> Arc<dyn TuiContext> {
        if self.is_dev {
            return self.code_config.clone();
        }
        self.config_for(self.active_chat_tab)
            .unwrap_or_else(|| self.chat_tabs[0].1.clone())
    }

    pub(super) fn config_for(&self, id: ChatTabId) -> Option<Arc<dyn TuiContext>> {
        self.chat_tabs
            .iter()
            .find(|(tab_id, _, _)| *tab_id == id)
            .map(|(_, cfg, _)| cfg.clone())
    }

    pub(super) fn abort_for(&self, id: ChatTabId) -> Option<AbortSignal> {
        self.chat_tabs
            .iter()
            .find(|(tab_id, _, _)| *tab_id == id)
            .map(|(_, _, sig)| sig.clone())
    }

    pub(super) fn chat_tab_titles(&self) -> Vec<(ChatTabId, String)> {
        self.chat_tabs
            .iter()
            .filter_map(|(id, cfg, _)| cfg.try_tab_title().map(|title| (*id, title)))
            .collect()
    }

    pub(super) fn find_open_session(&self, name: &str) -> Option<ChatTabId> {
        self.chat_tabs.iter().find_map(|(id, cfg, _)| {
            (cfg.open_session_name().as_deref() == Some(name)).then_some(*id)
        })
    }
}
