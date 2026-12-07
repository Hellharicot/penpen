//! Backlog dédié `backlog.yaml` (C57b) : les tâches atomiques `T-x` quittent
//! `plan.md` (conservé comme vision globale de l'architecture, SANS les
//! tâches) pour vivre dans `backlog.yaml`, à la racine du dossier harness
//! (à côté de `state.yaml`).
//!
//! - [`BacklogTask`] : entrée `{id, title, description, oracle, status:
//!   pending|done|blocked, depends_on, notes, history, review}` ;
//! - **Migration one-shot** [`migrate_plan_tasks_to_backlog`] : si
//!   `backlog.yaml` est absent et que `plan.md` contient des tâches, elles
//!   sont extraites vers `backlog.yaml`, la version originale de `plan.md`
//!   est archivée (`plan.md.pre-backlog`) puis `plan.md` est réécrit sans
//!   les lignes de tâches (idempotent) ;
//! - `load_backlog` déclenche la migration automatiquement (one-shot) ;
//! - le checksum SHA-256 de `backlog.yaml` est enregistré dans `state.yaml`
//!   (vérifié par `verify_blackboard_integrity`) ;
//! - `backlog.yaml` est archivé/rechargé avec le reste du blackboard.
//!
//! Aucune fonction de ce module ne fait d'appel LLM réel.

use crate::harness_phases::{parse_plan_tasks, task_line_regex};
use crate::harness_state::record_checksum;

use anyhow::{bail, Context, Result};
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
            other => bail!("Invalid backlog task status `{other}` (expected pending | done | blocked)"),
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

/// Charge le backlog depuis `backlog.yaml` ; déclenche d'abord la migration
/// one-shot `plan.md` -> `backlog.yaml` si nécessaire (idempotent).
pub fn load_backlog(dir: &Path) -> Result<Vec<BacklogTask>> {
    migrate_plan_tasks_to_backlog(dir)?;
    let path = backlog_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let backlog: Backlog = serde_yaml::from_str(&text)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(backlog.tasks)
}

/// Charge le backlog depuis `backlog.yaml` **sans** déclencher la migration
/// one-shot `plan.md` -> `backlog.yaml` (C57d : la transition Phase 3->4 lit
/// l'état réel du backlog, pas une migration implicite).
pub fn load_backlog_no_migrate(dir: &Path) -> Result<Vec<BacklogTask>> {
    let path = backlog_path(dir);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let backlog: Backlog = serde_yaml::from_str(&text)
        .with_context(|| format!("Malformed `{}`", path.display()))?;
    Ok(backlog.tasks)
}

/// Écrit `backlog.yaml` (écriture harnais) et enregistre son checksum dans
/// `state.yaml`.
pub fn save_backlog(dir: &Path, tasks: &[BacklogTask]) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let backlog = Backlog { tasks: tasks.to_vec() };
    let text = serde_yaml::to_string(&backlog).context("Unable to serialize `backlog.yaml`")?;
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

/// Migration one-shot : extrait les tâches de `plan.md` vers `backlog.yaml`,
/// archive la version originale de `plan.md` (`plan.md.pre-backlog`) puis
/// réécrit `plan.md` sans les lignes de tâches. Retourne `true` si une
/// migration a eu lieu. Idempotent (rien à faire si `backlog.yaml` existe
/// déjà ou si `plan.md` ne contient aucune tâche).
pub fn migrate_plan_tasks_to_backlog(dir: &Path) -> Result<bool> {
    if backlog_path(dir).exists() {
        return Ok(false);
    }
    let plan_path = dir.join("plan.md");
    if !plan_path.exists() {
        return Ok(false);
    }
    let text = read_to_string(&plan_path).with_context(|| format!("Unable to read `{}`", plan_path.display()))?;
    let parsed = parse_plan_tasks(&text);
    if parsed.is_empty() {
        return Ok(false);
    }
    // Archive la version originale de plan.md avant réécriture.
    let archive_path = dir.join("plan.md.pre-backlog");
    write(&archive_path, &text).with_context(|| format!("Unable to archive `{}`", archive_path.display()))?;
    // Tâches extraites vers backlog.yaml.
    let tasks: Vec<BacklogTask> = parsed
        .iter()
        .map(|t| BacklogTask {
            id: t.id.clone(),
            title: t.title.clone(),
            description: String::new(),
            oracle: String::new(),
            status: if t.done { BacklogStatus::Done } else { BacklogStatus::Pending },
            depends_on: Vec::new(),
            notes: String::new(),
            history: Vec::new(),
            review: None,
        })
        .collect();
    save_backlog(dir, &tasks)?;
    // Réécrit plan.md sans les lignes de tâches (vision globale conservée).
    let re = task_line_regex();
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if re.captures(line).ok().flatten().is_some() {
            continue;
        }
        out.push_str(line);
    }
    crate::harness_state::write_body(dir, "plan.md", &out)?;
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
                && t.depends_on
                    .iter()
                    .all(|dep| tasks.iter().any(|o| o.id == *dep && o.status == BacklogStatus::Done))
        })
        .cloned())
}

/// Ajoute une tâche au backlog (C57c) : id auto `T-N` (N = max existant + 1,
/// au moins 1), champs `title`/`description`/`oracle`/`depends_on`/`notes`.
/// Retourne l'id attribué. Écriture harnais + checksum mis à jour.
pub fn append_task(
    dir: &Path,
    title: &str,
    description: &str,
    oracle: &str,
    depends_on: &[String],
    notes: &str,
) -> Result<String> {
    if title.trim().is_empty() {
        bail!("`append_task` exige un `title` non vide");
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
        notes: notes.to_string(),
        history: Vec::new(),
        review: None,
    });
    save_backlog(dir, &tasks)?;
    Ok(id)
}

/// Met à jour le statut (`pending|done|blocked`) d'une tâche (C57c) :
/// ajoute une entrée à `history` et remplace `notes` si fourni non vide.
/// Écriture harnais + checksum mis à jour.
pub fn set_task_status(dir: &Path, task_id: &str, status: &str, notes: Option<&str>) -> Result<()> {
    let status = BacklogStatus::parse(status)?;
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Tâche `{task_id}` introuvable dans `backlog.yaml`");
    };
    task.history
        .push(format!("status -> {}", status.as_str()));
    if let Some(n) = notes {
        if !n.trim().is_empty() {
            task.notes = n.to_string();
        }
    }
    task.status = status;
    save_backlog(dir, &tasks)
}

/// Écrit le champ `review` d'une tâche (C57c). Écriture harnais + checksum.
pub fn review_task(dir: &Path, task_id: &str, review: &str) -> Result<()> {
    if review.trim().is_empty() {
        bail!("`review_task` exige un `review` non vide");
    }
    let mut tasks = load_backlog(dir)?;
    let Some(task) = tasks.iter_mut().find(|t| t.id == task_id) else {
        bail!("Tâche `{task_id}` introuvable dans `backlog.yaml`");
    };
    task.review = Some(review.to_string());
    save_backlog(dir, &tasks)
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
        .filter(|dep| !tasks.iter().any(|o| o.id == **dep && o.status == BacklogStatus::Done))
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
        ctx.push_str(&format!("\n**Description** :\n{}\n", task.description.trim()));
    }
    if !task.oracle.trim().is_empty() {
        ctx.push_str(&format!("\n**Oracle (critère de réussite)** :\n{}\n", task.oracle.trim()));
    }
    if !task.depends_on.is_empty() {
        ctx.push_str(&format!("\n**Dépendances** : {}\n", task.depends_on.join(", ")));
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
    use super::*;
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!("penpen-backlog-{tag}-{}-{}", std::process::id(), crate::harness::timestamp()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn migration_one_shot_extracts_tasks_from_plan_md() {
        let dir = tmp_dir("mig");
        crate::harness_state::write_blackboard_file(
            &dir,
            "plan.md",
            "status: APPROVED",
            "# Plan\n\n## Vision\n\n- [ ] T-1 : Ajouter le flag\n- [x] T-2 : Corriger le bug\n",
        )
        .unwrap();
        assert!(migrate_plan_tasks_to_backlog(&dir).unwrap());
        // backlog.yaml créé avec les 2 tâches.
        let tasks = load_backlog(&dir).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].id, "T-1");
        assert_eq!(tasks[0].status, BacklogStatus::Pending);
        assert_eq!(tasks[1].id, "T-2");
        assert_eq!(tasks[1].status, BacklogStatus::Done);
        // plan.md réécrit sans tâches, original archivé.
        let plan = fs::read_to_string(dir.join("plan.md")).unwrap();
        assert!(!plan.contains("T-1"), "tâches retirées de plan.md: {plan}");
        assert!(plan.contains("## Vision"));
        let orig = fs::read_to_string(dir.join("plan.md.pre-backlog")).unwrap();
        assert!(orig.contains("- [ ] T-1 : Ajouter le flag"));
        // Idempotent : second appel ne migre plus.
        assert!(!migrate_plan_tasks_to_backlog(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_noop_without_tasks_or_backlog_exists() {
        let dir = tmp_dir("noop");
        crate::harness_state::write_blackboard_file(&dir, "plan.md", "status: DRAFT", "# Plan sans tâches\n").unwrap();
        assert!(!migrate_plan_tasks_to_backlog(&dir).unwrap());
        assert!(!backlog_path(&dir).exists());
        // backlog.yaml déjà présent -> pas de migration.
        save_backlog(&dir, &[BacklogTask {
            id: "T-9".into(),
            title: "x".into(),
            description: String::new(),
            oracle: String::new(),
            status: BacklogStatus::Pending,
            depends_on: Vec::new(),
            notes: String::new(),
            history: Vec::new(),
            review: None,
        }])
        .unwrap();
        crate::harness_state::write_body(&dir, "plan.md", "- [ ] T-1 : a\n").unwrap();
        assert!(!migrate_plan_tasks_to_backlog(&dir).unwrap());
        assert_eq!(load_backlog(&dir).unwrap().len(), 1);
        let _ = fs::remove_dir_all(&dir);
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
        assert!(ctx.contains("T-2") && ctx.contains("tâche deux"), "ctx: {ctx}");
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
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        assert_eq!(load_backlog(&dir).unwrap()[0].status, BacklogStatus::Done);
        // Checksum à jour -> pas de tampering détecté.
        assert!(crate::harness_state::verify_blackboard_integrity(&dir).unwrap().is_empty());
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
            notes: "note".into(),
            history: vec!["2024-01-01: créé".into()],
            review: Some("OK".into()),
        };
        save_backlog(&dir, &[task.clone()]).unwrap();
        assert_eq!(load_backlog(&dir).unwrap(), vec![task]);
        let _ = fs::remove_dir_all(&dir);
    }
}
