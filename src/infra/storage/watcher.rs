//! Hot reload of the configuration: a background thread polls the metadata of its files. Each
//! file that changes is parsed and swaps in place the parts of `Settings` that it decides, so
//! existing readers see the new values. The others are left alone, with what the user changed
//! since. A file that fails to parse is skipped: what it said before stays active.
//!
//! Polling (mtime + size) instead of a filesystem-event crate keeps the dependency
//! tree unchanged and works the same on every platform.
use super::file::PartFile;
use crate::domain::config::settings::Settings;
use crate::domain::config::store::ConfigPart;
use crate::domain::ui_port::{Kind, announce};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{JoinHandle, spawn};
use std::time::{Duration, Instant, SystemTime};

/// How often the files are checked for modifications.
const POLL_INTERVAL: Duration = Duration::from_millis(500);
/// Quiet period after the last modification before a file is reloaded, so one written in
/// several steps (as editors often do) is read only once it settles.
const DEBOUNCE: Duration = Duration::from_millis(200);

type Stamp = Option<(SystemTime, u64)>;

/// A file, as it was last seen.
struct Watched {
    part: ConfigPart,
    path: PathBuf,
    stamp: Stamp,
    /// Not reloaded yet.
    changed_at: Option<Instant>,
    /// As of the last reload. PenPen does not start with an invalid one.
    is_valid: bool,
}

impl Watched {
    fn new((part, path): (ConfigPart, PathBuf)) -> Self {
        Self {
            stamp: file_stamp(&path),
            part,
            path,
            changed_at: None,
            is_valid: true,
        }
    }

    /// Whether it changed, and has settled since.
    fn take_change(&mut self) -> bool {
        let stamp = file_stamp(&self.path);
        if stamp != self.stamp {
            self.stamp = stamp;
            self.changed_at = Some(Instant::now());
            return false;
        }
        let has_settled = self.changed_at.is_some_and(|v| v.elapsed() >= DEBOUNCE);
        if has_settled {
            self.changed_at = None;
        }
        has_settled
    }

    fn reload(&mut self, settings: &Settings) {
        let was_valid = self.is_valid;
        self.is_valid = reload_part(self.part, &self.path, settings);
        if self.is_valid && !was_valid {
            announce(
                Kind::Done,
                &format!("{}.toml is applied.", self.part.name()),
            );
        }
    }
}

/// A running watcher. Dropping it stops the thread.
pub struct ConfigWatcher {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ConfigWatcher {
    /// Reloads a file into `settings` whenever it changes, appears or goes away.
    pub fn start(files: Vec<(ConfigPart, PathBuf)>, settings: Settings) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let files: Vec<_> = files.into_iter().map(Watched::new).collect();
        let handle = {
            let stop = stop.clone();
            spawn(move || poll_loop(files, &settings, &stop))
        };
        Self {
            stop,
            handle: Some(handle),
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

/// Reloads one file into `settings`, keeping the old values when it is invalid. Returns whether
/// it was valid.
fn reload_part(part: ConfigPart, path: &Path, settings: &Settings) -> bool {
    let name = part.name();
    let file = match PartFile::load(part, path) {
        Ok(file) => file,
        Err(err) => {
            log::warn!("Ignoring an invalid {name}.toml: {err:#}. Keeping the previous one.");
            let message = format!("{name}.toml keeps its previous settings: {err:#}");
            announce(Kind::Warning, &message);
            return false;
        }
    };
    let warning_before = settings.harness.read().merge_review_warning();
    file.apply(settings);
    match part {
        // Never asks the terminal for its theme: this runs in a background thread while
        // the TUI reads stdin, and would get the answer. The one found at startup is kept.
        ConfigPart::Tui => {
            let display = settings.display.read().clone();
            crate::domain::ui_port::set_mascot(display.mascot);
            crate::base::style::set_palette(display.palette);
        }
        ConfigPart::Code => {
            let warning = settings.harness.read().merge_review_warning();
            if let (Some(message), None) = (warning, warning_before) {
                log::warn!("{message}");
                announce(Kind::Warning, message);
            }
        }
        ConfigPart::Config | ConfigPart::Clients | ConfigPart::Tools => {}
    }
    log::info!("Reloaded {name}.toml");
    true
}

fn file_stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn poll_loop(mut files: Vec<Watched>, settings: &Settings, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(POLL_INTERVAL);
        for file in &mut files {
            if file.take_change() {
                file.reload(settings);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConfigWatcher, DEBOUNCE, POLL_INTERVAL, reload_part};
    use crate::domain::config::settings::{AutoMode, DefaultAutoMode, Settings};
    use crate::domain::config::store::ConfigPart;

    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    /// A folder of configuration files.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "penpen-watcher-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self, part: ConfigPart) -> PathBuf {
            self.0.join(format!("{}.toml", part.name()))
        }

        fn write(&self, part: ConfigPart, content: &str) {
            std::fs::write(self.path(part), content).unwrap();
        }

        fn reload(&self, part: ConfigPart, content: &str, settings: &Settings) {
            self.write(part, content);
            reload_part(part, &self.path(part), settings);
        }

        fn watch(&self, settings: &Settings) -> ConfigWatcher {
            let files = ConfigPart::ALL.map(|v| (v, self.path(v)));
            ConfigWatcher::start(files.to_vec(), settings.clone())
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn wait_until(what: &str, is_done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !is_done() {
            assert!(Instant::now() < deadline, "not reloaded in time: {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn reload_swaps_settings_in_place_and_keeps_them_on_an_error() {
        let (folder, settings) = (Folder::new(), Settings::default());
        let keep_last = || settings.sessions.read().compress_keep_last;
        assert_eq!(keep_last(), 6);
        let config = "[history]\ncompress_keep_last = 7\n";
        folder.reload(ConfigPart::Config, config, &settings);
        assert_eq!(keep_last(), 7, "reload must swap the part");
        for invalid in ["[history]\ncompress_keep_last = [1]\n", "[history\n"] {
            folder.reload(ConfigPart::Config, invalid, &settings);
            assert_eq!(
                keep_last(),
                7,
                "an invalid file must not clobber the live settings"
            );
        }
    }

    #[test]
    fn every_file_is_watched_from_the_start_even_when_it_does_not_exist() {
        let (folder, settings) = (Folder::new(), Settings::default());
        folder.write(ConfigPart::Config, "[history]\ncompress_keep_last = 3\n");
        let watcher = folder.watch(&settings);
        std::thread::sleep(POLL_INTERVAL + DEBOUNCE);
        folder.write(ConfigPart::Config, "[history]\ncompress_keep_last = 42\n");
        folder.write(ConfigPart::Clients, "[mistral]\nmodels = [\"a\"]\n");
        // A mistake in one file does not hold up the others.
        folder.write(ConfigPart::Tui, "keybindings = \n");
        folder.write(ConfigPart::Tools, "test_commands = [\"cargo test\"]\n");
        folder.write(ConfigPart::Code, "ask_before_corrections = true\n");
        wait_until("config", || {
            settings.sessions.read().compress_keep_last == 42
        });
        wait_until("clients", || settings.providers.read().clients.len() == 1);
        wait_until("tools", || {
            settings.harness.read().test_commands == ["cargo test"]
        });
        wait_until("code", || settings.harness.read().ask_before_corrections);
        assert_eq!(settings.tui.read().keybindings, "emacs");
        folder.write(ConfigPart::Tui, "keybindings = \"vi\"\n");
        wait_until("tui", || settings.tui.read().keybindings == "vi");
        // Back to the defaults, for this one only.
        std::fs::remove_file(folder.path(ConfigPart::Code)).unwrap();
        wait_until("no code", || {
            !settings.harness.read().ask_before_corrections
        });
        assert_eq!(settings.harness.read().test_commands, ["cargo test"]);
        drop(watcher);
    }

    /// `code.toml` and `tools.toml` decide of the same part, as do `clients.toml` and
    /// `config.toml`.
    #[test]
    fn a_file_only_changes_what_it_decides() {
        let (folder, settings) = (Folder::new(), Settings::default());
        let tools = "oracle_timeout_secs = 7\nread_commands = [\"jq\"]\n";
        folder.reload(ConfigPart::Tools, tools, &settings);
        let code = "audit = \"never\"\n[limits]\ntask_failures = 5\n";
        folder.reload(ConfigPart::Code, code, &settings);
        folder.reload(ConfigPart::Clients, "[mistral]\n", &settings);
        folder.reload(
            ConfigPart::Config,
            "[requests]\nuser_agent = \"me\"\n",
            &settings,
        );
        // What the user changed while PenPen runs.
        settings.display.write().show_tools = false;
        settings.tools.write().use_tools = Some("read".into());

        folder.reload(ConfigPart::Code, "[limits]\ntask_failures = 4\n", &settings);
        {
            let harness = settings.harness.read();
            assert_eq!(harness.limits.task_failures, 4);
            assert_eq!(harness.audit, Default::default(), "no longer in its file");
            assert_eq!(harness.oracle_timeout_secs, 7);
            assert_eq!(harness.read_commands, ["jq"]);
        }
        assert!(!settings.display.read().show_tools);
        assert_eq!(settings.tools.read().use_tools.as_deref(), Some("read"));

        folder.reload(ConfigPart::Tools, "oracle_timeout_secs = 8\n", &settings);
        assert_eq!(settings.harness.read().oracle_timeout_secs, 8);
        assert_eq!(settings.harness.read().limits.task_failures, 4);
        assert_eq!(settings.tools.read().use_tools, None);

        folder.reload(ConfigPart::Config, "", &settings);
        assert_eq!(settings.providers.read().clients.len(), 1);
        assert_eq!(settings.providers.read().user_agent, None);
    }

    #[test]
    fn reload_updates_code_agent_settings() {
        let (folder, settings) = (Folder::new(), Settings::default());
        let agent = "[agents.PenCare]\nmodel = \"mock:review\"\nreasoning = \"high\"\n\
                     temperature = 0.2\n";
        folder.reload(ConfigPart::Code, agent, &settings);
        {
            let harness = settings.harness.read();
            let reviewer = &harness.agents["PenCare"];
            assert_eq!(reviewer.model.as_deref(), Some("mock:review"));
            assert_eq!(reviewer.reasoning, Some(serde_json::json!("high")));
            assert_eq!(reviewer.temperature, Some(0.2));
        }
        folder.reload(ConfigPart::Code, "[agents.PenCare]\n", &settings);
        assert_eq!(
            settings.harness.read().agents["PenCare"],
            crate::domain::config::settings::AgentSettings::default()
        );
    }

    #[test]
    fn reload_preserves_session_auto_mode_and_updates_cycle() {
        let (folder, settings) = (Folder::new(), Settings::default());
        settings.set_auto_mode(AutoMode::YesMan);
        let tui = "auto_modes = [\"normal\", \"test\", \"yes_man\", \"yolo\"]\n";
        folder.reload(ConfigPart::Tui, tui, &settings);
        folder.reload(
            ConfigPart::Config,
            "[requests]\nstream = false\n",
            &settings,
        );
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
        let (folder, settings) = (Folder::new(), Settings::default());
        // Simulate `:auto default code test` without editing tui.toml.
        settings.tui.write().default_auto_mode.code = AutoMode::Test;

        // Unrelated config reload preserves the interactive override.
        folder.reload(ConfigPart::Tui, "status_separator = \"·\"\n", &settings);
        let modes = |chat, code| DefaultAutoMode { chat, code };
        assert_eq!(
            settings.tui.read().default_auto_mode,
            modes(AutoMode::Normal, AutoMode::Test)
        );

        // Explicitly changing `default_auto_mode` in tui.toml applies the new config value.
        let tui = "default_auto_mode = { chat = \"test\", code = \"yes_man\" }\n";
        folder.reload(ConfigPart::Tui, tui, &settings);
        assert_eq!(
            settings.tui.read().default_auto_mode,
            modes(AutoMode::Test, AutoMode::YesMan)
        );
    }
}
