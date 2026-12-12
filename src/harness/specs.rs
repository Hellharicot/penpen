//! Structured `specs.yaml`: the blackboard's `OBJ-x` objectives, at the root
//! of the harness directory (next to `state.yaml` and `backlog.yaml`).
//!
//! - [`SpecsYaml`]: envelope `{objectives: Vec<SpecObjective>, next_id}`;
//! - [`SpecObjective`]: `{id: OBJ-x, title, given, when, then, covers?}`;
//! - [`persist_specs_yaml`] / [`load_specs_yaml`]: YAML persistence + checksum
//!   in `state.yaml` (a missing file is tolerated on read);
//! - CRUD: [`add_spec`] / [`update_spec`] / [`remove_spec`] /
//!   [`read_spec`] / [`read_specs`] — `OBJ-<n>` IDs are allocated by the
//!   harness (max+1, never reused after `remove_spec`, persistent
//!   `next_id` counter);
//! - `specs.yaml` is created when the blackboard is initialized, with the
//!   `objectives: []` template.
//!
//! No function in this module makes a real LLM call.

use crate::harness::state::record_checksum;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{create_dir_all, read_to_string, write};
use std::path::Path;

/// Name of the structured specs file at the root of the harness directory.
pub const SPECS_FILE: &str = "specs.yaml";

/// Empty YAML template for `specs.yaml` (created at blackboard init).
#[allow(dead_code)]
pub const SPECS_TEMPLATE: &str = "objectives: []\nnext_id: 1\n";

/// An `OBJ-x` objective in `specs.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecObjective {
    /// Identifier `OBJ-<n>`.
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub given: String,
    #[serde(default)]
    pub when: String,
    #[serde(default)]
    pub then: String,
    /// Related objectives covered by this one (optional).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
}

/// Root envelope of `specs.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpecsYaml {
    #[serde(default)]
    pub objectives: Vec<SpecObjective>,
    /// Persistent allocation counter for `OBJ-<n>` IDs: max+1 of all IDs ever
    /// allocated (never reused after `remove_spec`).
    #[serde(default = "default_next_id")]
    pub next_id: u64,
}

fn default_next_id() -> u64 {
    1
}

impl SpecsYaml {
    /// Next allocated `OBJ-<n>` ID (persistent max+1).
    pub fn allocate_id(&mut self) -> String {
        // The counter never goes down, even if objectives were removed: take
        // the max of `next_id` and the highest ID still present + 1 (robust
        // when `next_id` is missing from an old file).
        let max_present = self
            .objectives
            .iter()
            .filter_map(|o| {
                o.id.strip_prefix("OBJ-")
                    .and_then(|n| n.parse::<u64>().ok())
            })
            .max()
            .unwrap_or(0);
        if self.next_id <= max_present {
            self.next_id = max_present + 1;
        }
        let id = format!("OBJ-{}", self.next_id);
        self.next_id += 1;
        id
    }
}

/// Path of `specs.yaml` in the harness directory `dir`.
pub fn specs_path(dir: &Path) -> std::path::PathBuf {
    dir.join(SPECS_FILE)
}

/// Writes `specs.yaml` (harness write) and records its checksum in
/// `state.yaml`.
pub fn persist_specs_yaml(dir: &Path, specs: &SpecsYaml) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = serde_yaml_ng::to_string(specs).context("Unable to serialize `specs.yaml`")?;
    let path = specs_path(dir);
    write(&path, text).with_context(|| format!("Unable to write `{}`", path.display()))?;
    record_checksum(dir, SPECS_FILE)?;
    Ok(())
}

/// Loads `specs.yaml`; returns an empty structure if the file is missing
/// (tolerant).
pub fn load_specs_yaml(dir: &Path) -> Result<SpecsYaml> {
    let path = specs_path(dir);
    if !path.exists() {
        return Ok(SpecsYaml::default());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let specs: SpecsYaml = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(specs)
}

/// Creates `specs.yaml` (`objectives: []` template) if it does not exist yet.
/// Returns `true` if the file was created.
pub fn ensure_specs_file(dir: &Path) -> Result<bool> {
    let path = specs_path(dir);
    if path.exists() {
        return Ok(false);
    }
    persist_specs_yaml(dir, &SpecsYaml::default())?;
    Ok(true)
}

// --- One-shot migration specs.md -> specs.yaml ---

/// Archive file name for a legacy `specs.md`.
pub const LEGACY_SPECS_MD_ARCHIVE: &str = "specs.md.pre-migration";

/// One-shot migration: if a legacy `specs.md` exists in the blackboard `dir`
/// and `specs.yaml` does not exist yet, archive `specs.md` as
/// `specs.md.pre-migration` and create `specs.yaml` (empty template).
/// Idempotent.
pub fn migrate_legacy_specs_md(dir: &Path) -> Result<()> {
    let legacy = dir.join("specs.md");
    if !legacy.exists() || specs_path(dir).exists() {
        return Ok(());
    }
    let archive = dir.join(LEGACY_SPECS_MD_ARCHIVE);
    std::fs::rename(&legacy, &archive).with_context(|| {
        format!(
            "Unable to archive `{}` -> `{}`",
            legacy.display(),
            archive.display()
        )
    })?;
    ensure_specs_file(dir)?;
    Ok(())
}

// --- Specs CRUD ---

/// `add_spec(title, given, when, then, covers)`: adds an objective to
/// `specs.yaml` with an `OBJ-<n>` ID allocated by the harness (persistent
/// max+1, never reused). Returns the allocated ID.
pub fn add_spec(
    dir: &Path,
    title: &str,
    given: &str,
    when: &str,
    then: &str,
    covers: &[String],
) -> Result<String> {
    let mut specs = load_specs_yaml(dir)?;
    let id = specs.allocate_id();
    specs.objectives.push(SpecObjective {
        id: id.clone(),
        title: title.to_string(),
        given: given.to_string(),
        when: when.to_string(),
        then: then.to_string(),
        covers: covers.to_vec(),
    });
    persist_specs_yaml(dir, &specs)?;
    Ok(id)
}

/// `update_spec(id, ...)`: updates an existing objective (only the provided
/// fields are replaced, `covers` included). Fails if the ID is unknown.
pub fn update_spec(
    dir: &Path,
    id: &str,
    title: Option<&str>,
    given: Option<&str>,
    when: Option<&str>,
    then: Option<&str>,
    covers: Option<&[String]>,
) -> Result<()> {
    let mut specs = load_specs_yaml(dir)?;
    let obj = specs
        .objectives
        .iter_mut()
        .find(|o| o.id == id)
        .ok_or_else(|| anyhow::anyhow!("Unknown spec id `{id}` in `{SPECS_FILE}`"))?;
    if let Some(v) = title {
        obj.title = v.to_string();
    }
    if let Some(v) = given {
        obj.given = v.to_string();
    }
    if let Some(v) = when {
        obj.when = v.to_string();
    }
    if let Some(v) = then {
        obj.then = v.to_string();
    }
    if let Some(v) = covers {
        obj.covers = v.to_vec();
    }
    persist_specs_yaml(dir, &specs)?;
    Ok(())
}

/// `remove_spec(id)`: removes an objective from `specs.yaml`. The ID is never
/// reused (persistent `next_id` counter). Fails if the ID is unknown.
pub fn remove_spec(dir: &Path, id: &str) -> Result<()> {
    let mut specs = load_specs_yaml(dir)?;
    let before = specs.objectives.len();
    specs.objectives.retain(|o| o.id != id);
    if specs.objectives.len() == before {
        bail!("Unknown spec id `{id}` in `{SPECS_FILE}`");
    }
    persist_specs_yaml(dir, &specs)?;
    Ok(())
}

/// `read_spec(id)`: returns an objective from `specs.yaml`. Fails if the ID is
/// unknown.
pub fn read_spec(dir: &Path, id: &str) -> Result<SpecObjective> {
    let specs = load_specs_yaml(dir)?;
    specs
        .objectives
        .into_iter()
        .find(|o| o.id == id)
        .ok_or_else(|| anyhow::anyhow!("Unknown spec id `{id}` in `{SPECS_FILE}`"))
}

/// `read_specs()`: returns all objectives from `specs.yaml`.
pub fn read_specs(dir: &Path) -> Result<Vec<SpecObjective>> {
    Ok(load_specs_yaml(dir)?.objectives)
}

#[cfg(test)]
mod tests {
    use super::{
        LEGACY_SPECS_MD_ARCHIVE, SPECS_FILE, SpecObjective, SpecsYaml, add_spec, ensure_specs_file,
        load_specs_yaml, migrate_legacy_specs_md, persist_specs_yaml, read_spec, read_specs,
        remove_spec, update_spec,
    };
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!(
            "penpen-specs-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample_specs() -> SpecsYaml {
        SpecsYaml {
            objectives: vec![
                SpecObjective {
                    id: "OBJ-1".into(),
                    title: "First objective".into(),
                    given: "a context".into(),
                    when: "an action".into(),
                    then: "a result".into(),
                    covers: Vec::new(),
                },
                SpecObjective {
                    id: "OBJ-2".into(),
                    title: "Second objective".into(),
                    given: "g".into(),
                    when: "w".into(),
                    then: "t".into(),
                    covers: vec!["OBJ-1".into()],
                },
            ],
            next_id: 3,
        }
    }

    #[test]
    fn specs_yaml_roundtrip_write_read() {
        let dir = tmp_dir("rt");
        let specs = sample_specs();
        persist_specs_yaml(&dir, &specs).unwrap();
        assert_eq!(load_specs_yaml(&dir).unwrap(), specs);
        // Checksum recorded -> no tampering detected.
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_specs_yaml_tolerates_missing_file() {
        let dir = tmp_dir("absent");
        let specs = load_specs_yaml(&dir).unwrap();
        assert!(specs.objectives.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_specs_file_writes_empty_template_once() {
        let dir = tmp_dir("ensure");
        assert!(ensure_specs_file(&dir).unwrap());
        assert!(!ensure_specs_file(&dir).unwrap(), "already created");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_legacy_specs_md_archives_and_creates_yaml() {
        let dir = tmp_dir("mig");
        fs::write(dir.join("specs.md"), "# Old spec\n").unwrap();
        migrate_legacy_specs_md(&dir).unwrap();
        assert!(!dir.join("specs.md").exists(), "specs.md archived");
        assert!(dir.join(LEGACY_SPECS_MD_ARCHIVE).exists());
        assert!(dir.join(SPECS_FILE).exists(), "specs.yaml created");
        // Idempotent.
        migrate_legacy_specs_md(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    // --- CRUD ---

    #[test]
    fn add_spec_allocates_obj_1_then_obj_2_after_remove() {
        let dir = tmp_dir("crud");
        // add_spec -> OBJ-1.
        let id1 = add_spec(&dir, "t1", "g", "w", "t", &[]).unwrap();
        assert_eq!(id1, "OBJ-1");
        // remove_spec then add_spec -> OBJ-2 (no reuse).
        remove_spec(&dir, "OBJ-1").unwrap();
        let id2 = add_spec(&dir, "t2", "", "", "", &[]).unwrap();
        assert_eq!(id2, "OBJ-2", "the removed ID must not be reused");
        let all = read_specs(&dir).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "OBJ-2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_spec_replaces_fields_and_unknown_id_errors() {
        let dir = tmp_dir("upd");
        add_spec(&dir, "t1", "g", "w", "t", &[]).unwrap();
        update_spec(
            &dir,
            "OBJ-1",
            Some("t1b"),
            None,
            Some("w2"),
            None,
            Some(&["OBJ-9".to_string()]),
        )
        .unwrap();
        let obj = read_spec(&dir, "OBJ-1").unwrap();
        assert_eq!(obj.title, "t1b");
        assert_eq!(obj.given, "g", "field not provided is kept");
        assert_eq!(obj.when, "w2");
        assert_eq!(obj.covers, vec!["OBJ-9".to_string()]);
        assert!(update_spec(&dir, "OBJ-42", Some("x"), None, None, None, None).is_err());
        assert!(read_spec(&dir, "OBJ-42").is_err());
        assert!(remove_spec(&dir, "OBJ-42").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
