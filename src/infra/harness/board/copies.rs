//! The copy of each document that is kept with a conversation, so that its agent can be told
//! what the user changed since. What PenPen writes is not the doing of the user: the copies
//! that were up to date stay so.
use crate::infra::harness::board::lock::write_whole;

use anyhow::{Context, Result};

use std::fs;
use std::path::Path;

/// Snapshot of the current building deliverable for `_lead`, kept apart from the full backlog.
pub const DELIVERABLE_COPY: &str = "current_deliverable.yaml";

/// Writes a document for PenPen or for one of its agents: the user did not change it. But what
/// they changed before, and that was not told yet, still has to be.
pub fn write_document(dir: &Path, file: &str, text: &str) -> Result<()> {
    let path = dir.join(file);
    let before = fs::read_to_string(&path).ok();
    write_whole(&path, text)?;
    refresh(dir, file, |known| {
        (before.as_deref() == Some(known)).then(|| text.to_string())
    })
}

/// Rewrites the copy `name` of each conversation that has one, if `updated` gives a new text
/// for what it holds.
pub fn refresh(dir: &Path, name: &str, updated: impl Fn(&str) -> Option<String>) -> Result<()> {
    let sessions = fs::read_dir(dir.join("pilot_sessions"));
    for session in sessions.into_iter().flatten().flatten() {
        let copy = session.path().join("seen").join(name);
        if let Ok(known) = fs::read_to_string(&copy)
            && let Some(text) = updated(&known)
        {
            fs::write(&copy, text)
                .with_context(|| format!("Unable to write `{}`", copy.display()))?;
        }
    }
    Ok(())
}
