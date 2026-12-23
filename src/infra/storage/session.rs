//! Loading, saving and leaving a session, and exporting it for `:info`.
use crate::base::{ensure_parent_exists, get_env_name, list_file_names};
use crate::domain::config::settings::ProviderSettings;
use crate::domain::conversation::role::{Role, RoleLike};
use crate::domain::conversation::usage::format_cost;
use crate::domain::session::state::{QuitKind, Session};
use crate::domain::ui_port::{self as ui, say};
use crate::infra::client::retrieve_model;
use crate::infra::storage::paths;

use anyhow::{Context, Result, bail};
use serde_json::json;

use std::env;
use std::fs::{read_to_string, write};
use std::path::{Path, PathBuf};

#[cfg(test)]
thread_local! {
    static TEST_SESSIONS_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only, thread-local session directory override.  Unlike changing the
/// process environment, this cannot leak a temporary directory into another
/// parallel test.
#[cfg(test)]
pub(crate) fn with_test_sessions_dir<T>(dir: PathBuf, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<PathBuf>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_SESSIONS_DIR.with(|slot| slot.replace(self.0.take()));
        }
    }
    let previous = TEST_SESSIONS_DIR.with(|slot| slot.replace(Some(dir)));
    let _reset = Reset(previous);
    f()
}

/// Resolves the configured sessions directory from env or local project paths.
pub fn default_sessions_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_SESSIONS_DIR.with(|slot| slot.borrow().clone()) {
        return dir;
    }
    match env::var(get_env_name("sessions_dir")) {
        Ok(value) => PathBuf::from(value),
        Err(_) => paths::local_path(paths::SESSIONS_DIR_NAME),
    }
}

/// Lists saved session names in `dir`; those in subfolders are named `folder/session`.
pub fn list_sessions_in(dir: &Path) -> Vec<String> {
    let mut names = list_file_names(dir, ".yaml");
    for folder in list_file_names(dir, "") {
        // Unnamed sessions are only completed after `_/`.
        if folder != "_" && dir.join(&folder).is_dir() {
            let sessions = list_file_names(dir.join(&folder), ".yaml");
            names.extend(sessions.iter().map(|v| format!("{folder}/{v}")));
        }
    }
    names
}

/// The session-local action selected while preparing a quit.
///
/// The optional boolean is the original confirmation answer.  Keeping it on
/// the action makes the Yes/No/Escape mapping explicit and lossless.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuitAction {
    Keep,
    Save(Option<bool>),
    Discard(Option<bool>),
    Cancel(Option<bool>),
}

/// A read-only description of what committing a session quit may do.
///
/// Planning does not save or otherwise change the session.  The destination
/// fields are populated only for a Save action; `is_repl` is retained so the
/// commit can use the same output mode as the original session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionQuitPlan {
    pub action: QuitAction,
    pub session_name: Option<String>,
    pub session_path: Option<PathBuf>,
    pub is_repl: bool,
}

/// `name`, or `folder/name`: a session stays in the folder of sessions.
pub(crate) fn check_session_name(name: &str) -> Result<(), String> {
    let is_plain = |part: &str| {
        !matches!(part, "" | "." | "..")
            && !part.contains('\\')
            // `C:name` is on another drive.
            && !(cfg!(windows) && part.contains(':'))
    };
    let parts: Vec<&str> = name.split('/').collect();
    match parts.len() <= 2 && parts.into_iter().all(is_plain) {
        true => Ok(()),
        false => Err(format!(
            "Invalid session name '{name}': use `name`, or `folder/name`"
        )),
    }
}

/// A name by the date for a temporary session, in `_/`, that no other has.
pub(crate) fn dated_name(dir: &Path) -> String {
    let date = jiff::Zoned::now().strftime("%Y%m%dT%H%M%S").to_string();
    let mut name = date.clone();
    let mut count = 1;
    while dir.join(format!("{name}.yaml")).exists() {
        count += 1;
        name = format!("{date}-{count}");
    }
    name
}

impl Session {
    pub fn load(
        providers: &ProviderSettings,
        name: &str,
        path: &Path,
        load_role: impl FnOnce(&str) -> Option<Role>,
    ) -> Result<Self> {
        let content = read_to_string(path)
            .with_context(|| format!("Failed to load session {} at {}", name, path.display()))?;
        let mut session: Self =
            serde_yaml_ng::from_str(&content).with_context(|| format!("Invalid session {name}"))?;

        session.model = retrieve_model(providers, &session.model_id)?;

        // Archived unnamed sessions live in `_/`, named by date.
        if name.starts_with("_/") {
            session.name = None;
            session.path = None;
        } else {
            session.name = Some(name.to_string());
            session.path = Some(path.display().to_string());
        }

        if let Some(role_name) = &session.role_name
            && let Some(role) = load_role(role_name)
        {
            session.role_prompt = role.prompt().to_string();
            session.compress_threshold = role.compress_threshold();
            session.compress_keep_last = role.compress_keep_last();
            session.compress_merge = role.compress_merge();
        }

        session.put_summary_first();
        session.update_tokens();
        session.guess_missing_cost();

        Ok(session)
    }

    pub fn export(&self) -> Result<String> {
        let mut data = json!({
            "path": self.path,
            "model": self.model().id(),
        });
        if let Some(temperature) = self.temperature() {
            data["temperature"] = temperature.into();
        }
        if let Some(top_p) = self.top_p() {
            data["top_p"] = top_p.into();
        }
        if let Some(use_tools) = self.use_tools() {
            data["use_tools"] = use_tools.into();
        }
        if let Some(save_session) = self.save_session() {
            data["save_session"] = save_session.into();
        }
        let context = self.context_size();
        let percent = context.percent();
        data["context_tokens"] = context.tokens.into();
        if self.total_input_tokens > 0
            || self.total_output_tokens > 0
            || self.subagent_cost_usd > 0.0
        {
            data["billed_input_tokens"] = self.total_input_tokens.into();
            data["billed_cached_tokens"] = self.total_cached_tokens.into();
            data["billed_output_tokens"] = self.total_output_tokens.into();
            if self.subagent_input_tokens > 0 || self.subagent_output_tokens > 0 {
                data["subagent_input_tokens"] = self.subagent_input_tokens.into();
                data["subagent_cached_tokens"] = self.subagent_cached_tokens.into();
                data["subagent_output_tokens"] = self.subagent_output_tokens.into();
                data["subagent_cost_usd"] = format_cost(self.subagent_cost_usd).into();
            }
            if let Some(cost) = self.total_cost() {
                data["total_cost_usd"] = format_cost(cost).into();
            }
            let notes = self.cost_notes();
            if !notes.is_empty() {
                data["cost_note"] = notes.join(", ").into();
            }
        }
        if let Some(max_input_tokens) = self.model().max_input_tokens() {
            data["max_input_tokens"] = max_input_tokens.into();
        }
        if percent != 0.0 {
            data["context/max"] = format!("{percent}%").into();
        }
        data["messages"] = json!(self.messages);

        let output = serde_yaml_ng::to_string(&data).with_context(|| {
            format!(
                "Unable to show info about session '{}'",
                self.display_name()
            )
        })?;
        Ok(output)
    }

    pub fn set_save_session(&mut self, value: Option<bool>) {
        if self.save_session != value {
            self.save_session = value;
            self.dirty = true;
        }
    }

    /// Prepare a quit without changing the session or writing a session file.
    ///
    /// In particular, the non-quit `save_session` policy must not bypass the
    /// confirmation for a dirty REPL session.  An unnamed save destination is
    /// chosen here, using the same collision-safe archive name as the existing
    /// save path, so commit never needs to ask for another name.
    pub fn plan_quit(
        &self,
        session_dir: &Path,
        is_repl: bool,
        kind: QuitKind,
    ) -> Result<SessionQuitPlan> {
        let keep = || SessionQuitPlan {
            action: QuitAction::Keep,
            session_name: None,
            session_path: None,
            is_repl,
        };

        // DEV/RAM-only sessions are not persisted.  Empty sessions are no-ops
        // even when some other setting marked them dirty.
        if self.is_empty() || !self.dirty || !is_repl {
            return Ok(keep());
        }

        let action = match kind {
            QuitKind::Ask => match ui::confirm("Save session?", false) {
                Some(true) => QuitAction::Save(Some(true)),
                Some(false) => QuitAction::Discard(Some(false)),
                None => QuitAction::Cancel(None),
            },
            QuitKind::SaveAndQuit => QuitAction::Save(Some(true)),
        };

        let (session_name, session_path) = match action {
            QuitAction::Save(_) => match self.name.clone() {
                Some(name) => {
                    let path = session_dir.join(format!("{name}.yaml"));
                    (Some(name), Some(path))
                }
                None => {
                    let archive_dir = session_dir.join("_");
                    let dated = dated_name(&archive_dir);
                    let path = archive_dir.join(format!("{dated}.yaml"));
                    (Some(format!("_/{dated}")), Some(path))
                }
            },
            QuitAction::Keep | QuitAction::Discard(_) | QuitAction::Cancel(_) => (None, None),
        };

        Ok(SessionQuitPlan {
            action,
            session_name,
            session_path,
            is_repl,
        })
    }

    /// Commit a plan prepared by `plan_quit`.
    ///
    /// Only a planned Save writes.  Conversation removal and worker cleanup
    /// belong to the caller; this session-level operation deliberately does
    /// not call the old prompting `exit` path.  Keep, Discard, and Cancel leave
    /// messages and the dirty flag untouched.
    pub fn commit_quit(&mut self, plan: SessionQuitPlan) -> Result<()> {
        if let QuitAction::Save(_) = plan.action {
            let session_name = plan
                .session_name
                .context("A planned session quit save has no session name")?;
            let session_path = plan
                .session_path
                .context("A planned session quit save has no session path")?;
            check_session_name(&session_name).map_err(anyhow::Error::msg)?;
            self.save(&session_name, &session_path, plan.is_repl)?;
        }
        Ok(())
    }

    pub fn exit(&mut self, session_dir: &Path, is_repl: bool) -> Result<()> {
        let save_session = self.save_session();
        if self.dirty && !self.is_empty() && save_session != Some(false) {
            let mut session_dir = session_dir.to_path_buf();
            let session_name = match save_session {
                None => {
                    if !is_repl {
                        return Ok(());
                    }
                    if ui::confirm("Save session?", false) != Some(true) {
                        return Ok(());
                    }
                    match self.name.clone() {
                        Some(name) => name,
                        None => {
                            let Some(name) = ui::ask_valid("Session name:", check_session_name)
                            else {
                                return Ok(());
                            };
                            name
                        }
                    }
                }
                Some(true) => match self.name.clone() {
                    Some(name) => name,
                    None => {
                        session_dir = session_dir.join("_");
                        ensure_parent_exists(&session_dir).with_context(|| {
                            format!("Failed to create directory '{}'", session_dir.display())
                        })?;
                        dated_name(&session_dir)
                    }
                },
                Some(false) => unreachable!(),
            };
            let session_path = session_dir.join(format!("{session_name}.yaml"));
            self.save(&session_name, &session_path, is_repl)?;
        }
        Ok(())
    }

    pub fn save(&mut self, session_name: &str, session_path: &Path, is_repl: bool) -> Result<()> {
        ensure_parent_exists(session_path)?;

        self.path = Some(session_path.display().to_string());

        let content = serde_yaml_ng::to_string(&self)
            .with_context(|| format!("Failed to serde session '{}'", self.display_name()))?;
        write(session_path, content).with_context(|| {
            format!(
                "Failed to write session '{}' to '{}'",
                self.display_name(),
                session_path.display()
            )
        })?;

        if is_repl {
            say!(Done, "Saved the session to '{}'.", session_path.display());
        }

        if self.name.as_deref() != Some(session_name) {
            self.name = Some(session_name.to_string());
        }

        self.dirty = false;

        Ok(())
    }

    pub fn guard_empty(&self) -> Result<()> {
        if !self.is_empty() {
            bail!(
                "Cannot perform this operation because the session has messages, please `:clear` or `:new` first."
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::client::{Message, MessageContent, MessageRole};
    use crate::domain::ui_port::recorder;

    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    fn quit_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-quit-{label}-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn quit_session(
        name: Option<&str>,
        save_session: Option<bool>,
        dirty: bool,
        empty: bool,
    ) -> Session {
        let mut session = Session::new(Role::parse("", ""), save_session, name);
        session.save_session = save_session;
        if !empty {
            session.messages_mut().push(Message::new(
                MessageRole::User,
                MessageContent::Text("unsaved question".into()),
            ));
        }
        session.dirty = dirty;
        session
    }

    #[test]
    fn quit_plan_keeps_clean_and_empty_sessions_without_a_prompt() {
        for (label, empty, dirty) in [("empty", true, true), ("clean", false, false)] {
            let dir = quit_temp_dir(label);
            let mut session = quit_session(Some("planned"), None, dirty, empty);
            let mut plan = None;
            recorder::record(&[], || {
                plan = Some(session.plan_quit(&dir, true, QuitKind::Ask).unwrap());
            });
            let plan = plan.unwrap();
            assert_eq!(plan.action, QuitAction::Keep);
            session.commit_quit(plan).unwrap();
            assert!(!dir.exists());
            assert_eq!(session.dirty, dirty);
            fs::remove_dir_all(dir).ok();
        }
    }

    #[test]
    fn quit_plan_prompts_for_all_save_policies_and_preserves_answers() {
        for save_session in [None, Some(true), Some(false)] {
            for (answers, expected) in [
                (vec!["yes"], QuitAction::Save(Some(true))),
                (vec!["no"], QuitAction::Discard(Some(false))),
                (vec![], QuitAction::Cancel(None)),
            ] {
                let dir = quit_temp_dir("answers");
                let session = quit_session(Some("planned"), save_session, true, false);
                let mut plan = None;
                recorder::record(&answers, || {
                    plan = Some(session.plan_quit(&dir, true, QuitKind::Ask).unwrap());
                });
                let plan = plan.unwrap();
                assert_eq!(plan.action, expected, "save_session={save_session:?}");
                assert!(session.dirty);
                assert_eq!(session.messages().len(), 1);
                assert!(!dir.exists(), "planning must not write");
                fs::remove_dir_all(dir).ok();
            }
        }
    }

    #[test]
    fn quit_commit_saves_only_the_planned_destination() {
        let dir = quit_temp_dir("commit-save");
        let mut session = quit_session(Some("planned"), Some(false), true, false);
        let mut plan = None;
        recorder::record(&["yes"], || {
            plan = Some(session.plan_quit(&dir, true, QuitKind::Ask).unwrap());
        });
        let plan = plan.unwrap();
        let path = plan.session_path.clone().unwrap();
        assert_eq!(path, dir.join("planned.yaml"));
        assert!(!path.exists());

        session.commit_quit(plan).unwrap();
        assert!(path.exists());
        assert!(!session.dirty);
        assert_eq!(session.messages().len(), 1);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn quit_cancel_and_discard_preserve_session_state_and_do_not_write() {
        for (answers, expected) in [
            (vec![], QuitAction::Cancel(None)),
            (vec!["no"], QuitAction::Discard(Some(false))),
        ] {
            let dir = quit_temp_dir("preserve");
            let mut session = quit_session(Some("planned"), Some(true), true, false);
            let mut plan = None;
            recorder::record(&answers, || {
                plan = Some(session.plan_quit(&dir, true, QuitKind::Ask).unwrap());
            });
            let plan = plan.unwrap();
            assert_eq!(plan.action, expected);
            session.commit_quit(plan).unwrap();
            assert!(session.dirty);
            assert_eq!(session.messages().len(), 1);
            assert_eq!(session.messages()[0].content.to_text(), "unsaved question");
            assert!(!dir.exists());
            fs::remove_dir_all(dir).ok();
        }
    }

    #[test]
    fn wq_save_and_quit_keeps_empty_and_clean_sessions_without_writing() {
        for (label, empty, dirty) in [("empty", true, true), ("clean", false, false)] {
            let dir = quit_temp_dir(&format!("wq-{label}"));
            let mut session = quit_session(Some("planned"), None, dirty, empty);
            let original_name = session.name().map(str::to_string);
            let original_messages = session.messages().len();
            let mut plan = None;
            recorder::record(&[], || {
                plan = Some(
                    session
                        .plan_quit(&dir, true, QuitKind::SaveAndQuit)
                        .unwrap(),
                );
            });
            let plan = plan.unwrap();
            assert_eq!(plan.action, QuitAction::Keep);
            assert_eq!(session.name(), original_name.as_deref());
            assert_eq!(session.messages().len(), original_messages);
            assert_eq!(session.dirty, dirty);
            assert!(!dir.exists(), "planning must not write");

            recorder::record(&[], || session.commit_quit(plan).unwrap());
            assert!(!dir.exists(), "Keep must not write");
            assert_eq!(session.dirty, dirty);
            fs::remove_dir_all(dir).ok();
        }
    }

    #[test]
    fn wq_save_and_quit_saves_named_dirty_sessions_for_every_policy() {
        for (index, save_session) in [None, Some(true), Some(false)].into_iter().enumerate() {
            let dir = quit_temp_dir(&format!("wq-named-{index}"));
            let mut session = quit_session(Some("planned"), save_session, true, false);
            let mut plan = None;
            recorder::record(&[], || {
                plan = Some(
                    session
                        .plan_quit(&dir, true, QuitKind::SaveAndQuit)
                        .unwrap(),
                );
            });
            let plan = plan.unwrap();
            assert_eq!(plan.action, QuitAction::Save(Some(true)));
            let path = plan.session_path.clone().unwrap();
            assert_eq!(path, dir.join("planned.yaml"));
            assert!(session.dirty);
            assert_eq!(session.name(), Some("planned"));
            assert_eq!(session.messages().len(), 1);
            assert!(!dir.exists(), "planning must not write");

            recorder::record(&[], || session.commit_quit(plan).unwrap());
            assert!(path.is_file());
            assert!(!session.dirty);
            assert_eq!(session.messages().len(), 1);
            fs::remove_dir_all(dir).ok();
        }
    }

    #[test]
    fn wq_save_and_quit_write_failure_preserves_the_dirty_session() {
        let dir = quit_temp_dir("wq-write-failure");
        let mut session = quit_session(Some("planned"), None, true, false);
        let mut plan = None;
        recorder::record(&[], || {
            plan = Some(
                session
                    .plan_quit(&dir, true, QuitKind::SaveAndQuit)
                    .unwrap(),
            );
        });
        let plan = plan.unwrap();
        let path = plan.session_path.clone().unwrap();
        fs::create_dir_all(&path).unwrap();

        let mut result = None;
        recorder::record(&[], || {
            result = Some(session.commit_quit(plan));
        });
        assert!(result.unwrap().is_err());
        assert!(session.dirty);
        assert_eq!(session.name(), Some("planned"));
        assert_eq!(session.messages().len(), 1);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn wq_save_and_quit_rejects_an_invalid_named_destination() {
        let dir = quit_temp_dir("wq-invalid-name");
        let mut session = quit_session(Some("../escape"), None, true, false);
        let mut plan = None;
        recorder::record(&[], || {
            plan = Some(
                session
                    .plan_quit(&dir, true, QuitKind::SaveAndQuit)
                    .unwrap(),
            );
        });
        let mut result = None;
        recorder::record(&[], || {
            result = Some(session.commit_quit(plan.unwrap()));
        });
        assert!(result.unwrap().is_err());
        assert!(session.dirty);
        assert!(!dir.exists());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn wq_save_and_quit_auto_archives_an_unnamed_session_without_prompting() {
        let dir = quit_temp_dir("wq-unnamed");
        let mut session = quit_session(None, Some(false), true, false);
        let mut plan = None;
        recorder::record(&[], || {
            plan = Some(
                session
                    .plan_quit(&dir, true, QuitKind::SaveAndQuit)
                    .unwrap(),
            );
        });
        let plan = plan.unwrap();
        assert_eq!(plan.action, QuitAction::Save(Some(true)));
        let path = plan.session_path.clone().unwrap();
        assert_eq!(path.parent(), Some(dir.join("_").as_path()));
        assert!(session.dirty);
        assert_eq!(session.name(), None);
        assert_eq!(session.messages().len(), 1);
        assert!(!dir.exists(), "planning must not create directories");

        recorder::record(&[], || session.commit_quit(plan).unwrap());
        assert!(path.is_file());
        assert!(!session.dirty);
        assert!(session.name().is_some_and(|name| name.starts_with("_/")));
        fs::remove_dir_all(dir).ok();
    }
}
