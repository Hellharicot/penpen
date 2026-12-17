//! What the agent of a phase knows of the blackboard, to tell it what the user changed since.
//!
//! A copy of each document is kept with its conversation, and goes away with it: an agent that
//! starts afresh reads the documents, so there is nothing to tell it.
use crate::harness::edit::diff;
use crate::harness::pilot_session::phase_session_name;
use crate::harness::state::pilot_phase;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use std::fs;
use std::path::{Path, PathBuf};

/// A longer diff costs more than it tells.
const MAX_DIFF_CHARS: usize = 4000;

/// The document that a tool replaces or changes.
fn written_by(tool: &str) -> Option<&'static str> {
    match tool {
        "add_spec" | "update_spec" | "remove_spec" => Some("specs.yaml"),
        "write_audit" => Some("audit.md"),
        "write_architecture" => Some("architecture.md"),
        // Otherwise what the backlogger writes would pass for a change of the user.
        "add_task"
        | "update_task"
        | "remove_task"
        | "dispatch_backlogger"
        | "add_deliverable"
        | "update_deliverable"
        | "remove_deliverable" => Some("backlog.yaml"),
        "write_review" => Some("review.md"),
        _ => None,
    }
}

/// The document that a tool gives as a whole.
fn read_by(tool: &str) -> Option<&'static str> {
    match tool {
        "read_specs" => Some("specs.yaml"),
        "read_audit" => Some("audit.md"),
        "read_architecture" => Some("architecture.md"),
        "read_tasks" => Some("backlog.yaml"),
        "read_review" => Some("review.md"),
        _ => None,
    }
}

/// The documents as the agent of a phase last saw them.
pub struct Seen<'a> {
    dir: &'a Path,
    phase: &'static str,
    copies: PathBuf,
}

impl<'a> Seen<'a> {
    /// `None` for the agents that another one calls: they answer to it, not to the user.
    pub fn by(dir: &'a Path, pilot: &str) -> Option<Self> {
        let phase = phase_session_name(pilot_phase(pilot)?)?;
        let copies = dir.join("pilot_sessions").join(phase).join("seen");
        Some(Self { dir, phase, copies })
    }

    /// For a new conversation.
    pub fn forget(&self) {
        let _ = fs::remove_dir_all(&self.copies);
    }

    /// Why a tool must not write now, if so: the agent would erase what the user changed.
    pub fn refuse(&self, tool: &str) -> Result<Option<Value>> {
        let Some(file) = written_by(tool) else {
            return Ok(None);
        };
        let change = self.take_change(file)?;
        Ok(change.map(|change| {
            json!({
                "error": format!(
                    "not written: the user changed `{file}` since you last saw it. Keep their \
                     changes, then call `{tool}` again if it is still needed"
                ),
                "changes": change,
            })
        }))
    }

    /// To call after each tool that worked.
    pub fn record(&self, tool: &str) -> Result<()> {
        match written_by(tool).or(read_by(tool)) {
            // Non-spec phases read the frozen increment snapshot of `specs.yaml`, not the live file.
            Some("specs.yaml") if self.phase != "specs" => Ok(()),
            Some(file) => self.save(file),
            None => Ok(()),
        }
    }

    /// What to add to the next message of the user. Only told once.
    pub fn take_changes(&self) -> Result<Option<String>> {
        let mut notes = vec![];
        let entries = fs::read_dir(&self.copies).into_iter().flatten().flatten();
        let mut files: Vec<_> = entries.map(|v| v.file_name()).collect();
        files.sort();
        for file in files {
            let file = file.to_string_lossy();
            if let Some(change) = self.take_change(&file)? {
                notes.push(format!("`{file}`: {change}"));
            }
        }
        Ok((!notes.is_empty()).then(|| {
            format!(
                "The user changed these documents since you last saw them. Keep their changes.\n\n{}",
                notes.join("\n\n")
            )
        }))
    }

    /// `None` if the agent never saw the file, or knows it as it is.
    fn take_change(&self, file: &str) -> Result<Option<String>> {
        let (copy, current) = (self.copies.join(file), self.dir.join(file));
        let (Ok(before), Ok(after)) = (fs::read_to_string(&copy), fs::read_to_string(&current))
        else {
            return Ok(None);
        };
        if before == after {
            return Ok(None);
        }
        let lines = diff(&copy, &after)?.join("\n");
        self.save(file)?;
        Ok(Some(match lines.chars().count() > MAX_DIFF_CHARS {
            true => "much has changed, read it again".to_string(),
            false => format!("\n```diff\n{lines}\n```"),
        }))
    }

    fn save(&self, file: &str) -> Result<()> {
        let current = self.dir.join(file);
        if !current.is_file() {
            return Ok(());
        }
        fs::create_dir_all(&self.copies)
            .and_then(|_| fs::copy(&current, self.copies.join(file)))
            .with_context(|| format!("Unable to keep a copy of `{file}`"))?;
        Ok(())
    }
}

/// Writes a document for PenPen or for one of its agents: the user did not change it. But what
/// they changed before, and that was not told yet, still has to be.
pub fn write_document(dir: &Path, file: &str, text: &str) -> Result<()> {
    let path = dir.join(file);
    let before = fs::read_to_string(&path).ok();
    crate::harness::lock::write_whole(&path, text)?;
    let sessions = fs::read_dir(dir.join("pilot_sessions"));
    for session in sessions.into_iter().flatten().flatten() {
        let copy = session.path().join("seen").join(file);
        let known = fs::read_to_string(&copy).ok();
        if known.is_some() && known == before {
            fs::write(&copy, text)
                .with_context(|| format!("Unable to write `{}`", copy.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Seen;
    use crate::harness::init_blackboard;
    use crate::harness::specs::{add_spec, read_specs};
    use crate::harness::state::write_body;

    use std::fs;
    use std::path::PathBuf;

    fn blackboard(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("penpen-seen-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        init_blackboard(&dir, "main").unwrap();
        add_spec(&dir, "first", "g", "w", "t", &[], &[]).unwrap();
        dir
    }

    fn edit(dir: &std::path::Path, file: &str, from: &str, to: &str) {
        let text = fs::read_to_string(dir.join(file)).unwrap();
        assert!(text.contains(from), "{text}");
        fs::write(dir.join(file), text.replace(from, to)).unwrap();
    }

    #[test]
    fn an_agent_is_told_once_and_only_of_what_it_saw() {
        let dir = blackboard("told");
        let specifier = Seen::by(&dir, "%specifier%").unwrap();
        edit(&dir, "specs.yaml", "first", "never seen");
        assert_eq!(specifier.take_changes().unwrap(), None);

        specifier.record("read_specs").unwrap();
        assert_eq!(specifier.take_changes().unwrap(), None);
        edit(&dir, "specs.yaml", "never seen", "by the user");
        // The next phase starts afresh: it costs nothing.
        let auditor = Seen::by(&dir, "%auditor%").unwrap();
        assert_eq!(auditor.take_changes().unwrap(), None);
        let note = specifier.take_changes().unwrap().unwrap();
        assert!(
            note.contains("specs.yaml") && note.contains("by the user"),
            "{note}"
        );
        assert!(note.contains("-") && note.contains("never seen"), "{note}");
        assert_eq!(specifier.take_changes().unwrap(), None);

        edit(&dir, "specs.yaml", "by the user", "x".repeat(9000).as_str());
        let note = specifier.take_changes().unwrap().unwrap();
        assert!(note.contains("read it again") && note.len() < 300, "{note}");

        edit(&dir, "specs.yaml", "xxx", "y");
        specifier.forget();
        assert_eq!(specifier.take_changes().unwrap(), None);
        assert!(Seen::by(&dir, "%backlogger%").is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_agent_does_not_erase_what_the_user_changed() {
        let dir = blackboard("erase");
        let auditor = Seen::by(&dir, "%auditor%").unwrap();
        assert!(auditor.refuse("write_audit").unwrap().is_none());
        write_body(&dir, "audit.md", "by the agent\n").unwrap();
        auditor.record("write_audit").unwrap();
        assert!(auditor.refuse("write_audit").unwrap().is_none());

        edit(&dir, "audit.md", "agent", "user");
        assert!(auditor.refuse("finish_audit").unwrap().is_none());
        let refusal = auditor.refuse("write_audit").unwrap().unwrap().to_string();
        assert!(refusal.contains("+by the user"), "{refusal}");
        // It now knows: it can write, and is not told again.
        assert!(auditor.refuse("write_audit").unwrap().is_none());
        assert_eq!(auditor.take_changes().unwrap(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_other_agents_write_is_not_the_doing_of_the_user() {
        let dir = blackboard("others");
        let specifier = Seen::by(&dir, "%specifier%").unwrap();
        specifier.record("read_specs").unwrap();
        add_spec(&dir, "by another", "g", "w", "t", &[], &[]).unwrap();
        assert_eq!(specifier.take_changes().unwrap(), None);

        // But it does not hide what the user changed just before.
        edit(&dir, "specs.yaml", "first", "by the user");
        add_spec(&dir, "again", "g", "w", "t", &[], &[]).unwrap();
        let titles: Vec<_> = read_specs(&dir)
            .unwrap()
            .into_iter()
            .map(|v| v.title)
            .collect();
        assert_eq!(titles, ["by the user", "by another", "again"]);
        let note = specifier.take_changes().unwrap().unwrap();
        assert!(note.contains("by the user"), "{note}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn non_spec_pilots_ignore_live_specs_edits_in_seen() {
        let dir = blackboard("plan-ignores-live-specs");
        let auditor = Seen::by(&dir, "%auditor%").unwrap();
        let planner = Seen::by(&dir, "%planner%").unwrap();
        auditor.record("read_specs").unwrap();
        planner.record("read_specs").unwrap();
        write_body(&dir, "audit.md", "initial audit\n").unwrap();
        auditor.record("read_audit").unwrap();

        // User edits live specs.yaml for the next increment while Plan lane runs.
        edit(&dir, "specs.yaml", "first", "next increment");
        assert!(auditor.take_changes().unwrap().is_none());
        assert!(planner.take_changes().unwrap().is_none());

        // Manual edit to audit.md IS still reported to %auditor%.
        edit(&dir, "audit.md", "initial", "user edited");
        let note = auditor.take_changes().unwrap().unwrap();
        assert!(note.contains("audit.md") && note.contains("user edited"), "{note}");
        let _ = fs::remove_dir_all(&dir);
    }
}
