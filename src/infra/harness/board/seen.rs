//! What the agent of a phase knows of the blackboard, to tell it what the user changed since.
//!
//! A copy of each document is kept with its conversation, and goes away with it: an agent that
//! starts afresh reads the documents, so there is nothing to tell it.
use crate::infra::harness::board::backlog::{deliverables_text, parse_deliverables};
use crate::infra::harness::board::copies::DELIVERABLE_COPY;
use crate::infra::harness::board::state::{phase_session_name, pilot_phase};
use crate::infra::tools::edit::diff;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use std::fs;
use std::path::{Path, PathBuf};

/// A longer diff costs more than it tells.
const MAX_DIFF_CHARS: usize = 4000;

fn current_deliverable_text(dir: &Path) -> Result<Option<(String, String)>> {
    let Some(id) = crate::infra::harness::board::run::building_deliverable(dir)? else {
        return Ok(None);
    };
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let Some(deliverable) = deliverables.into_iter().find(|d| d.id == id) else {
        return Ok(None);
    };
    let text = deliverables_text(&[deliverable])?;
    Ok(Some((id, text)))
}

/// The document that a tool replaces or changes.
fn written_by(tool: &str) -> Option<&'static str> {
    match tool {
        "add_spec" | "add_specs" | "update_spec" | "remove_spec" => Some("specs.toml"),
        "add_story" | "update_story" | "remove_story" => Some("stories.toml"),
        "write_audit" => Some("audit.md"),
        "write_architecture" => Some("architecture.md"),
        // Otherwise what the backlogger writes would pass for a change of the user.
        "add_task" | "update_task" | "remove_task" | "dispatch_penscribe" | "add_deliverable"
        | "update_deliverable" | "remove_deliverable" => Some("backlog.toml"),
        "write_review" => Some("review.md"),
        _ => None,
    }
}

/// The document that a tool gives as a whole.
fn read_by(tool: &str) -> Option<&'static str> {
    match tool {
        "read_specs" => Some("specs.toml"),
        "read_stories" => Some("stories.toml"),
        "read_audit" => Some("audit.md"),
        "read_architecture" => Some("architecture.md"),
        "read_tasks" => Some("backlog.toml"),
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
        let change = if file == "backlog.toml" && self.phase == "build" {
            self.take_deliverable_change()?
        } else {
            self.take_change(file)?
        };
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
        if tool == "read_deliverable" || (tool == "read_task" && self.phase == "build") {
            return self.save_deliverable();
        }
        match written_by(tool).or(read_by(tool)) {
            // Non-spec phases read the frozen increment snapshot of `specs.toml`, not the live file.
            Some("specs.toml") if self.phase != "specs" => Ok(()),
            // In the build phase, `_lead` sees only the current deliverable, never the full `backlog.toml`.
            Some("backlog.toml") if self.phase == "build" => self.save_deliverable(),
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
            if file == DELIVERABLE_COPY {
                notes.extend(
                    self.take_deliverable_change()?
                        .map(|change| format!("`backlog.toml`: {change}")),
                );
                continue;
            }
            if file == "backlog.toml" && self.phase == "build" {
                let _ = fs::remove_file(self.copies.join("backlog.toml"));
                continue;
            }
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

    fn save_deliverable(&self) -> Result<()> {
        let Some((_, text)) = current_deliverable_text(self.dir)? else {
            return Ok(());
        };
        fs::create_dir_all(&self.copies)
            .and_then(|_| fs::write(self.copies.join(DELIVERABLE_COPY), text))
            .with_context(|| "Unable to keep a copy of the current deliverable")?;
        Ok(())
    }

    fn take_deliverable_change(&self) -> Result<Option<String>> {
        let copy = self.copies.join(DELIVERABLE_COPY);
        let Ok(before) = fs::read_to_string(&copy) else {
            return Ok(None);
        };
        let Some((after_id, after)) = current_deliverable_text(self.dir)? else {
            return Ok(None);
        };
        let before_id = parse_deliverables(&before)
            .ok()
            .and_then(|mut v| v.pop())
            .map(|d| d.id);
        if before_id.as_deref() != Some(after_id.as_str()) {
            let _ = fs::remove_file(&copy);
            return Ok(None);
        }
        if before == after {
            return Ok(None);
        }
        let lines = diff(&copy, &after)?.join("\n");
        fs::write(&copy, after)
            .with_context(|| "Unable to update copy of the current deliverable")?;
        Ok(Some(match lines.chars().count() > MAX_DIFF_CHARS {
            true => "much has changed, read it again".to_string(),
            false => format!("\n```diff\n{lines}\n```"),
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

#[cfg(test)]
mod tests {
    use super::Seen;
    use crate::infra::harness::board::specs::{add_spec, read_specs};
    use crate::infra::harness::board::state::write_body;
    use crate::infra::harness::workspace::setup::init_blackboard;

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
        let specifier = Seen::by(&dir, "PenSpecs").unwrap();
        edit(&dir, "specs.toml", "first", "never seen");
        assert_eq!(specifier.take_changes().unwrap(), None);

        specifier.record("read_specs").unwrap();
        assert_eq!(specifier.take_changes().unwrap(), None);
        edit(&dir, "specs.toml", "never seen", "by the user");
        // The next phase starts afresh: it costs nothing.
        let auditor = Seen::by(&dir, "PenCheck").unwrap();
        assert_eq!(auditor.take_changes().unwrap(), None);
        let note = specifier.take_changes().unwrap().unwrap();
        assert!(
            note.contains("specs.toml") && note.contains("by the user"),
            "{note}"
        );
        assert!(note.contains("-") && note.contains("never seen"), "{note}");
        assert_eq!(specifier.take_changes().unwrap(), None);

        edit(&dir, "specs.toml", "by the user", "x".repeat(9000).as_str());
        let note = specifier.take_changes().unwrap().unwrap();
        assert!(note.contains("read it again") && note.len() < 300, "{note}");

        edit(&dir, "specs.toml", "xxx", "y");
        specifier.forget();
        assert_eq!(specifier.take_changes().unwrap(), None);
        assert!(Seen::by(&dir, "PenScribe").is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_agent_does_not_erase_what_the_user_changed() {
        let dir = blackboard("erase");
        let auditor = Seen::by(&dir, "PenCheck").unwrap();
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
        let specifier = Seen::by(&dir, "PenSpecs").unwrap();
        specifier.record("read_specs").unwrap();
        add_spec(&dir, "by another", "g", "w", "t", &[], &[]).unwrap();
        assert_eq!(specifier.take_changes().unwrap(), None);

        // But it does not hide what the user changed just before.
        edit(&dir, "specs.toml", "first", "by the user");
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
        let auditor = Seen::by(&dir, "PenCheck").unwrap();
        let planner = Seen::by(&dir, "PenPlan").unwrap();
        auditor.record("read_specs").unwrap();
        planner.record("read_specs").unwrap();
        write_body(&dir, "audit.md", "initial audit\n").unwrap();
        auditor.record("read_audit").unwrap();

        // User edits live specs.toml for the next increment while Plan lane runs.
        edit(&dir, "specs.toml", "first", "next increment");
        assert!(auditor.take_changes().unwrap().is_none());
        assert!(planner.take_changes().unwrap().is_none());

        // Manual edit to audit.md IS still reported to _auditor.
        edit(&dir, "audit.md", "initial", "user edited");
        let note = auditor.take_changes().unwrap().unwrap();
        assert!(
            note.contains("audit.md") && note.contains("user edited"),
            "{note}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lead_seen_tracks_only_current_deliverable() {
        use crate::infra::harness::board::backlog::{Deliverable, add_deliverable};
        use crate::infra::harness::board::run;

        let dir = blackboard("lead-deliverable-seen");
        let d1 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "First".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let _d2 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "Second".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        run::start_deliverable(&dir, &d1, "base").unwrap();

        let lead = Seen::by(&dir, "PenBuild").unwrap();
        lead.record("read_deliverable").unwrap();
        assert_eq!(lead.take_changes().unwrap(), None);

        // Editing D-2 must NOT trigger changes or refuse `dispatch_backlogger` for `_lead`.
        edit(&dir, "backlog.toml", "Second", "Second updated");
        assert!(lead.refuse("dispatch_penscribe").unwrap().is_none());
        assert_eq!(lead.take_changes().unwrap(), None);

        // Editing D-1 DOES refuse `dispatch_backlogger` with D-1's diff.
        edit(&dir, "backlog.toml", "First", "First edited by user");
        let refusal = lead
            .refuse("dispatch_penscribe")
            .unwrap()
            .unwrap()
            .to_string();
        assert!(refusal.contains("First edited by user"), "{refusal}");
        assert!(!refusal.contains("Second"), "{refusal}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lead_seen_updates_on_agent_writes_and_resets_across_deliverables() {
        use crate::infra::harness::board::backlog::{
            Deliverable, DeliverableChange, add_deliverable, update_deliverable,
        };
        use crate::infra::harness::board::run;

        let dir = blackboard("lead-deliverable-writes");
        let d1 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "First".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let d2 = add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            Deliverable {
                title: "Second".into(),
                covers: vec!["OBJ-1".into()],
                acceptance: "true".into(),
                ..Default::default()
            },
        )
        .unwrap();
        run::start_deliverable(&dir, &d1, "base").unwrap();

        let lead = Seen::by(&dir, "PenBuild").unwrap();
        // Calling `read_task` or `dispatch_backlogger` in the build phase initializes `current_deliverable.toml`,
        // not a full `backlog.toml` snapshot.
        lead.record("read_task").unwrap();
        assert!(!lead.copies.join("backlog.toml").exists());
        assert!(lead.copies.join(super::DELIVERABLE_COPY).exists());

        // Agent-originated `save_deliverables` updates `current_deliverable.toml` rather than
        // looking like a user edit.
        update_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            &d1,
            DeliverableChange {
                title: Some("First refined".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(lead.refuse("dispatch_penscribe").unwrap().is_none());
        assert_eq!(lead.take_changes().unwrap(), None);

        // Recording `dispatch_backlogger` also refreshes only `current_deliverable.toml`.
        lead.record("dispatch_penscribe").unwrap();
        assert!(!lead.copies.join("backlog.toml").exists());

        // Legacy full `backlog.toml` copies are ignored/removed in the build phase.
        fs::write(lead.copies.join("backlog.toml"), "").unwrap();
        assert_eq!(lead.take_changes().unwrap(), None);
        assert!(!lead.copies.join("backlog.toml").exists());

        // Advancing from D-1 to D-2 clears the stale D-1 snapshot instead of diffing D-1 vs D-2.
        run::finish_deliverable(&dir, &d1, false, "head1").unwrap();
        run::start_deliverable(&dir, &d2, "head1").unwrap();
        assert!(lead.refuse("dispatch_penscribe").unwrap().is_none());
        assert_eq!(lead.take_changes().unwrap(), None);

        let _ = fs::remove_dir_all(&dir);
    }
}
