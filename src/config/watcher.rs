//! Hot reload of `config.yaml` and `clients.yaml`: a background thread polls their metadata
//! and, on change, parses them and swaps every `Arc<RwLock<…>>` part of `Settings` in place,
//! so existing readers see the new values. A file that fails to parse is skipped:
//! the previous configuration stays active.
//!
//! Polling (mtime + size) instead of a filesystem-event crate keeps the dependency
//! tree unchanged and works the same on every platform.
use crate::config::clients::ClientsFile;
use crate::config::file::ConfigFile;
use crate::config::settings::Settings;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{JoinHandle, spawn};
use std::time::{Duration, SystemTime};

/// How often the config file is checked for modifications.
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Quiet period after the last modification before the file is reloaded, so a file
/// written in several steps (as editors often do) is read only once it settles.
const DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone)]
pub struct ConfigFiles {
    pub config: PathBuf,
    pub clients: PathBuf,
}

impl ConfigFiles {
    fn stamps(&self) -> [Option<(SystemTime, u64)>; 2] {
        [file_stamp(&self.config), file_stamp(&self.clients)]
    }
}

/// A running watcher. Dropping it stops the thread.
pub struct ConfigWatcher {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ConfigWatcher {
    /// Reloads the files into `settings` whenever one changes.
    pub fn start(files: ConfigFiles, settings: Settings) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let stop = stop.clone();
            spawn(move || poll_loop(files, settings, stop))
        };
        Self {
            stop,
            handle: Some(handle),
        }
    }

    /// Stops the background thread and waits for it to finish.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Reloads the files into `settings`, keeping the old values when one is invalid.
pub fn reload_config(files: &ConfigFiles, settings: &Settings) {
    // Never asks the terminal for its theme: this runs in a background thread while
    // the TUI reads stdin, and would get the answer. The one found at startup is kept.
    let loaded = ConfigFile::load(&files.config)
        .and_then(|config| Ok(config.into_parts(ClientsFile::load(&files.clients)?)));
    match loaded {
        Ok((new_settings, _)) => {
            *settings.providers.write() = new_settings.providers.read().clone();
            *settings.display.write() = new_settings.display.read().clone();
            crate::utils::mascot::set_mascot(new_settings.display.read().mascot);
            crate::utils::style::set_palette(new_settings.display.read().palette.clone());
            let prev_tui = settings.tui.read().clone();
            let mut next_tui = new_settings.tui.read().clone();
            if next_tui.default_auto_mode == prev_tui.config_default_auto_mode {
                next_tui.default_auto_mode = prev_tui.default_auto_mode;
            }
            *settings.tui.write() = next_tui;
            *settings.sessions.write() = new_settings.sessions.read().clone();
            *settings.files.write() = new_settings.files.read().clone();
            *settings.tools.write() = new_settings.tools.read().clone();
            *settings.chat.write() = new_settings.chat.read().clone();
            let prev_warn = settings.harness.read().merge_review_warning();
            let next_harness = new_settings.harness.read().clone();
            let next_warn = next_harness.merge_review_warning();
            *settings.harness.write() = next_harness;
            if let Some(msg) = next_warn
                && prev_warn.is_none()
            {
                log::warn!("{msg}");
                if crate::utils::ui::is_tui() {
                    crate::utils::ui::say!(Warning, "{msg}");
                }
            }
            let current_auto_mode = settings.run.read().auto_mode;
            let mut next_run = new_settings.run.read().clone();
            next_run.auto_mode = current_auto_mode;
            *settings.run.write() = next_run;
            *settings.start.write() = new_settings.start.read().clone();
            *settings.search.write() = new_settings.search.read().clone();
            log::info!("Reloaded the config");
        }
        Err(err) => {
            log::warn!("Ignoring an invalid config: {err:#}. Keeping the previous one.");
            if crate::utils::ui::is_tui() {
                crate::utils::ui::say!(
                    Warning,
                    "Config reload failed (keeping previous settings): {err:#}"
                );
            }
        }
    }
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn poll_loop(files: ConfigFiles, settings: Settings, stop: Arc<AtomicBool>) {
    let mut last_stamp = files.stamps();
    let mut changed_at: Option<std::time::Instant> = None;
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(POLL_INTERVAL);
        let stamp = files.stamps();
        if stamp != last_stamp {
            last_stamp = stamp;
            changed_at = Some(std::time::Instant::now());
        } else if let Some(at) = changed_at
            && at.elapsed() >= DEBOUNCE
        {
            changed_at = None;
            reload_config(&files, &settings);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConfigFiles, ConfigWatcher, DEBOUNCE, POLL_INTERVAL, reload_config};
    use crate::config::settings::Settings;

    use std::io::Write;

    fn temp_config(contents: &str) -> (ConfigFiles, TempfileGuard) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "penpen-watcher-test-{}-{}.yaml",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        let files = ConfigFiles {
            config: path.clone(),
            clients: path.with_extension("clients"),
        };
        (files, TempfileGuard(path))
    }

    struct TempfileGuard(std::path::PathBuf);
    impl Drop for TempfileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn reload_swaps_settings_in_place() {
        let (files, _guard) = temp_config("history: { compress_keep_last: 7 }\n");
        let settings = Settings::default();
        assert_eq!(settings.sessions.read().compress_keep_last, 6);

        reload_config(&files, &settings);
        assert_eq!(
            settings.sessions.read().compress_keep_last,
            7,
            "reload must swap the part"
        );
    }

    #[test]
    fn reload_keeps_old_config_on_parse_error() {
        let (files, _guard) = temp_config("history: { compress_keep_last: 7 }\n");
        let settings = Settings::default();
        reload_config(&files, &settings);
        assert_eq!(settings.sessions.read().compress_keep_last, 7);

        std::fs::write(
            &files.config,
            "history: { compress_keep_last: [not, a, number] }\n",
        )
        .unwrap();
        reload_config(&files, &settings);
        assert_eq!(
            settings.sessions.read().compress_keep_last,
            7,
            "an invalid file must not clobber the live settings"
        );
    }

    #[test]
    fn watcher_picks_up_external_changes_and_stops() {
        let (files, _guard) = temp_config("history: { compress_keep_last: 3 }\n");
        let settings = Settings::default();
        let watcher = ConfigWatcher::start(files.clone(), settings.clone());

        // Wait for the first stamp to settle, then change the file: the watcher
        // must apply the new value without a restart.
        std::thread::sleep(POLL_INTERVAL * 2 + DEBOUNCE);
        std::fs::write(&files.config, "history: { compress_keep_last: 42 }\n").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while settings.sessions.read().compress_keep_last != 42 {
            assert!(
                std::time::Instant::now() < deadline,
                "watcher did not reload the config in time (compress_keep_last={})",
                settings.sessions.read().compress_keep_last
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        watcher.stop();
    }
    #[test]
    fn reload_updates_code_agent_settings() {
        let (files, _guard) = temp_config(
            "code:\n  agents:\n    reviewer:\n      model: mock:review\n      reasoning: high\n      temperature: 0.2\n",
        );
        let settings = Settings::default();
        reload_config(&files, &settings);
        {
            let harness = settings.harness.read();
            let reviewer = &harness.agents["reviewer"];
            assert_eq!(reviewer.model.as_deref(), Some("mock:review"));
            assert_eq!(reviewer.reasoning, Some(serde_json::json!("high")));
            assert_eq!(reviewer.temperature, Some(0.2));
        }

        std::fs::write(
            &files.config,
            "code:\n  agents:\n    reviewer:\n      model: null\n      reasoning: null\n      temperature: null\n",
        )
        .unwrap();
        reload_config(&files, &settings);
        let harness = settings.harness.read();
        assert_eq!(
            harness.agents["reviewer"],
            crate::config::settings::AgentSettings::default()
        );
    }

    #[test]
    fn reload_preserves_session_auto_mode_and_updates_cycle() {
        use crate::config::settings::AutoMode;

        let (files, _guard) = temp_config("tui:\n  auto_modes: [normal, test, yes_man, yolo]\n");
        let settings = Settings::default();
        settings.set_auto_mode(AutoMode::YesMan);

        reload_config(&files, &settings);
        assert_eq!(settings.auto_mode(), AutoMode::YesMan);
        assert_eq!(
            settings.tui.read().auto_modes,
            vec![
                AutoMode::Normal,
                AutoMode::Test,
                AutoMode::YesMan,
                AutoMode::Yolo
            ]
        );
    }

    #[test]
    fn reload_preserves_interactive_default_auto_mode_until_config_changes_it() {
        use crate::config::settings::{AutoMode, DefaultAutoMode};

        let (files, _guard) = temp_config("tui:\n  status_separator: '·'\n");
        let settings = Settings::default();
        // Simulate `:auto default code test` without editing config.yaml.
        settings.tui.write().default_auto_mode.code = AutoMode::Test;

        // Unrelated config reload preserves the interactive override.
        reload_config(&files, &settings);
        assert_eq!(
            settings.tui.read().default_auto_mode,
            DefaultAutoMode {
                chat: AutoMode::Normal,
                code: AutoMode::Test,
            }
        );

        // Explicitly changing `default_auto_mode` in config.yaml applies the new config value.
        std::fs::write(
            &files.config,
            "tui:\n  default_auto_mode:\n    chat: test\n    code: yes_man\n",
        )
        .unwrap();
        reload_config(&files, &settings);
        assert_eq!(
            settings.tui.read().default_auto_mode,
            DefaultAutoMode {
                chat: AutoMode::Test,
                code: AutoMode::YesMan,
            }
        );
    }
}
