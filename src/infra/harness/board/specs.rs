//! `specs.yaml`: the objectives `OBJ-x`. Every write also records the file's checksum in
//! `state.yaml`.

use crate::infra::harness::board::copies::write_document;
use crate::infra::harness::board::state::record_checksum;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{create_dir_all, read_to_string};
use std::path::Path;

pub const SPECS_FILE: &str = "specs.yaml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecObjective {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub given: String,
    #[serde(default)]
    pub when: String,
    #[serde(default)]
    pub then: String,
    /// Inputs with their expected result, given or confirmed by the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub examples: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpecsYaml {
    #[serde(default)]
    pub objectives: Vec<SpecObjective>,
    /// Never goes down, so the id of a removed objective is not reused.
    #[serde(default = "default_next_id")]
    pub next_id: u64,
}

fn default_next_id() -> u64 {
    1
}

impl SpecsYaml {
    pub fn allocate_id(&mut self) -> String {
        // `next_id` is missing from old files.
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

pub fn specs_path(dir: &Path) -> std::path::PathBuf {
    dir.join(SPECS_FILE)
}

pub fn persist_specs_yaml(dir: &Path, specs: &SpecsYaml) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = crate::domain::harness::yaml_text::to_spaced_yaml(specs, SPECS_FILE)?;
    write_document(dir, SPECS_FILE, &text)?;
    record_checksum(dir, SPECS_FILE)?;
    Ok(())
}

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

pub fn ensure_specs_file(dir: &Path) -> Result<bool> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let path = specs_path(dir);
    if path.exists() {
        return Ok(false);
    }
    persist_specs_yaml(dir, &SpecsYaml::default())?;
    Ok(true)
}

pub struct NewSpec<'a> {
    pub title: &'a str,
    pub given: &'a str,
    pub when: &'a str,
    pub then: &'a str,
    pub examples: &'a [String],
    pub covers: &'a [String],
}

pub fn add_spec(
    dir: &Path,
    title: &str,
    given: &str,
    when: &str,
    then: &str,
    examples: &[String],
    covers: &[String],
) -> Result<String> {
    let ids = add_specs(
        dir,
        &[NewSpec {
            title,
            given,
            when,
            then,
            examples,
            covers,
        }],
    )?;
    Ok(ids.into_iter().next().expect("one spec inserted"))
}

/// Appends several objectives under one lock and atomic write, assigning sequential `OBJ-N` ids.
pub fn add_specs(dir: &Path, items: &[NewSpec<'_>]) -> Result<Vec<String>> {
    if items.is_empty() {
        bail!("`specs` must contain at least one objective");
    }
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let mut specs = load_specs_yaml(dir)?;
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        let id = specs.allocate_id();
        specs.objectives.push(SpecObjective {
            id: id.clone(),
            title: item.title.to_string(),
            given: item.given.to_string(),
            when: item.when.to_string(),
            then: item.then.to_string(),
            examples: item.examples.to_vec(),
            covers: item.covers.to_vec(),
        });
        ids.push(id);
    }
    persist_specs_yaml(dir, &specs)?;
    Ok(ids)
}

#[derive(Default)]
pub struct SpecPatch<'a> {
    pub title: Option<&'a str>,
    pub given: Option<&'a str>,
    pub when: Option<&'a str>,
    pub then: Option<&'a str>,
    pub examples: Option<&'a [String]>,
    pub covers: Option<&'a [String]>,
}

/// Only the given fields are replaced.
pub fn update_spec(dir: &Path, id: &str, patch: SpecPatch<'_>) -> Result<()> {
    let SpecPatch {
        title,
        given,
        when,
        then,
        examples,
        covers,
    } = patch;
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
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
    if let Some(v) = examples {
        obj.examples = v.to_vec();
    }
    if let Some(v) = covers {
        obj.covers = v.to_vec();
    }
    persist_specs_yaml(dir, &specs)?;
    Ok(())
}

pub fn remove_spec(dir: &Path, id: &str) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::SPECS);
    let mut specs = load_specs_yaml(dir)?;
    let before = specs.objectives.len();
    specs.objectives.retain(|o| o.id != id);
    if specs.objectives.len() == before {
        bail!("Unknown spec id `{id}` in `{SPECS_FILE}`");
    }
    persist_specs_yaml(dir, &specs)?;
    Ok(())
}

pub fn read_spec(dir: &Path, id: &str) -> Result<SpecObjective> {
    let specs = load_specs_yaml(dir)?;
    specs
        .objectives
        .into_iter()
        .find(|o| o.id == id)
        .ok_or_else(|| anyhow::anyhow!("Unknown spec id `{id}` in `{SPECS_FILE}`"))
}

pub fn read_specs(dir: &Path) -> Result<Vec<SpecObjective>> {
    Ok(load_specs_yaml(dir)?.objectives)
}

#[cfg(test)]
mod tests {
    use super::{add_spec, read_spec, read_specs, remove_spec};
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!(
            "penpen-specs-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn add_spec_allocates_obj_1_then_obj_2_after_remove() {
        let dir = tmp_dir("crud");
        let examples = ["Alice 60, Bob 0 -> Bob owes Alice 30".to_string()];
        let id1 = add_spec(&dir, "t1", "g", "w", "t", &examples, &[]).unwrap();
        assert_eq!(read_spec(&dir, &id1).unwrap().examples, examples);
        assert_eq!(id1, "OBJ-1");
        remove_spec(&dir, "OBJ-1").unwrap();
        let id2 = add_spec(&dir, "t2", "", "", "", &[], &[]).unwrap();
        assert_eq!(id2, "OBJ-2", "the removed ID must not be reused");
        let all = read_specs(&dir).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "OBJ-2");
        let _ = fs::remove_dir_all(&dir);
    }
}
