//! `specs.yaml` structuré (C85) : objectifs `OBJ-x` du blackboard, à la
//! racine du dossier harness (à côté de `state.yaml` et `backlog.yaml`).
//!
//! - [`SpecsYaml`] : enveloppe `{objectives: Vec<SpecObjective>, next_id}` ;
//! - [`SpecObjective`] : `{id: OBJ-x, title, given, when, then, covers?}` ;
//! - [`persist_specs_yaml`] / [`load_specs_yaml`] : persistance YAML + checksum
//!   dans `state.yaml` (lecture tolérante si le fichier est absent) ;
//! - CRUD (C91) : [`add_spec`] / [`update_spec`] / [`remove_spec`] /
//!   [`read_spec`] / [`read_specs`] — les IDs `OBJ-<n>` sont alloués par le
//!   harnais (max+1, jamais réutilisés après `remove_spec`, compteur
//!   persistant `next_id`) ;
//! - `specs.yaml` est créé à l'init du blackboard avec le template
//!   `objectives: []`.
//!
//! Aucune fonction de ce module ne fait d'appel LLM réel.

use crate::harness::state::record_checksum;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{create_dir_all, read_to_string, write};
use std::path::Path;

/// Nom du fichier specs structurées à la racine du dossier harness.
pub const SPECS_FILE: &str = "specs.yaml";

/// Template YAML vide de `specs.yaml` (créé à l'init du blackboard).
#[allow(dead_code)]
pub const SPECS_TEMPLATE: &str = "objectives: []\nnext_id: 1\n";

/// Un objectif `OBJ-x` de `specs.yaml` (C85).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecObjective {
    /// Identifiant `OBJ-<n>`.
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub given: String,
    #[serde(default)]
    pub when: String,
    #[serde(default)]
    pub then: String,
    /// Objectifs liés couverts par celui-ci (optionnel).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<String>,
}

/// Enveloppe racine de `specs.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpecsYaml {
    #[serde(default)]
    pub objectives: Vec<SpecObjective>,
    /// Compteur persistant d'allocation des IDs `OBJ-<n>` (C91) : vaut
    /// max+1 des IDs jamais alloués (jamais réutilisé après `remove_spec`).
    #[serde(default = "default_next_id")]
    pub next_id: u64,
}

fn default_next_id() -> u64 {
    1
}

impl SpecsYaml {
    /// Prochain ID `OBJ-<n>` alloué (max+1 persistant, C91).
    pub fn allocate_id(&mut self) -> String {
        // Le compteur ne descend jamais, même si des objectifs ont été
        // supprimés : on prend le max entre `next_id` et le max des IDs
        // encore présents + 1 (robustesse si next_id absent d'un vieux fichier).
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

/// Chemin de `specs.yaml` dans le dossier harness `dir`.
pub fn specs_path(dir: &Path) -> std::path::PathBuf {
    dir.join(SPECS_FILE)
}

/// Écrit `specs.yaml` (écriture harnais) et enregistre son checksum dans
/// `state.yaml`.
pub fn persist_specs_yaml(dir: &Path, specs: &SpecsYaml) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = serde_yaml_ng::to_string(specs).context("Unable to serialize `specs.yaml`")?;
    let path = specs_path(dir);
    write(&path, text).with_context(|| format!("Unable to write `{}`", path.display()))?;
    record_checksum(dir, SPECS_FILE)?;
    Ok(())
}

/// Charge `specs.yaml` ; retourne une structure vide si le fichier est absent
/// (tolérant).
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

/// Crée `specs.yaml` (template `objectives: []`) s'il n'existe pas encore.
/// Retourne `true` si le fichier a été créé.
pub fn ensure_specs_file(dir: &Path) -> Result<bool> {
    let path = specs_path(dir);
    if path.exists() {
        return Ok(false);
    }
    persist_specs_yaml(dir, &SpecsYaml::default())?;
    Ok(true)
}

// --- C91 : migration one-shot specs.md -> specs.yaml ---

/// Nom du fichier d'archive d'un ancien `specs.md` (C91).
pub const LEGACY_SPECS_MD_ARCHIVE: &str = "specs.md.pre-refonte";

/// C91 : migration one-shot — si un ancien `specs.md` existe dans le
/// blackboard `dir` et que `specs.yaml` n'existe pas encore, archiver
/// `specs.md` en `specs.md.pre-refonte` et créer `specs.yaml` (template
/// vide). Idempotent.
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

// --- C91 : CRUD des specs ---

/// `add_spec(title, given, when, then, covers)` : ajoute un objectif à
/// `specs.yaml` avec un ID `OBJ-<n>` alloué par le harnais (max+1 persistant,
/// jamais réutilisé). Retourne l'ID alloué.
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

/// `update_spec(id, ...)` : met à jour un objectif existant (champs fournis
/// remplacés, `covers` remplacée si non vide). Erreur si l'ID est inconnu.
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

/// `remove_spec(id)` : supprime un objectif de `specs.yaml`. L'ID n'est jamais
/// réutilisé (compteur `next_id` persistant). Erreur si l'ID est inconnu.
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

/// `read_spec(id)` : retourne un objectif de `specs.yaml`. Erreur si l'ID est
/// inconnu.
pub fn read_spec(dir: &Path, id: &str) -> Result<SpecObjective> {
    let specs = load_specs_yaml(dir)?;
    specs
        .objectives
        .into_iter()
        .find(|o| o.id == id)
        .ok_or_else(|| anyhow::anyhow!("Unknown spec id `{id}` in `{SPECS_FILE}`"))
}

/// `read_specs()` : retourne tous les objectifs de `specs.yaml`.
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
                    title: "Premier objectif".into(),
                    given: "un contexte".into(),
                    when: "une action".into(),
                    then: "un résultat".into(),
                    covers: Vec::new(),
                },
                SpecObjective {
                    id: "OBJ-2".into(),
                    title: "Second objectif".into(),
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
        // Checksum enregistré -> pas de tampering détecté.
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
        assert!(!ensure_specs_file(&dir).unwrap(), "déjà créé");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn c91_migrate_legacy_specs_md_archives_and_creates_yaml() {
        let dir = tmp_dir("c91-mig");
        fs::write(dir.join("specs.md"), "# Ancienne spec\n").unwrap();
        migrate_legacy_specs_md(&dir).unwrap();
        assert!(!dir.join("specs.md").exists(), "specs.md archivé");
        assert!(dir.join(LEGACY_SPECS_MD_ARCHIVE).exists());
        assert!(dir.join(SPECS_FILE).exists(), "specs.yaml créé");
        // Idempotent.
        migrate_legacy_specs_md(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    // --- C91 : CRUD ---

    #[test]
    fn c91_add_spec_allocates_obj_1_then_obj_2_after_remove() {
        let dir = tmp_dir("c91-crud");
        // add_spec -> OBJ-1.
        let id1 = add_spec(&dir, "t1", "g", "w", "t", &[]).unwrap();
        assert_eq!(id1, "OBJ-1");
        // remove_spec puis add_spec -> OBJ-2 (pas de réutilisation).
        remove_spec(&dir, "OBJ-1").unwrap();
        let id2 = add_spec(&dir, "t2", "", "", "", &[]).unwrap();
        assert_eq!(id2, "OBJ-2", "l'ID supprimé ne doit pas être réutilisé");
        let all = read_specs(&dir).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "OBJ-2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn c91_update_spec_replaces_fields_and_unknown_id_errors() {
        let dir = tmp_dir("c91-upd");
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
        assert_eq!(obj.given, "g", "champ non fourni conservé");
        assert_eq!(obj.when, "w2");
        assert_eq!(obj.covers, vec!["OBJ-9".to_string()]);
        assert!(update_spec(&dir, "OBJ-42", Some("x"), None, None, None, None).is_err());
        assert!(read_spec(&dir, "OBJ-42").is_err());
        assert!(remove_spec(&dir, "OBJ-42").is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
