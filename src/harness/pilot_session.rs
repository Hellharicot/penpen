//! Temporary persistent per-phase sessions in `:dev` mode.
//!
//! Each harness phase can persist its `Session` in
//! `<project_dir>/pilot_sessions/<phase>.yaml` so that it can be reloaded on
//! resume. This reuses the existing YAML serialization of `Session`
//! (serde_yaml) and leaves the `sessions/` directory untouched.
use crate::chat::session::Session;

use anyhow::{Context, Result};

use std::fs::{create_dir_all, read_to_string, remove_dir_all, remove_file, write};
use std::path::{Path, PathBuf};

/// Path of the pilot session file for a given phase:
/// `<project_dir>/pilot_sessions/<phase>.yaml`.
fn pilot_session_path(project_dir: &Path, phase: &str) -> PathBuf {
    project_dir
        .join("pilot_sessions")
        .join(format!("{phase}.yaml"))
}

/// Loads the pilot session of a phase, or `None` if the file is missing.
pub fn load_pilot_session(project_dir: &Path, phase: &str) -> Option<Session> {
    let path = pilot_session_path(project_dir, phase);
    let content = read_to_string(&path).ok()?;
    serde_yaml_ng::from_str(&content).ok()
}

/// Persists the pilot session of a phase (creates `pilot_sessions/` if needed).
pub fn save_pilot_session(project_dir: &Path, phase: &str, session: &Session) -> Result<()> {
    let path = pilot_session_path(project_dir, phase);
    if let Some(parent) = path.parent() {
        create_dir_all(parent).with_context(|| format!("Unable to create {}", parent.display()))?;
    }
    let content = serde_yaml_ng::to_string(session)
        .with_context(|| format!("Unable to serialize pilot session for phase {phase}"))?;
    write(&path, content).with_context(|| format!("Unable to write {}", path.display()))
}

/// Session file name for a harness [`Phase`] (`None` if the phase has no
/// pilot, e.g. end of pipeline).
pub fn phase_session_name(phase: crate::harness::state::Phase) -> Option<&'static str> {
    use crate::harness::state::Phase;
    match phase {
        Phase::Phase1Spec => Some("specs"),
        Phase::Phase2Audit => Some("audit"),
        Phase::Phase3Plan => Some("plan"),
        Phase::Phase4Exec => Some("exec"),
        Phase::Phase5Review => Some("review"),
        Phase::EndOfPipeline => None,
    }
}

/// Deletes the pilot session of a phase if it exists (no error otherwise).
pub fn delete_pilot_session(project_dir: &Path, phase: &str) -> Result<()> {
    let path = pilot_session_path(project_dir, phase);
    match remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Unable to delete {}", path.display())),
    }
}

// --- Temporary persistent SUB-AGENT sessions (per role) ---

/// Path of a sub-agent's session file for a phase and a role:
/// `<project_dir>/pilot_sessions/<phase>/<role>.yaml`.
pub fn subagent_session_path(project_dir: &Path, phase: &str, role: &str) -> PathBuf {
    project_dir
        .join("pilot_sessions")
        .join(phase)
        .join(format!("{role}.yaml"))
}

/// Loads the persistent session of a sub-agent (phase + role), or `None` if
/// the file is missing.
pub fn load_subagent_session(project_dir: &Path, phase: &str, role: &str) -> Option<Session> {
    let path = subagent_session_path(project_dir, phase, role);
    let content = read_to_string(&path).ok()?;
    serde_yaml_ng::from_str(&content).ok()
}

/// Persists a sub-agent's session (creates `pilot_sessions/<phase>/` if needed).
pub fn save_subagent_session(
    project_dir: &Path,
    phase: &str,
    role: &str,
    session: &Session,
) -> Result<()> {
    let path = subagent_session_path(project_dir, phase, role);
    if let Some(parent) = path.parent() {
        create_dir_all(parent).with_context(|| format!("Unable to create {}", parent.display()))?;
    }
    let content = serde_yaml_ng::to_string(session)
        .with_context(|| format!("Unable to serialize subagent session for role {role}"))?;
    write(&path, content).with_context(|| format!("Unable to write {}", path.display()))
}

/// Deletes the persistent session of a sub-agent if it exists (no error otherwise).
#[cfg(test)]
pub fn delete_subagent_session(project_dir: &Path, phase: &str, role: &str) -> Result<()> {
    let path = subagent_session_path(project_dir, phase, role);
    match remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Unable to delete {}", path.display())),
    }
}

/// Deletes the whole `pilot_sessions/<phase>/` subdirectory of sub-agent
/// sessions (idempotent: no error if the directory is missing).
pub fn delete_subagent_sessions_for_phase(project_dir: &Path, phase: &str) -> Result<()> {
    let dir = project_dir.join("pilot_sessions").join(phase);
    match remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Unable to delete {}", dir.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PathBuf, Session, delete_pilot_session, delete_subagent_session,
        delete_subagent_sessions_for_phase, load_pilot_session, load_subagent_session,
        pilot_session_path, save_pilot_session, save_subagent_session,
    };
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-pilot-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pilot_session_round_trip() {
        let dir = temp_dir("roundtrip");
        let phase = "phase4";

        // Missing at first.
        assert!(load_pilot_session(&dir, phase).is_none());

        // Save, then reload.
        let session = Session::default();
        save_pilot_session(&dir, phase, &session).unwrap();
        assert!(pilot_session_path(&dir, phase).exists());
        let loaded = load_pilot_session(&dir, phase).expect("session should load");
        let original = serde_yaml_ng::to_string(&session).unwrap();
        let reloaded = serde_yaml_ng::to_string(&loaded).unwrap();
        assert_eq!(original, reloaded);

        // Delete, then delete again without error.
        delete_pilot_session(&dir, phase).unwrap();
        assert!(load_pilot_session(&dir, phase).is_none());
        delete_pilot_session(&dir, phase).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pilot_session_save_creates_subdir() {
        let dir = temp_dir("subdir");
        let session = Session::default();
        save_pilot_session(&dir, "phase1", &session).unwrap();
        assert!(dir.join("pilot_sessions").join("phase1.yaml").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn subagent_session_round_trip() {
        let dir = temp_dir("subagent-roundtrip");
        let phase = "specs";
        let role = "explorer";

        // Missing at first.
        assert!(load_subagent_session(&dir, phase, role).is_none());

        // Save, then reload (creates the <phase>/ subdirectory).
        let session = Session::default();
        save_subagent_session(&dir, phase, role, &session).unwrap();
        let path = dir
            .join("pilot_sessions")
            .join(phase)
            .join(format!("{role}.yaml"));
        assert!(path.exists());
        let loaded = load_subagent_session(&dir, phase, role).expect("session should load");
        let original = serde_yaml_ng::to_string(&session).unwrap();
        let reloaded = serde_yaml_ng::to_string(&loaded).unwrap();
        assert_eq!(original, reloaded);

        // Individual delete, then delete again without error.
        delete_subagent_session(&dir, phase, role).unwrap();
        assert!(load_subagent_session(&dir, phase, role).is_none());
        delete_subagent_session(&dir, phase, role).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_subagent_sessions_for_phase_removes_subdir_idempotent() {
        let dir = temp_dir("subagent-phase-delete");
        let phase = "plan";
        for role in ["explorer", "dev"] {
            save_subagent_session(&dir, phase, role, &Session::default()).unwrap();
        }
        let subdir = dir.join("pilot_sessions").join(phase);
        assert!(subdir.is_dir());

        delete_subagent_sessions_for_phase(&dir, phase).unwrap();
        assert!(!subdir.exists());
        // Idempotent: no error if the subdirectory is already gone.
        delete_subagent_sessions_for_phase(&dir, phase).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }
}
