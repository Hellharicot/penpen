//! Persistent user UI preferences (display toggles and interactive `:auto default` choices),
//! stored in `~/.config/penpen/ui_state.yaml` so they survive across sessions and restarts
//! without modifying the user's hand-edited `config.yaml`.
use super::paths::ensure_parent_exists;
use crate::domain::config::settings::{AutoMode, Settings};

use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use std::fs;
use std::path::Path;
use std::sync::LazyLock;

static FILE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

const HEADER: &str = "# PenPen UI preferences — updated automatically when you toggle views or run `:auto default`.\n";

/// Persisted interactive overrides for per-mode default auto-approval modes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultAutoModeOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat: Option<AutoMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<AutoMode>,
}

impl DefaultAutoModeOverrides {
    pub fn is_empty(&self) -> bool {
        self.chat.is_none() && self.code.is_none()
    }
}

/// User display toggles and interactive default auto-mode choices persisted between sessions.
/// Each field is `Option<...>` so untouched settings continue to inherit from `config.yaml`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_thinking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_progress: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mouse: Option<bool>,
    #[serde(skip_serializing_if = "DefaultAutoModeOverrides::is_empty")]
    pub default_auto_mode: DefaultAutoModeOverrides,
}

impl UiState {
    pub fn is_empty(&self) -> bool {
        self.show_thinking.is_none()
            && self.show_tools.is_none()
            && self.show_progress.is_none()
            && self.split.is_none()
            && self.mouse.is_none()
            && self.default_auto_mode.is_empty()
    }

    /// Loads persisted UI preferences from `path`. Missing or unreadable files yield defaults.
    pub fn load(path: &Path) -> Self {
        let Ok(content) = fs::read_to_string(path) else {
            return Self::default();
        };
        if content.trim().is_empty() {
            return Self::default();
        }
        match serde_yaml_ng::from_str(&content) {
            Ok(state) => state,
            Err(err) => {
                log::warn!("Ignoring malformed UI state '{}': {err}", path.display());
                Self::default()
            }
        }
    }

    /// Persists `self` atomically to `path`.
    pub fn save(&self, path: &Path) -> Result<()> {
        ensure_parent_exists(path)?;
        let body = if self.is_empty() {
            "{}\n".to_string()
        } else {
            serde_yaml_ng::to_string(self).context("Failed to serialize UI state")?
        };
        let payload = format!("{HEADER}{body}");
        let tmp = path.with_extension("yaml.tmp");
        fs::write(&tmp, &payload)
            .with_context(|| format!("Failed to write '{}'", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| {
            let _ = fs::remove_file(&tmp);
            format!("Failed to save UI state '{}'", path.display())
        })?;
        Ok(())
    }

    /// Atomically loads `path`, applies `f`, saves back, and returns the updated state.
    /// Synchronized across threads so TUI toggles and REPL commands never clobber each other.
    pub fn update_file<F: FnOnce(&mut Self)>(path: &Path, f: F) -> Result<Self> {
        let _guard = FILE_LOCK.lock();
        let mut state = Self::load(path);
        f(&mut state);
        state.save(path)?;
        Ok(state)
    }

    /// Applies any persisted overrides on top of settings loaded from `config.yaml`.
    pub fn apply_to_settings(&self, settings: &Settings) {
        if self.show_thinking.is_some() || self.show_tools.is_some() {
            let mut display = settings.display.write();
            if let Some(show_thinking) = self.show_thinking {
                display.show_thinking = show_thinking;
            }
            if let Some(show_tools) = self.show_tools {
                display.show_tools = show_tools;
            }
        }
        if !self.default_auto_mode.is_empty() {
            let mut tui = settings.tui.write();
            if let Some(chat) = self.default_auto_mode.chat {
                tui.default_auto_mode.chat = chat;
            }
            if let Some(code) = self.default_auto_mode.code {
                tui.default_auto_mode.code = code;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "penpen-ui-state-test-{}-{}.yaml",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn missing_or_malformed_file_returns_defaults() {
        let path = temp_path();
        assert_eq!(UiState::load(&path), UiState::default());

        fs::write(&path, "not: [valid: yaml").unwrap();
        assert_eq!(UiState::load(&path), UiState::default());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn update_file_round_trips_and_preserves_unrelated_fields() {
        let path = temp_path();
        let updated = UiState::update_file(&path, |s| {
            s.show_thinking = Some(false);
            s.show_tools = Some(false);
        })
        .unwrap();
        assert_eq!(updated.show_thinking, Some(false));
        assert_eq!(updated.show_tools, Some(false));

        let updated2 = UiState::update_file(&path, |s| {
            s.default_auto_mode.code = Some(AutoMode::Test);
        })
        .unwrap();
        assert_eq!(updated2.show_thinking, Some(false));
        assert_eq!(updated2.show_tools, Some(false));
        assert_eq!(updated2.default_auto_mode.chat, None);
        assert_eq!(updated2.default_auto_mode.code, Some(AutoMode::Test));

        let reloaded = UiState::load(&path);
        assert_eq!(reloaded, updated2);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn apply_to_settings_overrides_only_present_fields() {
        let settings = Settings::default();
        settings.display.write().show_thinking = false;
        settings.tui.write().default_auto_mode.chat = AutoMode::YesMan;

        let state = UiState {
            show_tools: Some(false),
            default_auto_mode: DefaultAutoModeOverrides {
                chat: None,
                code: Some(AutoMode::Test),
            },
            ..Default::default()
        };
        state.apply_to_settings(&settings);

        assert!(
            !settings.display.read().show_thinking,
            "unset field keeps config value"
        );
        assert!(
            !settings.display.read().show_tools,
            "set field overrides config"
        );
        assert_eq!(settings.tui.read().default_auto_mode.chat, AutoMode::YesMan);
        assert_eq!(settings.tui.read().default_auto_mode.code, AutoMode::Test);
    }
}
