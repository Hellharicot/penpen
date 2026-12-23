//! `inbox.yaml`: what the reviews found that no objective states. The specifier brings each
//! gap up with the user, then resolves it. Only the harness writes the file.
use crate::domain::harness::yaml_text::to_spaced_yaml;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{create_dir_all, read_to_string};
use std::path::Path;

pub const INBOX_FILE: &str = "inbox.yaml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub id: String,
    /// The deliverable whose review found it.
    pub from: String,
    pub gap: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Inbox {
    #[serde(default)]
    gaps: Vec<Gap>,
    /// Never goes down, so the id of a resolved gap is not reused.
    #[serde(default)]
    next_id: u64,
}

fn load(dir: &Path) -> Result<Inbox> {
    let path = dir.join(INBOX_FILE);
    if !path.exists() {
        return Ok(Inbox::default());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    serde_yaml_ng::from_str(&text).with_context(|| format!("Malformed `{}`", path.display()))
}

fn save(dir: &Path, inbox: &Inbox) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let path = dir.join(INBOX_FILE);
    let text = to_spaced_yaml(inbox, INBOX_FILE)?;
    crate::infra::harness::board::lock::write_whole(&path, &text)
}

/// Returns the ids they get.
pub fn add_gaps(dir: &Path, from: &str, gaps: &[String]) -> Result<Vec<String>> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INBOX);
    let gaps: Vec<&String> = gaps.iter().filter(|v| !v.trim().is_empty()).collect();
    if gaps.is_empty() {
        return Ok(vec![]);
    }
    let mut inbox = load(dir)?;
    let mut ids = vec![];
    for gap in gaps {
        inbox.next_id = inbox.next_id.max(1);
        let id = format!("G-{}", inbox.next_id);
        inbox.next_id += 1;
        inbox.gaps.push(Gap {
            id: id.clone(),
            from: from.to_string(),
            gap: gap.trim().to_string(),
        });
        ids.push(id);
    }
    save(dir, &inbox)?;
    Ok(ids)
}

pub fn load_gaps(dir: &Path) -> Result<Vec<Gap>> {
    Ok(load(dir)?.gaps)
}

/// Once the specifier has discussed it with the user.
pub fn resolve_gap(dir: &Path, id: &str) -> Result<Gap> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::INBOX);
    let mut inbox = load(dir)?;
    let Some(index) = inbox.gaps.iter().position(|v| v.id == id) else {
        bail!("Gap `{id}` not found in `{INBOX_FILE}`");
    };
    let gap = inbox.gaps.remove(index);
    save(dir, &inbox)?;
    Ok(gap)
}

#[cfg(test)]
mod tests {
    use super::{add_gaps, load_gaps, resolve_gap};

    #[test]
    fn a_resolved_gap_leaves_the_inbox_and_its_id_is_not_reused() {
        let dir = std::env::temp_dir().join(format!("penpen-inbox-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let gaps = ["an empty cart".to_string(), " ".to_string()];
        assert_eq!(add_gaps(&dir, "D-1", &gaps).unwrap(), ["G-1"]);
        assert_eq!(resolve_gap(&dir, "G-1").unwrap().from, "D-1");
        assert!(resolve_gap(&dir, "G-1").is_err());
        assert_eq!(add_gaps(&dir, "D-2", &["a".to_string()]).unwrap(), ["G-2"]);
        assert_eq!(load_gaps(&dir).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
