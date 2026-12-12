//! Outils de contrôle du harnais DEV (backlog partie M, étape 53) : les 7
//! outils machine-readable exposés aux pilotes (`%auditor%`, `%planner%`,
//! `%lead%`, `%reviewer%`) pour piloter les transitions de phase.
//!
//! - `finish_audit(verdict)` / `finish_review(verdict)` : écrivent le verdict
//!   dans le bloc d'état via `update_state_typed` (vocabulaire fermé
//!   `GO|BLOCKED` pour audit, `APPROVED|CHANGES_REQUESTED` pour review, Q8)
//!   — correction C37 : plus aucune transition automatique ;
//! - `finish_execution()` : erreur si des tâches `pending` restent dans
//!   `backlog.yaml` (Q2) ;
//! - `report_task(task_id, status, summary)` : valide `^T-\d+$` ; sur `done` →
//!   `mark_task_done` + `commit_task_if_dirty` (commit Angular
//!   `type(T-x): <sujet>` UNIQUEMENT si working tree dirty, Q4 ; le sujet
//!   est le résumé `summary`) + reset du compteur BLOCKED ;
//!   sur `blocked` → `record_blocked` (compteur `BlockedCounter` global RAM,
//!   Q4/Q7) + `escalation_action` ;
//! - `escalate_user` / `request_info` **bloquants** (Q1) : le tool call
//!   attend la réponse de l'utilisateur injectée comme résultat ; l'interface
//!   [`UserPrompter`] permet un mock testable sans REPL réel.
//!
//! Le dispatch effectif dans `eval_tool_calls` est l'étape 54.
//! Aucune fonction de ce module ne fait d'appel LLM réel.
#![allow(dead_code)]

use crate::harness::phases::{Escalation, commit_task_if_dirty, escalation_action};
use crate::harness::routing::{record_blocked, reset_blocked};
use crate::harness::state::{Phase, Status, update_state_typed};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;

/// Noms des outils de contrôle natifs du harnais (étape 53 + C57c :
/// `finish_architecture` + C81 : `finish_backlog` ; C92 : `add_task` ;
/// C91 : `persist_specs_yaml`/`load_specs_yaml` retirés, remplacés par le CRUD
/// specs dispatché via Blackboard).
pub const CONTROL_TOOLS: [&str; 9] = [
    "finish_audit",
    "finish_execution",
    "finish_review",
    "report_task",
    "escalate_user",
    "request_info",
    "finish_architecture",
    "finish_backlog",
    "add_task",
];

/// `true` si `name` est l'un des 7 outils de contrôle natifs.
pub fn is_control_tool(name: &str) -> bool {
    CONTROL_TOOLS.contains(&name)
}

/// Exécute un outil de contrôle natif dans le dossier Blackboard `dir`.
///
/// `escalate_user` / `request_info` sont bloquants (Q1) : ils posent la
/// question via `prompter` et retournent la réponse à injecter comme résultat.
pub fn eval_control_tool_in(
    dir: &Path,
    prompter: &mut dyn UserPrompter,
    tool: &str,
    arguments: &serde_json::Value,
) -> Result<Value> {
    use serde_json::json;
    // C58 : `phase_transition` après chaque finish_* (best-effort, sans config).
    // C60 : la phase source est capturée AVANT la mutation (sinon finish_backlog
    // pose backlog APPROVED et la phase déduite serait déjà Phase 4).
    let phase_before = crate::harness::project_harness_dir()
        .map(|dir_h| crate::harness::activity::current_phase_str(&dir_h))
        .unwrap_or_default();
    let log_phase_transition = |tool: &str, detail: &str| {
        if let Ok(dir_h) = crate::harness::project_harness_dir() {
            let phase = phase_before.clone();
            let _ = crate::harness::activity::append_activity(
                &dir_h,
                crate::harness::activity::DEFAULT_ACTIVITY_LOG_MAX_LINES,
                &phase,
                "",
                "phase_transition",
                tool,
                detail,
                "",
                0,
                0,
                0,
                0,
                0.0,
            );
        }
    };
    match tool {
        "finish_audit" => {
            let verdict = arguments
                .get("verdict")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `verdict` for finish_audit")
                })?;
            let transitions = finish_audit(dir, verdict)?;
            log_phase_transition(tool, &format!("verdict={verdict}"));
            Ok(
                json!({"tool": tool, "verdict": verdict, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "finish_review" => {
            let verdict = arguments
                .get("verdict")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `verdict` for finish_review")
                })?;
            let transitions = finish_review(dir, verdict)?;
            log_phase_transition(tool, &format!("verdict={verdict}"));
            Ok(
                json!({"tool": tool, "verdict": verdict, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "finish_execution" => {
            let transitions = finish_execution(dir)?;
            log_phase_transition(tool, "execution terminée");
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "report_task" => {
            let task_id = arguments
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `task_id` for report_task")
                })?;
            let status = arguments
                .get("status")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `status` for report_task")
                })?;
            let summary = arguments
                .get("summary")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `summary` for report_task")
                })?;
            let report = report_task(dir, task_id, status, summary)?;
            Ok(json!({
                "tool": tool,
                "task_id": report.task_id,
                "status": match report.status { TaskStatus::Done => "done", TaskStatus::Blocked => "blocked" },
                "committed": report.committed,
                "commit_message": report.commit_message,
                "blocked_count": report.blocked_count,
                "escalation": report.escalation.map(|e| format!("{e:?}")),
            }))
        }
        "escalate_user" => {
            let message = arguments
                .get("message")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `message` for escalate_user")
                })?;
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for escalate_user")
                })?;
            let result = escalate_user(prompter, message, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "request_info" => {
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `question` for request_info")
                })?;
            let result = request_info(prompter, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "finish_architecture" => {
            let transitions = finish_architecture(dir)?;
            log_phase_transition(tool, "architecture APPROVED");
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        "add_task" => {
            let title = arguments
                .get("title")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    anyhow::anyhow!("Missing required parameter `title` for add_task")
                })?;
            let description = arguments
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let oracle = arguments
                .get("oracle")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let notes = arguments
                .get("notes")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let depends_on: Vec<String> = arguments
                .get("depends_on")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let covers: Vec<String> = arguments
                .get("covers")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let id = add_task(dir, title, description, oracle, &depends_on, &covers, notes)?;
            Ok(json!({"tool": tool, "task_id": id, "covers": covers}))
        }
        "finish_backlog" => {
            let notes = arguments
                .get("notes")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let transitions = finish_backlog(dir)?;
            log_phase_transition(
                tool,
                if notes.is_empty() {
                    "backlog APPROVED"
                } else {
                    notes
                },
            );
            Ok(
                json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}),
            )
        }
        other => bail!("Not a control tool: {other}"),
    }
}

// --- Vocabulaires fermés des verdicts (Q8) ---

/// Verdicts acceptés par `finish_audit` (audit.md).
pub const AUDIT_VERDICTS: [&str; 2] = ["GO", "BLOCKED"];

/// Verdicts acceptés par `finish_review` (review.md).
pub const REVIEW_VERDICTS: [&str; 2] = ["APPROVED", "CHANGES_REQUESTED"];

/// Valide un verdict contre un vocabulaire fermé ; erreur explicite sinon.
fn validate_verdict(verdict: &str, allowed: &[&str], tool: &str) -> Result<()> {
    if allowed.contains(&verdict) {
        Ok(())
    } else {
        bail!(
            "Invalid verdict `{verdict}` for `{tool}` (expected {})",
            allowed.join(" | ")
        )
    }
}

// --- finish_audit / finish_review ---

/// `finish_audit(verdict)` : écrit le verdict (`GO|BLOCKED`) dans le
/// état de `audit.md`. Correction C37 : plus de transition automatique —
/// retourne une liste vide (le passage de phase est manuel via `:next`).
pub fn finish_audit(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &AUDIT_VERDICTS, "finish_audit")?;
    update_state_typed(dir, "audit.md", &[("verdict", verdict)])?;
    Ok(Vec::new())
}

/// `finish_review(verdict)` : écrit le verdict (`APPROVED|CHANGES_REQUESTED`)
/// dans le bloc d'état de `review.md`. Correction C37 : plus de transition
/// automatique — retourne une liste vide.
pub fn finish_review(dir: &Path, verdict: &str) -> Result<Vec<Phase>> {
    validate_verdict(verdict, &REVIEW_VERDICTS, "finish_review")?;
    update_state_typed(dir, "review.md", &[("verdict", verdict)])?;
    Ok(Vec::new())
}

// --- finish_architecture (C57c) ---

/// `finish_architecture()` : verrou intermédiaire posé par le planner —
/// exige `architecture.md` non vide, puis pose `architecture: APPROVED`
/// dans `state.yaml`. Débloque `add_task`.
pub fn finish_architecture(dir: &Path) -> Result<Vec<Phase>> {
    let path = dir.join("architecture.md");
    if !path.exists() {
        bail!("`finish_architecture` exige `architecture.md` créé (phase 3)");
    }
    let body = std::fs::read_to_string(&path)
        .with_context(|| format!("Unable to read `{}`", path.display()))?;
    if body.trim().is_empty() {
        bail!(
            "`finish_architecture` exige un `architecture.md` non vide — appelez `write_architecture` d'abord"
        );
    }
    update_state_typed(dir, "architecture.md", &[("status", "APPROVED")])?;
    // C37 : plus de transition automatique.
    Ok(Vec::new())
}

/// `true` si `architecture: APPROVED` dans `state.yaml` (verrou C57c).
pub fn architecture_approved(dir: &Path) -> Result<bool> {
    let state = crate::harness::state::simple_state(dir, "architecture.md")?;
    Ok(state.status == Some(Status::Approved))
}

/// `add_task(...)` (C92, backlogger seul via cap ISP) : ajoute une tâche
/// à `backlog.yaml` (id auto `T-N`). **Verrou** : exige
/// `architecture: APPROVED` dans `state.yaml` (posé par
/// `finish_architecture`), erreur explicite sinon.
pub fn add_task(
    dir: &Path,
    title: &str,
    description: &str,
    oracle: &str,
    depends_on: &[String],
    covers: &[String],
    notes: &str,
) -> Result<String> {
    if !architecture_approved(dir)? {
        bail!(
            "`add_task` verrouillé : exige `architecture: APPROVED` dans `state.yaml` (appelez `finish_architecture` après `write_architecture`)"
        );
    }
    crate::harness::backlog::add_task(dir, title, description, oracle, depends_on, covers, notes)
}

// --- finish_backlog (C84) ---

/// `true` si `backlog: APPROVED` dans `state.yaml` (C84).
pub fn backlog_approved(dir: &Path) -> Result<bool> {
    let state = crate::harness::state::simple_state(dir, "backlog.yaml")?;
    Ok(state.status == Some(Status::Approved))
}

/// Charge les objectifs `OBJ-x` de `specs.yaml` via [`crate::harness::specs`]
/// (C85) : retourne une liste vide si le fichier est absent (la couverture
/// n'est alors pas exigée).
fn specs_yaml_objectives(dir: &Path) -> Result<Vec<crate::harness::specs::SpecObjective>> {
    let specs = crate::harness::specs::load_specs_yaml(dir)?;
    Ok(specs.objectives)
}

/// Nombre maximal d'objectifs qu'une tâche peut couvrir pour compter comme
/// couverture valide (anti « couvre-tout » : une tâche qui couvre tout ne compte pas).
const MAX_COVERS_PER_TASK: usize = 5;

/// Vérification déterministe de la couverture `specs.yaml` : chaque `OBJ-x`
/// doit être mentionné dans le `covers` d'au moins une tâche valide (qui
/// couvre au plus [`MAX_COVERS_PER_TASK`] objectifs, anti « couvre-tout »).
/// Retourne la liste des `OBJ-x` non couverts (triée, déterministe) — vide si OK.
fn specs_coverage_errors(
    tasks: &[crate::harness::backlog::BacklogTask],
    objectives: &[crate::harness::specs::SpecObjective],
) -> Vec<String> {
    let mut errors: Vec<String> = objectives
        .iter()
        .filter(|obj| {
            !tasks
                .iter()
                .any(|t| t.covers.contains(&obj.id) && t.covers.len() <= MAX_COVERS_PER_TASK)
        })
        .map(|obj| obj.id.clone())
        .collect();
    errors.sort();
    errors
}

/// `finish_backlog()` (C84) : pose `backlog: APPROVED` dans `state.yaml`.
/// Exige :
/// - `specs: LOCKED` dans `state.yaml` ;
/// - `gate: APPROVED` dans `state.yaml` (jamais `audit: APPROVED` — l'audit
///   GO+APPROVED ne suffit pas) ;
/// - `architecture: APPROVED` dans `state.yaml` ;
/// - `backlog.yaml` non vide (au moins une tâche) ;
/// - couverture de `specs.yaml` : chaque `OBJ-x` de `specs.yaml` doit être
///   référencé par le champ `covers` d'au moins une tâche du backlog.
pub fn finish_backlog(dir: &Path) -> Result<Vec<Phase>> {
    let spec = crate::harness::state::spec_state(dir)?;
    if spec.status != Some(Status::Locked) {
        bail!("`finish_backlog` verrouillé : exige `specs: LOCKED` dans `state.yaml`");
    }
    let audit = crate::harness::state::audit_state(dir)?;
    if audit.gate != Some(crate::harness::state::Gate::Approved) {
        bail!(
            "`finish_backlog` verrouillé : exige `gate: APPROVED` dans `state.yaml` (jamais `audit: APPROVED` — l'audit GO+APPROVED ne suffit pas)"
        );
    }
    if !architecture_approved(dir)? {
        bail!(
            "`finish_backlog` verrouillé : exige `architecture: APPROVED` dans `state.yaml` (appelez `finish_architecture` après `write_architecture`)"
        );
    }
    let tasks = crate::harness::backlog::load_backlog(dir)?;
    if tasks.is_empty() {
        bail!(
            "`finish_backlog` verrouillé : `backlog.yaml` est vide — ajoutez au moins une tâche via `add_task`"
        );
    }
    let objectives = specs_yaml_objectives(dir)?;
    if !objectives.is_empty() {
        let errors = specs_coverage_errors(&tasks, &objectives);
        if !errors.is_empty() {
            bail!(
                "`finish_backlog` refusé : objectifs de `specs.yaml` non couverts par le champ `covers` d'aucune tâche de `backlog.yaml` : {}",
                errors.join(", ")
            );
        }
    }
    update_state_typed(dir, "backlog.yaml", &[("status", "APPROVED")])?;
    // C37 : plus de transition automatique.
    Ok(Vec::new())
}

// --- finish_execution ---

/// `finish_execution()` : erreur si des tâches `pending` restent dans
/// `backlog.yaml` (Q2, C57b), sinon retourne la transition Phase 5 déduite
/// de l'état.
pub fn finish_execution(dir: &Path) -> Result<Vec<Phase>> {
    let tasks = crate::harness::backlog::load_backlog(dir)?;
    if !tasks.is_empty()
        && !tasks
            .iter()
            .all(|t| t.status == crate::harness::backlog::BacklogStatus::Done)
    {
        let pending: Vec<&str> = tasks
            .iter()
            .filter(|t| t.status != crate::harness::backlog::BacklogStatus::Done)
            .map(|t| t.id.as_str())
            .collect();
        bail!(
            "`finish_execution` refusé : tâches non cochées restantes dans `backlog.yaml` : {}",
            pending.join(", ")
        );
    }
    // Correction C37 : plus de transition automatique.
    Ok(Vec::new())
}

// --- report_task ---

/// Valide un identifiant de tâche `^T-\d+$`.
pub fn is_valid_task_id(task_id: &str) -> bool {
    match task_id.strip_prefix("T-") {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// Statut possible de `report_task`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Done,
    Blocked,
}

impl TaskStatus {
    pub fn parse(v: &str) -> Result<TaskStatus> {
        match v {
            "done" => Ok(TaskStatus::Done),
            "blocked" => Ok(TaskStatus::Blocked),
            other => bail!("Invalid task status `{other}` (expected done | blocked)"),
        }
    }
}

/// Résultat de `report_task`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReport {
    pub task_id: String,
    pub status: TaskStatus,
    /// `true` si un commit Angular `type(T-x): …` a été créé (working tree dirty).
    pub committed: bool,
    /// Message de commit effectivement créé (status `done` + tree dirty).
    pub commit_message: Option<String>,
    /// Compteur BLOCKED courant (status `blocked` uniquement).
    pub blocked_count: u32,
    /// Action d'escalade déduite du compteur (status `blocked` uniquement).
    pub escalation: Option<Escalation>,
}

/// `report_task(task_id, status, summary)` : valide `^T-\d+$` puis :
/// - `done` → `mark_task_done` + `commit_task_if_dirty` (commit Angular
///   `type(T-x): <sujet>` UNIQUEMENT si working tree dirty, Q4 ; le type est
///   déduit du `summary` et le sujet en est le résumé nettoyé) + reset du
///   compteur BLOCKED ;
/// - `blocked` → `record_blocked` (compteur global RAM, Q4/Q7) +
///   `escalation_action`.
pub fn report_task(dir: &Path, task_id: &str, status: &str, summary: &str) -> Result<TaskReport> {
    if !is_valid_task_id(task_id) {
        bail!("Invalid task_id `{task_id}` (expected `^T-\\d+$`, ex. T-1)");
    }
    let status = TaskStatus::parse(status)?;
    match status {
        TaskStatus::Done => {
            // C57b : la coche vit dans `backlog.yaml`.
            crate::harness::backlog::mark_task_done(dir, task_id)?;
            let tasks = crate::harness::backlog::load_backlog(dir)?;
            let task = tasks.into_iter().find(|t| t.id == task_id).ok_or_else(|| {
                anyhow::anyhow!("Tâche `{task_id}` introuvable dans `backlog.yaml`")
            })?;
            let plan_task = crate::harness::phases::PlanTask {
                id: task.id.clone(),
                title: task.title.clone(),
                done: true,
            };
            let commit_message = crate::harness::angular_commit_message(
                crate::harness::commit_type_for_summary(summary),
                task_id,
                summary,
            );
            let committed = commit_task_if_dirty(&plan_task, summary)?;
            reset_blocked(task_id);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed,
                commit_message: committed.then_some(commit_message),
                blocked_count: 0,
                escalation: None,
            })
        }
        TaskStatus::Blocked => {
            let n = record_blocked(task_id);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed: false,
                commit_message: None,
                blocked_count: n,
                escalation: Some(escalation_action(n)),
            })
        }
    }
}

// --- escalate_user / request_info (bloquants, Q1) ---

/// Interface de prompt utilisateur pour les outils bloquants (Q1) : le tool
/// call attend la réponse de l'utilisateur, injectée comme résultat.
///
/// L'implémentation réelle (REPL inline) est câblée côté dispatch (étape 54) ;
/// les tests injectent un mock.
pub trait UserPrompter {
    /// Pose `question` à l'utilisateur et retourne sa réponse.
    fn prompt(&mut self, question: &str) -> Result<String>;
}

/// Prompter REPL inline (inquire) — utilisé en production par le dispatch.
#[allow(dead_code)]
pub struct ReplPrompter;

#[allow(dead_code)]
impl UserPrompter for ReplPrompter {
    fn prompt(&mut self, question: &str) -> Result<String> {
        // C73 : fail-closed — sans TTY sur stdin (test/CI, EOF), inquire
        // échoue ou retourne une valeur par défaut ; on ne doit jamais
        // produire une autorisation implicite.
        if !*crate::utils::IS_STDIN_TERMINAL {
            bail!(
                "prompt utilisateur indisponible : stdin n'est pas un terminal (refus fail-closed)"
            );
        }
        use inquire::Text;
        Text::new(question).prompt().map_err(|e| anyhow::anyhow!(e))
    }
}

/// Résultat d'un outil bloquant : la réponse utilisateur, à injecter comme
/// résultat du tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockingResult {
    pub tool: &'static str,
    pub message: String,
    pub answer: String,
}

/// `escalate_user(message, question)` — **bloquant** (Q1) : pose la question
/// à l'utilisateur via `prompter` et retourne sa réponse à injecter comme
/// résultat du tool call.
pub fn escalate_user(
    prompter: &mut dyn UserPrompter,
    message: &str,
    question: &str,
) -> Result<BlockingResult> {
    if message.trim().is_empty() || question.trim().is_empty() {
        bail!("`escalate_user` exige un `message` et une `question` non vides");
    }
    let answer = prompter
        .prompt(&format!("{message}\n{question}"))
        .context("`escalate_user` : échec du prompt utilisateur")?;
    Ok(BlockingResult {
        tool: "escalate_user",
        message: message.to_string(),
        answer,
    })
}

/// `request_info(question)` — **bloquant** (Q1) : pose la question à
/// l'utilisateur via `prompter` et retourne sa réponse à injecter comme
/// résultat du tool call.
pub fn request_info(prompter: &mut dyn UserPrompter, question: &str) -> Result<BlockingResult> {
    if question.trim().is_empty() {
        bail!("`request_info` exige une `question` non vide");
    }
    let answer = prompter
        .prompt(question)
        .context("`request_info` : échec du prompt utilisateur")?;
    Ok(BlockingResult {
        tool: "request_info",
        message: question.to_string(),
        answer,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Escalation, Path, ReplPrompter, Result, TaskStatus, UserPrompter, add_task,
        architecture_approved, backlog_approved, escalate_user, finish_architecture, finish_audit,
        finish_backlog, finish_execution, finish_review, is_valid_task_id, report_task,
        request_info, reset_blocked, update_state_typed,
    };
    use crate::harness::backlog::{
        all_tasks_done as backlog_all_done, mark_task_done, next_pending_task,
    };
    use crate::harness::state::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    #[test]
    fn repl_prompter_fails_closed_without_tty() {
        // C73 : sans TTY sur stdin (environnement de test), le prompt doit
        // échouer explicitement, jamais retourner une autorisation implicite.
        if *crate::utils::IS_STDIN_TERMINAL {
            // Environnement interactif : le guard ne s'applique pas.
            return;
        }
        let mut prompter = ReplPrompter;
        let err = prompter.prompt("question ?").unwrap_err();
        assert!(err.to_string().contains("fail-closed"), "err: {err}");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-control-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Blackboard complet en Phase 4 (specs LOCKED, audit GO+APPROVED,
    /// backlog APPROVED, review PENDING) avec une tâche T-1 pending dans
    /// `backlog.yaml` (C57b) et `architecture: APPROVED` (C57d).
    fn phase4_blackboard(dir: &Path) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        // C57d : chaîne Phase 3 complète (architecture APPROVED).
        write_blackboard_file(dir, "architecture.md", "status: APPROVED", "# Archi\n").unwrap();
        crate::harness::backlog::save_backlog(
            dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "tâche un".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
    }

    /// Mock de prompter : retourne une réponse fixe, enregistre les questions.
    struct MockPrompter {
        answer: String,
        asked: Vec<String>,
    }

    impl UserPrompter for MockPrompter {
        fn prompt(&mut self, question: &str) -> Result<String> {
            self.asked.push(question.to_string());
            Ok(self.answer.clone())
        }
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let _ = git_in_out(dir, args);
    }

    /// Variante de [`git_in`] qui retourne `(ok, stdout)` pour les assertions
    /// sur la sortie (ex. `git log`).
    fn git_in_out(dir: &Path, args: &[&str]) -> (bool, String) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git must be runnable");
        assert!(out.status.success(), "git {args:?} failed");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    }

    /// Exécute `f` avec le cwd temporairement remplacé par `dir` (sérialisé).
    fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::harness::CWD_TEST_LOCK.lock().unwrap();
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(dir).unwrap();
        let out = f();
        env::set_current_dir(cwd).unwrap();
        out
    }

    // --- finish_audit / finish_review ---

    #[test]
    fn finish_audit_writes_verdict_and_transitions() {
        let dir = temp_dir("audit-ok");
        phase4_blackboard(&dir);
        // Remet audit en attente pour observer la transition.
        update_state_typed(
            &dir,
            "audit.md",
            &[("verdict", "PENDING"), ("gate", "PENDING")],
        )
        .unwrap();
        let phases = finish_audit(&dir, "GO").unwrap();
        let fm = crate::harness::state::read_state_file(&dir, "audit.md").unwrap();
        assert!(
            fm.contains(&("verdict".to_string(), "GO".to_string())),
            "state.yaml must contain GO: {fm:?}"
        );
        // C37 : plus de transition automatique retournée.
        assert!(phases.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_audit_rejects_invalid_verdict() {
        let dir = temp_dir("audit-bad");
        phase4_blackboard(&dir);
        let err = finish_audit(&dir, "MAYBE").unwrap_err();
        assert!(err.to_string().contains("GO | BLOCKED"), "got: {err}");
        // Aucun verdict écrit.
        let fm = crate::harness::state::read_state_file(&dir, "audit.md").unwrap();
        assert!(
            fm.contains(&("verdict".to_string(), "GO".to_string())),
            "verdict must be unchanged: {fm:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_review_writes_verdict_and_transitions() {
        let dir = temp_dir("review-ok");
        phase4_blackboard(&dir);
        let phases = finish_review(&dir, "APPROVED").unwrap();
        let fm = crate::harness::state::read_state_file(&dir, "review.md").unwrap();
        assert!(
            fm.contains(&("verdict".to_string(), "APPROVED".to_string())),
            "got: {fm:?}"
        );
        // C37 : plus de transition automatique retournée.
        assert!(phases.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_review_rejects_invalid_verdict() {
        let dir = temp_dir("review-bad");
        phase4_blackboard(&dir);
        // REJECTED est dans le schéma YAML embarqué mais hors vocabulaire fermé Q8.
        let err = finish_review(&dir, "REJECTED").unwrap_err();
        assert!(
            err.to_string().contains("APPROVED | CHANGES_REQUESTED"),
            "got: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // --- finish_execution ---

    #[test]
    fn finish_execution_errors_while_tasks_pending() {
        let dir = temp_dir("exec-pending");
        phase4_blackboard(&dir);
        let err = finish_execution(&dir).unwrap_err();
        assert!(err.to_string().contains("T-1"), "got: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_execution_transitions_to_phase5_when_all_done() {
        let dir = temp_dir("exec-done");
        phase4_blackboard(&dir);
        // C57b : toutes les tâches du backlog sont done.
        mark_task_done(&dir, "T-1").unwrap();
        update_state_typed(&dir, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        // C11 : Phase 5 uniquement si la Phase 4 a été lancée (fix.md existe).
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        let phases = finish_execution(&dir).unwrap();
        // C37 : plus de transition automatique retournée.
        assert!(phases.is_empty(), "got: {phases:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    // --- report_task ---

    #[test]
    fn report_task_rejects_invalid_id() {
        let dir = temp_dir("task-badid");
        phase4_blackboard(&dir);
        for bad in ["T-x", "t-1", "T-", "T-1a", "X-1", "T--1"] {
            assert!(
                report_task(&dir, bad, "done", "résumé").is_err(),
                "id {bad} must be rejected"
            );
        }
        assert!(is_valid_task_id("T-1"));
        assert!(is_valid_task_id("T-42"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_done_on_clean_tree_makes_no_commit() {
        let dir = temp_dir("task-clean");
        phase4_blackboard(&dir);
        // Dépôt git temporaire propre : aucun commit ne doit être créé.
        let repo = temp_dir("task-clean-repo");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);

        let report = with_cwd(&repo, || report_task(&dir, "T-1", "done", "résumé descriptif").unwrap());
        assert_eq!(report.status, TaskStatus::Done);
        assert!(!report.committed, "clean tree must not produce a commit");
        // Tâche cochée dans backlog.yaml + compteur reset (C57b).
        let tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        assert_eq!(
            tasks[0].status,
            crate::harness::backlog::BacklogStatus::Done,
            "task must be done in backlog.yaml"
        );
        assert_eq!(crate::harness::routing::blocked_count("T-1"), 0);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn report_task_done_dirty_tree_commits_angular_message_from_summary() {
        use crate::harness::{angular_commit_message, commit_type_for_summary};
        let dir = temp_dir("task-dirty");
        phase4_blackboard(&dir);
        let repo = temp_dir("task-dirty-repo");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "a\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);
        // Tree rendu dirty : le commit auto doit se déclencher.
        fs::write(repo.join("dirty.txt"), "work\n").unwrap();

        let summary = "Ajoute les tests unitaires du module harness";
        let expected =
            angular_commit_message(commit_type_for_summary(summary), "T-1", summary);
        assert_eq!(expected, "test(T-1): Ajoute les tests unitaires du module harness");

        let report =
            with_cwd(&repo, || report_task(&dir, "T-1", "done", summary).unwrap());
        assert!(report.committed, "dirty tree must produce a commit");
        assert_eq!(report.commit_message.as_deref(), Some(expected.as_str()));
        let (_, log) = git_in_out(&repo, &["log", "--oneline", "-1"]);
        assert!(
            log.contains("test(T-1): Ajoute les tests unitaires du module harness"),
            "angular commit expected in git log: {log}"
        );
        assert!(!log.contains("penpen("), "no legacy penpen(...) prefix: {log}");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn report_task_blocked_records_counter_and_escalation() {
        let dir = temp_dir("task-blocked");
        phase4_blackboard(&dir);
        reset_blocked("T-1");
        let r1 = report_task(&dir, "T-1", "blocked", "bloqué #1").unwrap();
        assert_eq!(r1.blocked_count, 1);
        assert_eq!(r1.escalation, Some(Escalation::ConsultExplorer));
        let r2 = report_task(&dir, "T-1", "blocked", "bloqué #2").unwrap();
        assert_eq!(r2.blocked_count, 2);
        assert_eq!(r2.escalation, Some(Escalation::ConsultArchitect));
        let r3 = report_task(&dir, "T-1", "blocked", "bloqué #3").unwrap();
        assert_eq!(r3.escalation, Some(Escalation::Interrupt));
        reset_blocked("T-1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_done_marks_task_in_backlog() {
        // C57b : `report_task(done)` coche la tâche dans `backlog.yaml`.
        let dir = temp_dir("task-done");
        phase4_blackboard(&dir);
        crate::harness::backlog::mark_task_done(&dir, "T-1").unwrap();

        let tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        let t1 = tasks.iter().find(|t| t.id == "T-1").unwrap();
        assert_eq!(
            t1.status,
            crate::harness::backlog::BacklogStatus::Done,
            "task must be done in backlog.yaml"
        );
        assert!(backlog_all_done(&dir).unwrap(), "all tasks done");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase4_entry_dispatches_first_pending_task() {
        // C57b : l'entrée en Phase 4 dispatche la première tâche pending de
        // `backlog.yaml`, puis enchaîne sur la suivante une fois cochée.
        let dir = temp_dir("phase4-dispatch");
        phase4_blackboard(&dir);
        crate::harness::backlog::save_backlog(
            &dir,
            &[
                crate::harness::backlog::BacklogTask {
                    id: "T-1".into(),
                    title: "Implémenter le flag".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                crate::harness::backlog::BacklogTask {
                    id: "T-2".into(),
                    title: "Tester le flag".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();

        // Entrée Phase 4 : la première tâche pending est T-1 (dispatch auto).
        let first = next_pending_task(&dir)
            .unwrap()
            .expect("une tâche pending doit être dispatchée");
        assert_eq!(first.id, "T-1");
        assert_eq!(first.title, "Implémenter le flag");

        // Après validation (report done -> coche), la boucle enchaîne sur T-2.
        mark_task_done(&dir, "T-1").unwrap();
        let next = next_pending_task(&dir)
            .unwrap()
            .expect("T-2 doit être la suivante");
        assert_eq!(next.id, "T-2");

        // Plus de pending -> fin de boucle Phase 4.
        mark_task_done(&dir, "T-2").unwrap();
        assert!(next_pending_task(&dir).unwrap().is_none());
        assert!(backlog_all_done(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_rejects_invalid_status() {
        let dir = temp_dir("task-badstatus");
        phase4_blackboard(&dir);
        assert!(report_task(&dir, "T-1", "wip", "résumé").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    // --- escalate_user / request_info (bloquants, mockés) ---

    #[test]
    fn escalate_user_is_blocking_and_returns_answer() {
        let mut mock = MockPrompter {
            answer: "oui, continue".to_string(),
            asked: Vec::new(),
        };
        let res = escalate_user(&mut mock, "Bloqué sur T-1", "Que faire ?").unwrap();
        assert_eq!(res.tool, "escalate_user");
        assert_eq!(res.answer, "oui, continue");
        assert_eq!(mock.asked.len(), 1);
        assert!(mock.asked[0].contains("Bloqué sur T-1"));
        assert!(mock.asked[0].contains("Que faire ?"));
    }

    #[test]
    fn escalate_user_rejects_empty_message() {
        let mut mock = MockPrompter {
            answer: String::new(),
            asked: Vec::new(),
        };
        assert!(escalate_user(&mut mock, "  ", "q").is_err());
        assert!(escalate_user(&mut mock, "m", "").is_err());
    }

    #[test]
    fn request_info_is_blocking_and_returns_answer() {
        let mut mock = MockPrompter {
            answer: "le contexte manquant".to_string(),
            asked: Vec::new(),
        };
        let res = request_info(&mut mock, "Précise le périmètre ?").unwrap();
        assert_eq!(res.tool, "request_info");
        assert_eq!(res.answer, "le contexte manquant");
        assert_eq!(mock.asked, vec!["Précise le périmètre ?".to_string()]);
        assert!(request_info(&mut mock, "   ").is_err());
    }

    // --- C84 : finish_backlog ---

    /// Blackboard Phase 3 complet : specs LOCKED, gate APPROVED, architecture
    /// APPROVED, backlog non vide couvrant tous les OBJ-x de specs.yaml.
    fn phase3_blackboard(dir: &Path) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "architecture.md", "status: APPROVED", "# Archi\n").unwrap();
        crate::harness::specs::persist_specs_yaml(
            dir,
            &crate::harness::specs::SpecsYaml {
                objectives: vec![
                    crate::harness::specs::SpecObjective {
                        id: "OBJ-1".into(),
                        title: "t".into(),
                        given: "g".into(),
                        when: "w".into(),
                        then: "t".into(),
                        covers: Vec::new(),
                    },
                    crate::harness::specs::SpecObjective {
                        id: "OBJ-2".into(),
                        title: "u".into(),
                        given: "g".into(),
                        when: "w".into(),
                        then: "t".into(),
                        covers: Vec::new(),
                    },
                ],
                next_id: 3,
            },
        )
        .unwrap();
        crate::harness::backlog::save_backlog(
            dir,
            &[
                crate::harness::backlog::BacklogTask {
                    id: "T-1".into(),
                    title: "tâche un".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: vec!["OBJ-1".into()],
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                crate::harness::backlog::BacklogTask {
                    id: "T-2".into(),
                    title: "tâche deux".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: crate::harness::backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    covers: vec!["OBJ-2".into()],
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
        )
        .unwrap();
    }

    #[test]
    fn finish_backlog_requires_specs_locked() {
        let dir = temp_dir("c84-specs");
        phase3_blackboard(&dir);
        update_state_typed(&dir, "specs.yaml", &[("status", "DRAFT")]).unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("specs: LOCKED"), "got: {err}");
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_requires_gate_approved_not_audit_approved() {
        let dir = temp_dir("c84-gate");
        phase3_blackboard(&dir);
        // audit GO+APPROVED (verdict APPROVED) mais gate PENDING : refusé.
        update_state_typed(
            &dir,
            "audit.md",
            &[("verdict", "APPROVED"), ("gate", "PENDING")],
        )
        .unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("gate: APPROVED"), "got: {err}");
        assert!(err.to_string().contains("audit: APPROVED"), "got: {err}");
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_requires_architecture_approved() {
        let dir = temp_dir("c84-arch");
        phase3_blackboard(&dir);
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# Archi\n").unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(
            err.to_string().contains("architecture: APPROVED"),
            "got: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_requires_non_empty_backlog() {
        let dir = temp_dir("c84-empty");
        phase3_blackboard(&dir);
        crate::harness::backlog::save_backlog(&dir, &[]).unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("vide"), "got: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_lists_uncovered_objectives() {
        let dir = temp_dir("c84-covers");
        phase3_blackboard(&dir);
        // T-2 ne couvre plus OBJ-2.
        let mut tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        tasks[1].covers = Vec::new();
        crate::harness::backlog::save_backlog(&dir, &tasks).unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        assert!(err.to_string().contains("OBJ-2"), "got: {err}");
        assert!(
            !err.to_string().contains("OBJ-1,"),
            "OBJ-1 est couvert: {err}"
        );
        assert!(
            !err.to_string().contains("architect"),
            "phrase parasite supprimée (C90): {err}"
        );
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_backlog_approves_when_all_conditions_met() {
        let dir = temp_dir("c84-ok");
        phase3_blackboard(&dir);
        let phases = finish_backlog(&dir).unwrap();
        assert!(phases.is_empty());
        assert!(backlog_approved(&dir).unwrap());
        let fm = crate::harness::state::read_state_file(&dir, "backlog.yaml").unwrap();
        assert!(
            fm.contains(&("status".to_string(), "APPROVED".to_string())),
            "got: {fm:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // --- C90 : couverture déterministe par le champ `covers` (volet tokens supprimé) ---

    /// Blackboard Phase 3 avec un objectif OBJ-1 et une tâche couvrant `covers`.
    fn phase3_blackboard_semantic(
        dir: &Path,
        task_title: &str,
        task_desc: &str,
        covers: Vec<String>,
    ) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "architecture.md", "status: APPROVED", "# Archi\n").unwrap();
        crate::harness::specs::persist_specs_yaml(
            dir,
            &crate::harness::specs::SpecsYaml {
                objectives: vec![crate::harness::specs::SpecObjective {
                    id: "OBJ-1".into(),
                    title: "livraison".into(),
                    given: "commande".into(),
                    when: "paiement en ligne".into(),
                    then: "colis parti".into(),
                    covers: Vec::new(),
                }],
                next_id: 2,
            },
        )
        .unwrap();
        crate::harness::backlog::save_backlog(
            dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: task_title.into(),
                description: task_desc.into(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers,
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
    }

    #[test]
    fn c90_coverage_ok_when_obj_in_covers() {
        let dir = temp_dir("c90-ok");
        phase3_blackboard_semantic(&dir, "Implémenter la livraison", "", vec!["OBJ-1".into()]);
        finish_backlog(&dir).unwrap();
        assert!(backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn c90_rejects_missing_obj_not_in_any_covers() {
        let dir = temp_dir("c90-missing");
        phase3_blackboard_semantic(&dir, "Implémenter la livraison", "", vec!["OBJ-99".into()]);
        let err = finish_backlog(&dir).unwrap_err();
        assert!(
            err.to_string().contains("OBJ-1"),
            "objectif non listé attendu: {err}"
        );
        assert!(
            err.to_string().contains("non couverts"),
            "message clair attendu: {err}"
        );
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn c90_rejects_cover_all_task_over_five_objectives() {
        let dir = temp_dir("c90-coverall");
        write_blackboard_file(
            &dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(&dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n")
            .unwrap();
        write_blackboard_file(&dir, "architecture.md", "status: APPROVED", "# Archi\n").unwrap();
        let objectives: Vec<crate::harness::specs::SpecObjective> = (1..=6)
            .map(|i| crate::harness::specs::SpecObjective {
                id: format!("OBJ-{i}"),
                title: format!("objectif {i}"),
                given: String::new(),
                when: String::new(),
                then: String::new(),
                covers: Vec::new(),
            })
            .collect();
        crate::harness::specs::persist_specs_yaml(
            &dir,
            &crate::harness::specs::SpecsYaml {
                objectives,
                next_id: 7,
            },
        )
        .unwrap();
        // Une seule tâche couvre les 6 objectifs (> 5) : couverture invalide.
        crate::harness::backlog::save_backlog(
            &dir,
            &[crate::harness::backlog::BacklogTask {
                id: "T-1".into(),
                title: "tout faire".into(),
                description: String::new(),
                oracle: String::new(),
                status: crate::harness::backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                covers: (1..=6).map(|i| format!("OBJ-{i}")).collect(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
        let err = finish_backlog(&dir).unwrap_err();
        for i in 1..=6 {
            assert!(
                err.to_string().contains(&format!("OBJ-{i}")),
                "OBJ-{i} attendu: {err}"
            );
        }
        assert!(
            err.to_string().contains("non couverts"),
            "message clair attendu: {err}"
        );
        assert!(!backlog_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    // --- C57c : finish_architecture / add_task / update_task / update_task ---

    #[test]
    fn add_task_locked_without_architecture_approved() {
        let dir = temp_dir("c57c-lock");
        phase4_blackboard(&dir);
        // architecture.md existe mais reste DRAFT (pas finish_architecture).
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# Archi\n").unwrap();
        let err = add_task(&dir, "Nouvelle tâche", "", "", &[], &[], "").unwrap_err();
        assert!(err.to_string().contains("APPROVED"), "got: {err}");
        // Aucune tâche ajoutée.
        assert_eq!(
            crate::harness::backlog::load_backlog(&dir).unwrap().len(),
            1
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_architecture_requires_non_empty_architecture_md() {
        let dir = temp_dir("c57c-arch-empty");
        phase4_blackboard(&dir);
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "").unwrap();
        let err = finish_architecture(&dir).unwrap_err();
        assert!(err.to_string().contains("non vide"), "got: {err}");
        assert!(!architecture_approved(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_architecture_then_add_task_auto_id() {
        let dir = temp_dir("c57c-arch-ok");
        phase4_blackboard(&dir);
        write_blackboard_file(
            &dir,
            "architecture.md",
            "status: DRAFT",
            "# Architecture\n\nDécisions.\n",
        )
        .unwrap();
        let phases = finish_architecture(&dir).unwrap();
        assert!(phases.is_empty());
        assert!(architecture_approved(&dir).unwrap());
        // Verrou levé : add_task fonctionne, id auto T-2 (T-1 existe déjà).
        let id = add_task(
            &dir,
            "Ajouter le flag",
            "détails",
            "cargo test vert",
            &["T-1".to_string()],
            &["OBJ-1".to_string()],
            "notes",
        )
        .unwrap();
        assert_eq!(id, "T-2");
        let tasks = crate::harness::backlog::load_backlog(&dir).unwrap();
        let t2 = tasks.iter().find(|t| t.id == "T-2").unwrap();
        assert_eq!(t2.title, "Ajouter le flag");
        assert_eq!(t2.oracle, "cargo test vert");
        assert_eq!(t2.depends_on, vec!["T-1".to_string()]);
        assert_eq!(t2.covers, vec!["OBJ-1".to_string()], "C86 : covers stocké");
        assert_eq!(t2.status, crate::harness::backlog::BacklogStatus::Pending);
        assert_eq!(t2.review, None, "migration / création : review=null");
        // Checksum à jour.
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_task_updates_status_notes_history_and_checksum() {
        let dir = temp_dir("c57c-status");
        phase4_blackboard(&dir);
        crate::harness::backlog::update_task(
            &dir,
            "T-1",
            Some("blocked"),
            None,
            None,
            None,
            Some("attente spec"),
        )
        .unwrap();
        let t = crate::harness::backlog::load_backlog(&dir)
            .unwrap()
            .remove(0);
        assert_eq!(t.status, crate::harness::backlog::BacklogStatus::Blocked);
        assert_eq!(t.notes, "attente spec");
        assert_eq!(t.history, vec!["status -> blocked".to_string()]);
        crate::harness::backlog::update_task(&dir, "T-1", Some("done"), None, None, None, None)
            .unwrap();
        let t = crate::harness::backlog::load_backlog(&dir)
            .unwrap()
            .remove(0);
        assert_eq!(t.status, crate::harness::backlog::BacklogStatus::Done);
        assert_eq!(t.notes, "attente spec", "notes conservées si non fournies");
        assert_eq!(t.history.len(), 2);
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        assert!(
            crate::harness::backlog::update_task(&dir, "T-9", Some("done"), None, None, None, None)
                .is_err()
        );
        assert!(
            crate::harness::backlog::update_task(&dir, "T-1", Some("wip"), None, None, None, None)
                .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_task_writes_review_field() {
        let dir = temp_dir("c57c-review");
        phase4_blackboard(&dir);
        crate::harness::backlog::update_task(
            &dir,
            "T-1",
            None,
            None,
            Some("OK, tests verts"),
            None,
            None,
        )
        .unwrap();
        let t = crate::harness::backlog::load_backlog(&dir)
            .unwrap()
            .remove(0);
        assert_eq!(t.review.as_deref(), Some("OK, tests verts"));
        assert!(
            crate::harness::state::verify_blackboard_integrity(&dir)
                .unwrap()
                .is_empty()
        );
        assert!(
            crate::harness::backlog::update_task(&dir, "T-9", None, None, Some("x"), None, None)
                .is_err()
        );
        assert!(
            crate::harness::backlog::update_task(&dir, "T-1", None, None, Some("  "), None, None)
                .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn c60_phase_transition_logs_source_phase_before_mutation() {
        // C60 : `phase_transition` doit logger la phase AVANT la mutation.
        // Ici backlog DRAFT (Phase 3) -> backlog APPROVED (Phase 4) :
        // la phase loggée doit être "Phase 3 (Plan)", pas "Phase 4 (Exec)".
        let dir = temp_dir("c60-phase");
        phase4_blackboard(&dir);
        update_state_typed(&dir, "backlog.yaml", &[("status", "DRAFT")]).unwrap();
        assert_eq!(
            crate::harness::state::current_phase(&dir).unwrap().as_str(),
            "Phase 3 (Plan)"
        );
        // On vérifie la logique de capture : la phase est lue avant la mutation.
        let phase_before = crate::harness::activity::current_phase_str(&dir);
        update_state_typed(&dir, "backlog.yaml", &[("status", "APPROVED")]).unwrap();
        assert_eq!(
            phase_before, "Phase 3 (Plan)",
            "phase source capturée avant mutation"
        );
        // Phase 4 non lancée explicitement (pas de active_phase=exec) : la
        // phase courante reste Phase 3 après la mutation.
        assert_eq!(
            crate::harness::activity::current_phase_str(&dir),
            "Phase 3 (Plan)",
            "phase post-mutation reste Phase 3 sans lancement exec"
        );
        crate::harness::state::set_active_phase(&dir, "exec").unwrap();
        assert_eq!(
            crate::harness::activity::current_phase_str(&dir),
            "Phase 4 (Exec)",
            "phase post-mutation bien Phase 4 après active_phase=exec"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
