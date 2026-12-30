//! Loading, saving and leaving a session, and exporting it for `:info`.
use crate::base::{ensure_parent_exists, get_env_name, list_file_names};
use crate::domain::client::Model;
use crate::domain::conversation::role::Role;
use crate::domain::session::state::{QuitKind, Session};
use crate::domain::session::store::{
    QuitAction, SessionQuitPlan, SessionStore, check_session_name,
};
use crate::domain::ui_port::{self as ui, say};
use crate::infra::storage::paths;

use anyhow::{Context, Result};

use std::env;
use std::fs::{read_to_string, write};
use std::path::{Path, PathBuf};

/// Default [`SessionStore`] backed by `default_sessions_dir()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct InfraSessionStore;

impl SessionStore for InfraSessionStore {
    fn sessions_dir(&self) -> PathBuf {
        default_sessions_dir()
    }

    fn list_sessions(&self) -> Vec<String> {
        list_sessions_in(&self.sessions_dir())
    }

    fn list_saved_temp_sessions(&self) -> Vec<String> {
        list_file_names(self.sessions_dir().join("_"), ".json")
    }

    fn load_session(
        &self,
        name: &str,
        path: &Path,
        resolve_model: &mut dyn FnMut(&str) -> Result<Model>,
        load_role: &mut dyn FnMut(&str) -> Option<Role>,
    ) -> Result<Session> {
        load_session(name, path, resolve_model, load_role)
    }

    fn plan_quit(
        &self,
        session: &Session,
        is_repl: bool,
        kind: QuitKind,
    ) -> Result<SessionQuitPlan> {
        plan_quit(session, &self.sessions_dir(), is_repl, kind)
    }

    fn commit_quit(&self, session: &mut Session, plan: SessionQuitPlan) -> Result<()> {
        commit_quit(session, plan)
    }

    fn exit_session(&self, session: &mut Session, is_repl: bool) -> Result<()> {
        exit_session(session, &self.sessions_dir(), is_repl)
    }

    fn save_session(
        &self,
        session: &mut Session,
        session_name: &str,
        session_path: &Path,
        is_repl: bool,
    ) -> Result<()> {
        save_session(session, session_name, session_path, is_repl)
    }

    fn new_dated_temp_name(&self) -> Result<String> {
        let dir = self.sessions_dir().join("_");
        paths::ensure_parent_exists(&dir)?;
        Ok(format!("_/{}", dated_name(&dir)))
    }
}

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
    let mut names = list_file_names(dir, ".json");
    for folder in list_file_names(dir, "") {
        // Unnamed sessions are only completed after `_/`.
        if folder != "_" && dir.join(&folder).is_dir() {
            let sessions = list_file_names(dir.join(&folder), ".json");
            names.extend(sessions.iter().map(|v| format!("{folder}/{v}")));
        }
    }
    names
}

/// A name by the date for a temporary session, in `_/`, that no other has.
pub(crate) fn dated_name(dir: &Path) -> String {
    let date = jiff::ZonedDateTime::now()
        .strftime("%Y%m%dT%H%M%S")
        .to_string();
    let mut name = date.clone();
    let mut count = 1;
    while dir.join(format!("{name}.json")).exists() {
        count += 1;
        name = format!("{date}-{count}");
    }
    name
}

pub fn load_session(
    name: &str,
    path: &Path,
    resolve_model: impl FnOnce(&str) -> Result<Model>,
    load_role: impl FnOnce(&str) -> Option<Role>,
) -> Result<Session> {
    let content = read_to_string(path)
        .with_context(|| format!("Failed to load session {} at {}", name, path.display()))?;
    let mut session: Session =
        serde_json::from_str(&content).with_context(|| format!("Invalid session {name}"))?;

    session.model = resolve_model(&session.model_id)?;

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

/// Prepare a quit without changing the session or writing a session file.
///
/// In particular, the non-quit `save_session` policy must not bypass the
/// confirmation for a dirty REPL session.  An unnamed save destination is
/// chosen here, using the same collision-safe archive name as the existing
/// save path, so commit never needs to ask for another name.
pub fn plan_quit(
    session: &Session,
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
    if session.is_empty() || !session.dirty || !is_repl {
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
        QuitAction::Save(_) => match session.name.clone() {
            Some(name) => {
                let path = session_dir.join(format!("{name}.json"));
                (Some(name), Some(path))
            }
            None => {
                let archive_dir = session_dir.join("_");
                let dated = dated_name(&archive_dir);
                let path = archive_dir.join(format!("{dated}.json"));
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
pub fn commit_quit(session: &mut Session, plan: SessionQuitPlan) -> Result<()> {
    if let QuitAction::Save(_) = plan.action {
        let session_name = plan
            .session_name
            .context("A planned session quit save has no session name")?;
        let session_path = plan
            .session_path
            .context("A planned session quit save has no session path")?;
        check_session_name(&session_name).map_err(anyhow::Error::msg)?;
        save_session(session, &session_name, &session_path, plan.is_repl)?;
    }
    Ok(())
}

pub fn exit_session(session: &mut Session, session_dir: &Path, is_repl: bool) -> Result<()> {
    let save_policy = session.save_session();
    if session.dirty && !session.is_empty() && save_policy != Some(false) {
        let mut session_dir = session_dir.to_path_buf();
        let session_name = match save_policy {
            None => {
                if !is_repl {
                    return Ok(());
                }
                if ui::confirm("Save session?", false) != Some(true) {
                    return Ok(());
                }
                match session.name.clone() {
                    Some(name) => name,
                    None => match ui::ask_valid("Session name:", check_session_name) {
                        Some(name) => name,
                        None => return Ok(()),
                    },
                }
            }
            Some(true) => match session.name.clone() {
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
        let session_path = session_dir.join(format!("{session_name}.json"));
        save_session(session, &session_name, &session_path, is_repl)?;
    }
    Ok(())
}

pub fn save_session(
    session: &mut Session,
    session_name: &str,
    session_path: &Path,
    is_repl: bool,
) -> Result<()> {
    ensure_parent_exists(session_path)?;

    session.path = Some(session_path.display().to_string());

    let content = serde_json::to_string_pretty(&session)
        .with_context(|| format!("Failed to serde session '{}'", session.display_name()))?;
    write(session_path, content).with_context(|| {
        format!(
            "Failed to write session '{}' to '{}'",
            session.display_name(),
            session_path.display()
        )
    })?;

    if is_repl {
        say!(Done, "Saved the session to '{}'.", session_path.display());
    }

    if session.name.as_deref() != Some(session_name) {
        session.name = Some(session_name.to_string());
    }

    session.dirty = false;

    Ok(())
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
                plan = Some(plan_quit(&session, &dir, true, QuitKind::Ask).unwrap());
            });
            let plan = plan.unwrap();
            assert_eq!(plan.action, QuitAction::Keep);
            commit_quit(&mut session, plan).unwrap();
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
                assert_quit_plan_answer(save_session, &answers, expected);
            }
        }
    }

    fn assert_quit_plan_answer(save_session: Option<bool>, answers: &[&str], expected: QuitAction) {
        let dir = quit_temp_dir("answers");
        let session = quit_session(Some("planned"), save_session, true, false);
        let mut plan = None;
        recorder::record(answers, || {
            plan = Some(plan_quit(&session, &dir, true, QuitKind::Ask).unwrap());
        });
        let plan = plan.unwrap();
        assert_eq!(plan.action, expected, "save_session={save_session:?}");
        assert!(session.dirty);
        assert_eq!(session.messages().len(), 1);
        assert!(!dir.exists(), "planning must not write");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn quit_commit_saves_only_the_planned_destination() {
        let dir = quit_temp_dir("commit-save");
        let mut session = quit_session(Some("planned"), Some(false), true, false);
        let mut plan = None;
        recorder::record(&["yes"], || {
            plan = Some(plan_quit(&session, &dir, true, QuitKind::Ask).unwrap());
        });
        let plan = plan.unwrap();
        let path = plan.session_path.clone().unwrap();
        assert_eq!(path, dir.join("planned.json"));
        assert!(!path.exists());

        commit_quit(&mut session, plan).unwrap();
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
                plan = Some(plan_quit(&session, &dir, true, QuitKind::Ask).unwrap());
            });
            let plan = plan.unwrap();
            assert_eq!(plan.action, expected);
            commit_quit(&mut session, plan).unwrap();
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
                plan = Some(plan_quit(&session, &dir, true, QuitKind::SaveAndQuit).unwrap());
            });
            let plan = plan.unwrap();
            assert_eq!(plan.action, QuitAction::Keep);
            assert_eq!(session.name(), original_name.as_deref());
            assert_eq!(session.messages().len(), original_messages);
            assert_eq!(session.dirty, dirty);
            assert!(!dir.exists(), "planning must not write");

            recorder::record(&[], || commit_quit(&mut session, plan).unwrap());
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
                plan = Some(plan_quit(&session, &dir, true, QuitKind::SaveAndQuit).unwrap());
            });
            let plan = plan.unwrap();
            assert_eq!(plan.action, QuitAction::Save(Some(true)));
            let path = plan.session_path.clone().unwrap();
            assert_eq!(path, dir.join("planned.json"));
            assert!(session.dirty);
            assert_eq!(session.name(), Some("planned"));
            assert_eq!(session.messages().len(), 1);
            assert!(!dir.exists(), "planning must not write");

            recorder::record(&[], || commit_quit(&mut session, plan).unwrap());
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
            plan = Some(plan_quit(&session, &dir, true, QuitKind::SaveAndQuit).unwrap());
        });
        let plan = plan.unwrap();
        let path = plan.session_path.clone().unwrap();
        fs::create_dir_all(&path).unwrap();

        let mut result = None;
        recorder::record(&[], || {
            result = Some(commit_quit(&mut session, plan));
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
            plan = Some(plan_quit(&session, &dir, true, QuitKind::SaveAndQuit).unwrap());
        });
        let mut result = None;
        recorder::record(&[], || {
            result = Some(commit_quit(&mut session, plan.unwrap()));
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
            plan = Some(plan_quit(&session, &dir, true, QuitKind::SaveAndQuit).unwrap());
        });
        let plan = plan.unwrap();
        assert_eq!(plan.action, QuitAction::Save(Some(true)));
        let path = plan.session_path.clone().unwrap();
        assert_eq!(path.parent(), Some(dir.join("_").as_path()));
        assert!(session.dirty);
        assert_eq!(session.name(), None);
        assert_eq!(session.messages().len(), 1);
        assert!(!dir.exists(), "planning must not create directories");

        recorder::record(&[], || commit_quit(&mut session, plan).unwrap());
        assert!(path.is_file());
        assert!(!session.dirty);
        assert!(session.name().is_some_and(|name| name.starts_with("_/")));
        fs::remove_dir_all(dir).ok();
    }
}
