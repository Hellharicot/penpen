//! Pure session naming/quit-plan types and port for session storage.
use crate::domain::client::Model;
use crate::domain::conversation::role::Role;
use crate::domain::session::state::{QuitKind, Session};

use anyhow::Result;

use std::fmt::Debug;
use std::path::{Path, PathBuf};

/// The session-local action selected while preparing a quit.
///
/// The optional boolean is the original confirmation answer. Keeping it on
/// the action makes the Yes/No/Escape mapping explicit and lossless.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitAction {
    Keep,
    Save(Option<bool>),
    Discard(Option<bool>),
    Cancel(Option<bool>),
}

/// A read-only description of what committing a session quit may do.
///
/// Planning does not save or otherwise change the session. The destination
/// fields are populated only for a Save action; `is_repl` is retained so the
/// commit can use the same output mode as the original session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionQuitPlan {
    pub action: QuitAction,
    pub session_name: Option<String>,
    pub session_path: Option<PathBuf>,
    pub is_repl: bool,
}

/// `name`, or `folder/name`: a session stays in the folder of sessions.
pub fn check_session_name(name: &str) -> Result<(), String> {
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

/// Port for listing, loading, saving, exiting, and planning quits for persisted sessions.
pub trait SessionStore: Debug + Send + Sync {
    /// Root folder where sessions are stored.
    fn sessions_dir(&self) -> PathBuf;

    /// Lists saved sessions (those in folders are named `folder/session`).
    fn list_sessions(&self) -> Vec<String>;

    /// Lists archived unnamed sessions stored under `_/` without the `.yaml` suffix.
    fn list_saved_temp_sessions(&self) -> Vec<String>;

    /// Loads a session from `path`, resolving its model and optional role through callbacks.
    fn load_session(
        &self,
        name: &str,
        path: &Path,
        resolve_model: &mut dyn FnMut(&str) -> Result<Model>,
        load_role: &mut dyn FnMut(&str) -> Option<Role>,
    ) -> Result<Session>;

    /// Prepares a quit plan for `session` without mutating or writing it.
    fn plan_quit(
        &self,
        session: &Session,
        is_repl: bool,
        kind: QuitKind,
    ) -> Result<SessionQuitPlan>;

    /// Commits a plan previously returned by `plan_quit`.
    fn commit_quit(&self, session: &mut Session, plan: SessionQuitPlan) -> Result<()>;

    /// Runs the session exit policy (prompt/archive/save if needed).
    fn exit_session(&self, session: &mut Session, is_repl: bool) -> Result<()>;

    /// Saves `session` as `session_name` at `session_path`.
    fn save_session(
        &self,
        session: &mut Session,
        session_name: &str,
        session_path: &Path,
        is_repl: bool,
    ) -> Result<()>;

    /// Ensures the archive folder exists and returns a unique `_/YYYYMMDDTHHMMSS...` name.
    fn new_dated_temp_name(&self) -> Result<String>;
}
