//! Backlog dédié `backlog.yaml` (C57b) : les tâches atomiques `T-x` vivent
//! dans `backlog.yaml`, à la racine du dossier harness (à côté de
//! `state.yaml`).
//!
//! - [`BacklogTask`] : entrée `{id, title, description, oracle, status:
//!   pending|done|blocked, depends_on, notes, history, review}` ;
//! - le checksum SHA-256 de `backlog.yaml` est enregistré dans `state.yaml`
//!   (vérifié par `verify_blackboard_integrity`) ;
//! - `backlog.yaml` est archivé/rechargé avec le reste du blackboard.
//!
//! Aucune fonction de ce module ne fait d'appel LLM réel.

use crate::harness::state::record_checksum;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::{create_dir_all, read_to_string, write};
use std::path::Path;

/// Nom du fichier backlog à la racine du dossier harness.
pub const BACKLOG_FILE: &str = "backlog.yaml";

/// Statut d'une tâche du backlog (`pending|done|blocked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BacklogStatus {
    #[serde(rename = "pending")]
    Pending,
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "blocked")]
    Blocked,
}

impl BacklogStatus {
    #[allow(dead_code)]
    pub fn as_str(&self) -> &'static str {
        match self {
            BacklogStatus::Pending => "pending",
            BacklogStatus::Done => "done",
            BacklogStatus::Blocked => "blocked",
        }
    }

    #[allow(dead_code)]
    pub fn parse(v: &str) -> Result<BacklogStatus> {
        match v {
            "pending" => Ok(BacklogStatus::Pending),
            "done" => Ok(BacklogStatus::Done),
            "blocked" => Ok(BacklogStatus::Blocked),
            other => {
                bail!("Invalid backlog task status `{other}` (expected pending | done | blocked)")
            }
        }
    }
}

/// Une tâche atomique du backlog (`backlog.yaml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BacklogTask {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub oracle: String,
    pub status: BacklogStatus,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Objectifs `OBJ-x` de `specs.yaml` couverts par cette tâche (C84).
    #[serde(default)]
    pub covers: Vec<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub history: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
}

/// Enveloppe racine de `backlog.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Backlog {
    #[serde(default)]
    pub tasks: Vec<BacklogTask>,
}

/// Chemin de `backlog.yaml` dans le dossier harness `dir`.
pub fn backlog_path(dir: &Path) -> std::path::PathBuf {
    dir.join(BACKLOG_FILE)
}

/// Charge le backlog depuis `backlog.yaml`.
pub fn load_backlog(dir: &Path) -> Result<Vec<BacklogTask>> {
    let path = backlog_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let backlog: Backlog = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(backlog.tasks)
}

/// Charge le backlog depuis `backlog.yaml` (alias de [`load_backlog`]).
pub fn load_backlog_no_migrate(dir: &Path) -> Result<Vec<BacklogTask>> {
    let path = backlog_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let backlog: Backlog = serde_yaml_ng::from_str(&text)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(backlog.tasks)
}

/// Écrit `backlog.yaml` (écriture harnais) et enregistre son checksum dans
/// `state.yaml`.
pub fn save_backlog(dir: &Path, tasks: &[BacklogTask]) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let backlog = Backlog {
        tasks: tasks.to_vec(),
    };
    let text = serde_yaml_ng::to_string(&backlog).context("Unable to serialize `backlog.yaml`")?;
    let path = backlog_path(dir);
    write(&path, text).with_context(|| format!("Unable to write `{}`", path.display()))?;
    record_checksum(dir, BACKLOG_FILE)?;
    Ok(())
}

/// Crée `backlog.yaml` (template `tasks: []`) s'il n'existe pas encore.
/// Retourne `true` si le fichier a été créé.
pub fn ensure_backlog_file(dir: &Path) -> Result<bool> {
    let path = backlog_path(dir);
    if path.exists() {
        return Ok(false);
    }
    save_backlog(dir, &[])?;
    Ok(true)
}

/// `true` si toutes les tâches du backlog sont `done` (au moins une requise).
pub fn all_tasks_done(dir: &Path) -> Result<bool> {
    let tasks = load_backlog(dir)?;
    Ok(!tasks.is_empty() && tasks.iter().all(|t| t.status == BacklogStatus::Done))
}

/// Prochaine tâche `pending` dont toutes les `depends_on` sont `done`,
/// dans l'ordre du backlog.
pub fn next_pending_task(dir: &Path) -> Result<Option<BacklogTask>> {
    let tasks = load_backlog(dir)?;
    Ok(tasks
        .iter()
        .find(|t| {
            t.status == BacklogStatus::Pending
                && t.depends_on.iter().all(|dep| {
                    tasks
                        .iter()
                        .any(|o| o.id == *dep && o.status == BacklogStatus::Done)
                })
        })
        .cloned())
}

/// Ajoute une tâche au backlog (C92 `add_task`) : id auto `T-N` (N = max
/// existant + 1, au moins 1), champs `title`/`description`/`oracle`/`depends_on`/`covers`/`notes`.
/// Retourne l'id attribué. Écriture harnais + checksum mis à jour.
pub fn add_task(
    dir: &Path,
    title: &str,
    description: &str,
    oracle: &str,
    depends_on: &[String],
    covers: &[String],
    notes: &str,
) -> Result<String> {
    if title.trim().is_empty() {
        bail!("`add_task` exige un `title` non vide");
    }
    let mut tasks = load_backlog(dir)?;
    let next = tasks
        .iter()
        .filter_map(|t| t.id.strip_prefix("T-").and_then(|r| r.parse::<u64>().ok()))
        .max()
        .unwrap_or(0)
        + 1;
    let id = format!("T-{next}");
    tasks.push(BacklogTask {
        id: id.clone(),
        title: title.to_string(),
        description: description.to_string(),
        oracle: oracle.to_string(),
        status: BacklogStatus::Pending,
        depends_on: depends_on.to_vec(),
        covers: covers.to_vec(),
        notes: notes.to_string(),
        history: Vec::new(),
        review: None,
    });
    save_backlog(dir, &tasks)?;
    Ok(id)
}

/// Met à jour une tâche du backlog (C92 `update_task`) : modifie `status`
/// (`pending|done|blocked`, avec entrée `history`), `depends_on`, `review`,
/// `covers` (champs fournis remplacés). Écriture harnais + checksum mis à jour.
pub fn update_task(
    dir: &Path,
    task_id: &str,
    status: Option<&str>,
    depends_on: Option<&[String]>,
    review: Option<&str>,
    covers: Option<&[String]>,
    notes: Option<&str>,
) -> Result<()> {
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Tâche `{task_id}` introuvable dans `backlog.yaml`");
    };
    if let Some(s) = status {
        let status = BacklogStatus::parse(s)?;
        task.history.push(format!("status -> {}", status.as_str()));
        task.status = status;
    }
    if let Some(d) = depends_on {
        task.depends_on = d.to_vec();
    }
    if let Some(r) = review {
        if r.trim().is_empty() {
            bail!("`update_task` exige un `review` non vide");
        }
        task.review = Some(r.to_string());
    }
    if let Some(c) = covers {
        task.covers = c.to_vec();
    }
    if let Some(n) = notes
        && !n.trim().is_empty()
    {
        task.notes = n.to_string();
    }
    save_backlog(dir, &tasks)
}

/// Supprime une tâche du backlog (C92 `remove_task`). Interdit si la tâche
/// est référencée dans les `depends_on` d'une autre tâche, ou si son statut
/// est `done` (verrouillée). Écriture harnais + checksum mis à jour.
pub fn remove_task(dir: &Path, task_id: &str) -> Result<()> {
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter().find(|t| t.id == task_id) else {
        bail!("Tâche `{task_id}` introuvable dans `backlog.yaml`");
    };
    if task.status == BacklogStatus::Done {
        bail!("Tâche `{task_id}` verrouillée : statut `done`, suppression interdite");
    }
    if tasks
        .iter()
        .any(|t| t.id != task_id && t.depends_on.iter().any(|d| d == task_id))
    {
        bail!(
            "Tâche `{task_id}` référencée dans les `depends_on` d'une autre tâche, suppression interdite"
        );
    }
    tasks.retain(|t| t.id != task_id);
    save_backlog(dir, &tasks)
}

/// Lit une tâche du backlog (C92 `read_task`). Erreur si l'id est inconnu.
pub fn read_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    load_backlog(dir)?
        .into_iter()
        .find(|t| t.id == task_id)
        .ok_or_else(|| anyhow::anyhow!("Tâche `{task_id}` introuvable dans `backlog.yaml`"))
}

/// Valide qu'une tâche est dispatchable vers un sous-agent (C57e2) :
/// `task_id` doit exister dans `backlog.yaml`, être `pending` ou `blocked`,
/// et toutes ses `depends_on` doivent être `done`. Erreur explicite sinon.
pub fn validate_dispatch_task(dir: &Path, task_id: &str) -> Result<BacklogTask> {
    if task_id.trim().is_empty() {
        bail!("`task_id` obligatoire et non vide requis pour la délégation");
    }
    let tasks = load_backlog_no_migrate(dir)?;
    let Some(task) = tasks.iter().find(|t| t.id == task_id) else {
        bail!("Tâche `{task_id}` introuvable dans `backlog.yaml`");
    };
    if task.status == BacklogStatus::Done {
        bail!("Tâche `{task_id}` déjà `done` — non dispatchable");
    }
    let unresolved: Vec<&str> = task
        .depends_on
        .iter()
        .filter(|dep| {
            !tasks
                .iter()
                .any(|o| o.id == **dep && o.status == BacklogStatus::Done)
        })
        .map(|s| s.as_str())
        .collect();
    if !unresolved.is_empty() {
        bail!(
            "Tâche `{task_id}` non dispatchable : dépendances non résolues ({})",
            unresolved.join(", ")
        );
    }
    Ok(task.clone())
}

/// Construit le contexte injecté au sous-agent pour une tâche (C57e2) :
/// titre, description, oracle, dépendances, notes — lu depuis `backlog.yaml`.
pub fn build_task_context(task: &BacklogTask) -> String {
    let mut ctx = format!("## Tâche {}\n\n**Titre** : {}\n", task.id, task.title);
    if !task.description.trim().is_empty() {
        ctx.push_str(&format!(
            "\n**Description** :\n{}\n",
            task.description.trim()
        ));
    }
    if !task.oracle.trim().is_empty() {
        ctx.push_str(&format!(
            "\n**Oracle (critère de réussite)** :\n{}\n",
            task.oracle.trim()
        ));
    }
    if !task.depends_on.is_empty() {
        ctx.push_str(&format!(
            "\n**Dépendances** : {}\n",
            task.depends_on.join(", ")
        ));
    }
    if !task.notes.trim().is_empty() {
        ctx.push_str(&format!("\n**Notes** :\n{}\n", task.notes.trim()));
    }
    ctx
}

/// Passe la tâche `task_id` à `done` dans `backlog.yaml` (écriture harnais,
/// checksum mis à jour).
pub fn mark_task_done(dir: &Path, task_id: &str) -> Result<()> {
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Tâche `{task_id}` introuvable dans `backlog.yaml`");
    };
    if task.status == BacklogStatus::Done {
        // C61 : idempotent — déjà cochée n'est pas une erreur (la boucle
        // Phase 4 appelle `mark_task_done` après `report_task done`).
        return Ok(());
    }
    task.status = BacklogStatus::Done;
    save_backlog(dir, &tasks)
}

#[cfg(test)]
mod tests {
    use super::{
        BacklogStatus, BacklogTask, all_tasks_done, build_task_context, load_backlog,
        mark_task_done, next_pending_task, save_backlog, validate_dispatch_task,
    };
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!(
            "penpen-backlog-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn c57e2_validate_dispatch_task_rules() {
        let dir = tmp_dir("dispatch");
        save_backlog(
            &dir,
            &[
                BacklogTask {
                    id: "T-1".into(),
                    title: "tâche un".into(),
                    description: "desc un".into(),
                    oracle: "cargo test vert".into(),
                    status: BacklogStatus::Pending,
                    depends_on: vec!["T-2".into()],
                    covers: Vec::new(),
                    notes: "note".into(),
                    history: Vec::new(),
                    review: None,
                },
                BacklogTask {
                    id: "T-2".into(),
                    title: "tâche deux".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                BacklogTask {
                    id: "T-3".into(),
                    title: "tâche trois".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: BacklogStatus::Done,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();
        // task_id vide -> erreur.
        assert!(validate_dispatch_task(&dir, "").is_err());
        // task_id inconnu -> erreur.
        let err = validate_dispatch_task(&dir, "T-42").unwrap_err();
        assert!(err.to_string().contains("T-42"), "got: {err}");
        // done -> erreur.
        let err = validate_dispatch_task(&dir, "T-3").unwrap_err();
        assert!(err.to_string().contains("done"), "got: {err}");
        // depends_on non résolue -> erreur.
        let err = validate_dispatch_task(&dir, "T-1").unwrap_err();
        assert!(err.to_string().contains("T-2"), "got: {err}");
        // pending sans dépendances -> OK.
        let task = validate_dispatch_task(&dir, "T-2").unwrap();
        assert_eq!(task.id, "T-2");
        // Contexte construit depuis backlog.yaml.
        let ctx = build_task_context(&task);
        assert!(
            ctx.contains("T-2") && ctx.contains("tâche deux"),
            "ctx: {ctx}"
        );
        let ctx1 = build_task_context(&validate_dispatch_task(&dir, "T-2").unwrap());
        assert!(!ctx1.contains("Oracle"), "pas d'oracle vide: {ctx1}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn c57e2_task_context_includes_all_fields() {
        let dir = tmp_dir("ctx");
        save_backlog(
            &dir,
            &[BacklogTask {
                id: "T-7".into(),
                title: "Titre X".into(),
                description: "Description X".into(),
                oracle: "Oracle X".into(),
                status: BacklogStatus::Blocked,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: "Notes X".into(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        // blocked est dispatchable (ask_fixer).
        let task = validate_dispatch_task(&dir, "T-7").unwrap();
        let ctx = build_task_context(&task);
        for expected in ["T-7", "Titre X", "Description X", "Oracle X", "Notes X"] {
            assert!(ctx.contains(expected), "champ {expected} absent de: {ctx}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_pending_task_filters_depends_on() {
        let dir = tmp_dir("deps");
        save_backlog(
            &dir,
            &[
                BacklogTask {
                    id: "T-1".into(),
                    title: "a".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: BacklogStatus::Pending,
                    depends_on: vec!["T-2".into()],
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                BacklogTask {
                    id: "T-2".into(),
                    title: "b".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();
        // T-1 dépend de T-2 (pending) -> la prochaine est T-2.
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-2");
        mark_task_done(&dir, "T-2").unwrap();
        assert_eq!(next_pending_task(&dir).unwrap().unwrap().id, "T-1");
        mark_task_done(&dir, "T-1").unwrap();
        assert!(next_pending_task(&dir).unwrap().is_none());
        assert!(all_tasks_done(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_task_done_updates_backlog_and_checksum() {
        let dir = tmp_dir("done");
        save_backlog(
            &dir,
            &[BacklogTask {
                id: "T-1".into(),
                title: "a".into(),
                description: String::new(),
                oracle: String::new(),
                status: BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        assert_eq!(load_backlog(&dir).unwrap()[0].status, BacklogStatus::Done);
        // Checksum à jour -> pas de tampering détecté.
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        assert!(mark_task_done(&dir, "T-9").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn c61_mark_task_done_is_idempotent_when_already_done() {
        let dir = tmp_dir("done-idem");
        save_backlog(
            &dir,
            &[BacklogTask {
                id: "T-1".into(),
                title: "a".into(),
                description: String::new(),
                oracle: String::new(),
                status: BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        // C61 : second appel -> Ok (pas d'erreur "déjà cochée").
        mark_task_done(&dir, "T-1").unwrap();
        assert_eq!(load_backlog(&dir).unwrap()[0].status, BacklogStatus::Done);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backlog_yaml_roundtrip_with_all_fields() {
        let dir = tmp_dir("rt");
        let task = BacklogTask {
            id: "T-1".into(),
            title: "Titre".into(),
            description: "desc".into(),
            oracle: "cargo test".into(),
            status: BacklogStatus::Blocked,
            depends_on: vec!["T-0".into()],
            covers: vec!["OBJ-1".into()],
            notes: "note".into(),
            history: vec!["2024-01-01: créé".into()],
            review: Some("OK".into()),
        };
        save_backlog(&dir, std::slice::from_ref(&task)).unwrap();
        assert_eq!(load_backlog(&dir).unwrap(), vec![task]);
        let _ = fs::remove_dir_all(&dir);
    }
}
