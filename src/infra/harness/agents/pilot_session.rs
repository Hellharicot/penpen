//! Sessions of the pilots and their sub-agents, one per phase, in
//! `<project_dir>/pilot_sessions/` so that a phase can be resumed. They never appear
//! among the user's `sessions/`.
use crate::domain::session::state::Session;

use anyhow::{Context, Result};

use std::fs::{create_dir_all, read_to_string, remove_dir_all, remove_file, write};
use std::path::{Path, PathBuf};

fn pilot_session_path(project_dir: &Path, phase: &str) -> PathBuf {
    project_dir
        .join("pilot_sessions")
        .join(format!("{phase}.yaml"))
}

pub fn load_pilot_session(project_dir: &Path, phase: &str) -> Option<Session> {
    let path = pilot_session_path(project_dir, phase);
    let content = read_to_string(&path).ok()?;
    serde_yaml_ng::from_str(&content).ok()
}

pub fn save_pilot_session(project_dir: &Path, phase: &str, session: &Session) -> Result<()> {
    let path = pilot_session_path(project_dir, phase);
    if let Some(parent) = path.parent() {
        create_dir_all(parent).with_context(|| format!("Unable to create {}", parent.display()))?;
    }
    let content = serde_yaml_ng::to_string(session)
        .with_context(|| format!("Unable to serialize pilot session for phase {phase}"))?;
    write(&path, content).with_context(|| format!("Unable to write {}", path.display()))
}

pub fn phase_session_name(
    phase: crate::infra::harness::board::state::Phase,
) -> Option<&'static str> {
    use crate::infra::harness::board::state::Phase;
    match phase {
        Phase::Phase1Spec => Some("specs"),
        Phase::Phase2Audit => Some("audit"),
        Phase::Phase3Plan => Some("plan"),
        Phase::Phase4Exec => Some("exec"),
        Phase::Phase5Review => Some("review"),
        Phase::EndOfPipeline => None,
    }
}

pub fn delete_pilot_session(project_dir: &Path, phase: &str) -> Result<()> {
    let path = pilot_session_path(project_dir, phase);
    match remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Unable to delete {}", path.display())),
    }
}

pub fn subagent_session_path(project_dir: &Path, phase: &str, role: &str) -> PathBuf {
    project_dir
        .join("pilot_sessions")
        .join(phase)
        .join(format!("{role}.yaml"))
}

pub fn load_subagent_session(project_dir: &Path, phase: &str, role: &str) -> Option<Session> {
    let path = subagent_session_path(project_dir, phase, role);
    let content = read_to_string(&path).ok()?;
    serde_yaml_ng::from_str(&content).ok()
}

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
        PathBuf, Session, delete_pilot_session, load_pilot_session, pilot_session_path,
        save_pilot_session,
    };
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-pilot-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pilot_session_round_trip() {
        let dir = temp_dir("roundtrip");
        let phase = "phase4";

        assert!(load_pilot_session(&dir, phase).is_none());

        let session = Session::default();
        save_pilot_session(&dir, phase, &session).unwrap();
        assert!(pilot_session_path(&dir, phase).exists());
        let loaded = load_pilot_session(&dir, phase).expect("session should load");
        let original = serde_yaml_ng::to_string(&session).unwrap();
        let reloaded = serde_yaml_ng::to_string(&loaded).unwrap();
        assert_eq!(original, reloaded);

        delete_pilot_session(&dir, phase).unwrap();
        assert!(load_pilot_session(&dir, phase).is_none());
        delete_pilot_session(&dir, phase).unwrap();

        let _ = fs::remove_dir_all(&dir);
    }
}
