//! `stories.toml`: the user stories `US-x` grouping `OBJ-x` objectives into deliverables.

use crate::domain::harness::document::Document;
use crate::infra::harness::board::copies::write_document;
use crate::infra::harness::board::specs::load_specs;
use crate::infra::harness::board::state::record_checksum;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{create_dir_all, read_to_string};
use std::path::Path;

pub const STORIES_FILE: &str = "stories.toml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserStory {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objectives: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stories {
    pub stories: Vec<UserStory>,
    /// Never goes down, so the id of a removed story is not reused.
    pub next_id: u64,
}

impl Stories {
    pub fn allocate_id(&mut self) -> String {
        let max_present = self
            .stories
            .iter()
            .filter_map(|s| s.id.strip_prefix("US-").and_then(|n| n.parse::<u64>().ok()))
            .max()
            .unwrap_or(0);
        if self.next_id <= max_present {
            self.next_id = max_present + 1;
        }
        let id = format!("US-{}", self.next_id);
        self.next_id += 1;
        id
    }
}

pub fn load_stories(dir: &Path) -> Result<Stories> {
    let path = dir.join(STORIES_FILE);
    if !path.is_file() {
        return Ok(Stories {
            stories: Vec::new(),
            next_id: 1,
        });
    }
    let content =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    if content.trim().is_empty() {
        return Ok(Stories {
            stories: Vec::new(),
            next_id: 1,
        });
    }
    let document: Document<UserStory> = Document::parse(&content, None)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(Stories {
        stories: document.items,
        next_id: document.next_id.unwrap_or(1).max(1),
    })
}

pub fn persist_stories(dir: &Path, stories: &Stories) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let document = Document {
        next_id: Some(stories.next_id.max(1)),
        items: stories.stories.clone(),
    };
    let text = document.to_toml(None)?;
    write_document(dir, STORIES_FILE, &text)?;
    record_checksum(dir, STORIES_FILE)?;
    Ok(())
}

pub fn ensure_stories_file(dir: &Path) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STORIES);
    if dir.join(STORIES_FILE).is_file() {
        return Ok(());
    }
    persist_stories(
        dir,
        &Stories {
            stories: Vec::new(),
            next_id: 1,
        },
    )
}

pub fn read_stories(dir: &Path) -> Result<Vec<UserStory>> {
    Ok(load_stories(dir)?.stories)
}

pub fn read_story(dir: &Path, id: &str) -> Result<UserStory> {
    load_stories(dir)?
        .stories
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| anyhow::anyhow!("Unknown story ID `{id}` in `{STORIES_FILE}`"))
}

fn validate_objective_ids(dir: &Path, objectives: &[String]) -> Result<Vec<String>> {
    let known: BTreeSet<String> = load_specs(dir)?
        .objectives
        .into_iter()
        .map(|o| o.id)
        .collect();
    let mut seen = BTreeSet::new();
    let mut cleaned = Vec::with_capacity(objectives.len());
    for raw in objectives {
        let id = raw.trim();
        if id.is_empty() {
            bail!("`objectives` cannot contain an empty ID");
        }
        if !known.contains(id) {
            bail!("Unknown objective ID `{id}` in `specs.toml`");
        }
        if !seen.insert(id.to_string()) {
            bail!("Duplicate objective ID `{id}` inside the same user story");
        }
        cleaned.push(id.to_string());
    }
    Ok(cleaned)
}

pub fn add_story(dir: &Path, title: &str, summary: &str, objectives: &[String]) -> Result<String> {
    let _specs =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STORIES);
    if title.trim().is_empty() {
        bail!("A user story requires a non-empty `title`");
    }
    let objectives = validate_objective_ids(dir, objectives)?;
    let mut doc = load_stories(dir)?;
    let id = doc.allocate_id();
    doc.stories.push(UserStory {
        id: id.clone(),
        title: title.to_string(),
        summary: summary.to_string(),
        objectives,
    });
    persist_stories(dir, &doc)?;
    Ok(id)
}

pub fn update_story(
    dir: &Path,
    id: &str,
    title: Option<&str>,
    summary: Option<&str>,
    objectives: Option<&[String]>,
) -> Result<()> {
    let _specs =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STORIES);
    if let Some(v) = title
        && v.trim().is_empty()
    {
        bail!("A user story `title` cannot be empty");
    }
    let validated_objectives = match objectives {
        Some(list) => Some(validate_objective_ids(dir, list)?),
        None => None,
    };
    let mut doc = load_stories(dir)?;
    let story = doc
        .stories
        .iter_mut()
        .find(|s| s.id == id)
        .ok_or_else(|| anyhow::anyhow!("Unknown story ID `{id}` in `{STORIES_FILE}`"))?;
    if let Some(v) = title {
        story.title = v.to_string();
    }
    if let Some(v) = summary {
        story.summary = v.to_string();
    }
    if let Some(v) = validated_objectives {
        story.objectives = v;
    }
    persist_stories(dir, &doc)
}

pub fn remove_story(dir: &Path, id: &str) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STORIES);
    let mut doc = load_stories(dir)?;
    let before = doc.stories.len();
    doc.stories.retain(|s| s.id != id);
    if doc.stories.len() == before {
        bail!("Unknown story ID `{id}` in `{STORIES_FILE}`");
    }
    persist_stories(dir, &doc)
}

/// Checks the Phase 1 invariant: every active `OBJ-x` in `specs.toml` belongs to
/// exactly one `US-x` in `stories.toml`, and no story is empty or references an unknown `OBJ-x`.
pub fn validate_stories_cover_specs(dir: &Path) -> Result<()> {
    let _specs =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STORIES);
    let spec_ids: BTreeSet<String> = load_specs(dir)?
        .objectives
        .into_iter()
        .map(|o| o.id)
        .collect();
    let stories = load_stories(dir)?.stories;
    if stories.is_empty() {
        bail!(
            "`finish_specs` rejected: `{STORIES_FILE}` has no user story yet. Group every `OBJ-x` into a `US-x` (1 user story = 1 deliverable) and confirm them with the user."
        );
    }
    let mut empty_stories = Vec::new();
    let mut unknown = BTreeSet::new();
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for story in &stories {
        if story.objectives.is_empty() {
            empty_stories.push(story.id.clone());
            continue;
        }
        for obj in &story.objectives {
            if !spec_ids.contains(obj) {
                unknown.insert(format!("{obj} (in {})", story.id));
            } else {
                owners
                    .entry(obj.clone())
                    .or_default()
                    .push(story.id.clone());
            }
        }
    }
    let missing: Vec<String> = spec_ids
        .into_iter()
        .filter(|id| !owners.contains_key(id))
        .collect();
    let duplicated: Vec<String> = owners
        .into_iter()
        .filter(|(_, list)| list.len() > 1)
        .map(|(obj, list)| format!("{obj} ({})", list.join(", ")))
        .collect();

    let mut problems = Vec::new();
    if !empty_stories.is_empty() {
        problems.push(format!("empty stories: {}", empty_stories.join(", ")));
    }
    if !unknown.is_empty() {
        problems.push(format!(
            "unknown objectives: {}",
            unknown.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if !missing.is_empty() {
        problems.push(format!(
            "objectives not in any story: {}",
            missing.join(", ")
        ));
    }
    if !duplicated.is_empty() {
        problems.push(format!(
            "objectives in multiple stories: {}",
            duplicated.join(", ")
        ));
    }
    if !problems.is_empty() {
        bail!(
            "`finish_specs` rejected: `{STORIES_FILE}` must partition `specs.toml` ({})",
            problems.join("; ")
        );
    }
    Ok(())
}

/// Returns `Some((story_count, max_stories))` when a positive limit is exceeded.
pub fn story_limit_exceeded(dir: &Path, max_stories: usize) -> Result<Option<(usize, usize)>> {
    if max_stories == 0 {
        return Ok(None);
    }
    let count = load_stories(dir)?.stories.len();
    Ok((count > max_stories).then_some((count, max_stories)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::harness::board::specs::add_spec;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-stories-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn crud_and_monotonic_ids() {
        let dir = tmp_dir("crud");
        let o1 = add_spec(&dir, "One", "g", "w", "t", &[], &[]).unwrap();
        let o2 = add_spec(&dir, "Two", "g", "w", "t", &[], &[]).unwrap();

        let s1 = add_story(&dir, "First", "As a user...", std::slice::from_ref(&o1)).unwrap();
        let s2 = add_story(&dir, "Second", "As a user...", std::slice::from_ref(&o2)).unwrap();
        assert_eq!(s1, "US-1");
        assert_eq!(s2, "US-2");

        update_story(&dir, &s1, Some("First updated"), None, None).unwrap();
        assert_eq!(read_story(&dir, &s1).unwrap().title, "First updated");

        remove_story(&dir, &s2).unwrap();
        let s3 = add_story(&dir, "Third", "As a user...", std::slice::from_ref(&o2)).unwrap();
        assert_eq!(s3, "US-3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_rejects_missing_duplicate_unknown_and_empty() {
        let dir = tmp_dir("validate");
        let o1 = add_spec(&dir, "One", "g", "w", "t", &[], &[]).unwrap();
        let o2 = add_spec(&dir, "Two", "g", "w", "t", &[], &[]).unwrap();

        // Empty stories file.
        assert!(validate_stories_cover_specs(&dir).is_err());

        // Missing OBJ-2.
        let s1 = add_story(&dir, "S1", "sum", std::slice::from_ref(&o1)).unwrap();
        let err = validate_stories_cover_specs(&dir).unwrap_err().to_string();
        assert!(err.contains(&o2), "{err}");

        // Valid partition.
        let s2 = add_story(&dir, "S2", "sum", std::slice::from_ref(&o2)).unwrap();
        validate_stories_cover_specs(&dir).unwrap();
        assert_eq!(story_limit_exceeded(&dir, 0).unwrap(), None);
        assert_eq!(story_limit_exceeded(&dir, 2).unwrap(), None);
        assert_eq!(story_limit_exceeded(&dir, 1).unwrap(), Some((2, 1)));

        // Duplicate OBJ-1 across S1 and S2.
        update_story(&dir, &s2, None, None, Some(&[o1.clone(), o2.clone()])).unwrap();
        let err = validate_stories_cover_specs(&dir).unwrap_err().to_string();
        assert!(
            err.contains(&o1) && err.contains("multiple stories"),
            "{err}"
        );

        // Unknown objective directly on disk.
        let mut doc = load_stories(&dir).unwrap();
        doc.stories.retain(|s| s.id == s1);
        doc.stories[0].objectives.push("OBJ-99".into());
        persist_stories(&dir, &doc).unwrap();
        let err = validate_stories_cover_specs(&dir).unwrap_err().to_string();
        assert!(err.contains("OBJ-99"), "{err}");

        // Empty story directly on disk.
        doc.stories[0].objectives.clear();
        persist_stories(&dir, &doc).unwrap();
        let err = validate_stories_cover_specs(&dir).unwrap_err().to_string();
        assert!(err.contains("empty stories"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_story_allows_empty_draft_and_rejects_unknown_or_duplicate_objectives() {
        let dir = tmp_dir("reject");
        add_spec(&dir, "One", "g", "w", "t", &[], &[]).unwrap();
        assert!(add_story(&dir, "  ", "sum", &["OBJ-1".into()]).is_err());
        assert!(add_story(&dir, "Bad", "sum", &["OBJ-42".into()]).is_err());
        assert!(add_story(&dir, "Dup", "sum", &["OBJ-1".into(), "OBJ-1".into()]).is_err());
        let draft = add_story(&dir, "Draft", "sum", &[]).unwrap();
        assert!(read_story(&dir, &draft).unwrap().objectives.is_empty());
        // Still blocked at finish_specs time until every story covers at least one objective.
        let err = validate_stories_cover_specs(&dir).unwrap_err().to_string();
        assert!(err.contains("empty stories"), "{err}");
        update_story(&dir, &draft, None, None, Some(&["OBJ-1".into()])).unwrap();
        validate_stories_cover_specs(&dir).unwrap();
        assert!(update_story(&dir, &draft, Some("   "), None, None).is_err());
        update_story(&dir, &draft, None, None, Some(&[])).unwrap();
        assert!(read_story(&dir, &draft).unwrap().objectives.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn increment_lock_materializes_stories_and_followup_copies_live() {
        use crate::infra::harness::board::increments;
        use crate::infra::harness::lane::Actor;

        let dir = tmp_dir("inc-stories");
        let o1 = add_spec(&dir, "One", "g", "w", "t", &[], &[]).unwrap();
        // Legacy increment: no live `stories.toml`.
        let inc1 = increments::lock(&dir).unwrap().unwrap();
        let inc1_dir = increments::increment_folder(&dir, &inc1);
        assert!(inc1_dir.join(STORIES_FILE).is_file());
        assert!(load_stories(&inc1_dir).unwrap().stories.is_empty());

        // Simulate a legacy increment snapshot that predates `stories.toml`, while live now has one.
        std::fs::remove_file(inc1_dir.join(STORIES_FILE)).unwrap();
        let actor = Actor::default();
        increments::mark_planned(&actor, &dir).unwrap();
        add_story(&dir, "Live Story", "sum", &[o1]).unwrap();
        let inc2 = increments::create_followup(&actor, &dir).unwrap();
        let inc2_dir = increments::increment_folder(&dir, &inc2);
        assert_eq!(load_stories(&inc2_dir).unwrap().stories.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
