//! Outils de contrôle du harnais DEV (backlog partie M, étape 53) : les 7
//! outils machine-readable exposés aux pilotes (`%auditor%`, `%planner%`,
//! `%lead%`, `%reviewer%`) pour piloter les transitions de phase.
//!
//! - `finish_audit(verdict)` / `finish_review(verdict)` : écrivent le verdict
//!   dans le bloc d'état via `update_state_typed` (vocabulaire fermé
//!   `GO|BLOCKED` pour audit, `APPROVED|CHANGES_REQUESTED` pour review, Q8)
//!   — correction C37 : plus aucune transition automatique ;
//! - `finish_plan()` : exige `specs.md` LOCKED (Q3, erreur sinon) puis passe
//!   `plan.md` à APPROVED ;
//! - `finish_execution()` : erreur si des tâches `[ ]` restent dans `plan.md`
//!   (Q2) ;
//! - `report_task(task_id, status)` : valide `^T-\d+$` ; sur `done` →
//!   `mark_task_done` + `commit_task_if_dirty` (commit `penpen(T-x): …`
//!   UNIQUEMENT si working tree dirty, Q4) + reset du compteur BLOCKED ;
//!   sur `blocked` → `record_blocked` (compteur `BlockedCounter` global RAM,
//!   Q4/Q7) + `escalation_action` ;
//! - `escalate_user` / `request_info` **bloquants** (Q1) : le tool call
//!   attend la réponse de l'utilisateur injectée comme résultat ; l'interface
//!   [`UserPrompter`] permet un mock testable sans REPL réel.
//!
//! Le dispatch effectif dans `eval_tool_calls` est l'étape 54.
//! Aucune fonction de ce module ne fait d'appel LLM réel.
#![allow(dead_code)]

use crate::harness_state::{
    spec_state, update_state_typed, Phase, Status,
};
use crate::harness_phases::{
    all_tasks_done, commit_task_if_dirty, escalation_action,
    mark_task_done, parse_plan_tasks, Escalation,
};
use crate::harness_routing::{record_blocked, reset_blocked};

use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::fs::read_to_string;
use std::path::Path;

/// Noms des 7 outils de contrôle natifs du harnais (étape 53).
pub const CONTROL_TOOLS: [&str; 7] = [
    "finish_audit",
    "finish_plan",
    "finish_execution",
    "finish_review",
    "report_task",
    "escalate_user",
    "request_info",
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
    match tool {
        "finish_audit" => {
            let verdict = arguments
                .get("verdict")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing required parameter `verdict` for finish_audit"))?;
            let transitions = finish_audit(dir, verdict)?;
            Ok(json!({"tool": tool, "verdict": verdict, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}))
        }
        "finish_review" => {
            let verdict = arguments
                .get("verdict")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing required parameter `verdict` for finish_review"))?;
            let transitions = finish_review(dir, verdict)?;
            Ok(json!({"tool": tool, "verdict": verdict, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}))
        }
        "finish_plan" => {
            let transitions = finish_plan(dir)?;
            Ok(json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}))
        }
        "finish_execution" => {
            let transitions = finish_execution(dir)?;
            Ok(json!({"tool": tool, "transitions": transitions.iter().map(|p| p.as_str()).collect::<Vec<_>>()}))
        }
        "report_task" => {
            let task_id = arguments
                .get("task_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing required parameter `task_id` for report_task"))?;
            let status = arguments
                .get("status")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing required parameter `status` for report_task"))?;
            let report = report_task(dir, task_id, status)?;
            Ok(json!({
                "tool": tool,
                "task_id": report.task_id,
                "status": match report.status { TaskStatus::Done => "done", TaskStatus::Blocked => "blocked" },
                "committed": report.committed,
                "blocked_count": report.blocked_count,
                "escalation": report.escalation.map(|e| format!("{e:?}")),
            }))
        }
        "escalate_user" => {
            let message = arguments
                .get("message")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing required parameter `message` for escalate_user"))?;
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing required parameter `question` for escalate_user"))?;
            let result = escalate_user(prompter, message, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
        }
        "request_info" => {
            let question = arguments
                .get("question")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Missing required parameter `question` for request_info"))?;
            let result = request_info(prompter, question)?;
            Ok(json!({"tool": tool, "message": result.message, "answer": result.answer}))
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

// --- finish_plan ---

/// `finish_plan()` : exige `specs.md` LOCKED (Q3, erreur sinon) puis passe
/// `plan.md` à `status: APPROVED` et retourne les transitions automatiques.
/// Correction C12 : exige un corps de plan non-template (au moins une tâche
/// `T-x`) — le planner doit avoir appelé `write_plan` avec le plan complet
/// avant `finish_plan`.
pub fn finish_plan(dir: &Path) -> Result<Vec<Phase>> {
    let spec = spec_state(dir)?;
    let spec_status = spec.status.unwrap_or(Status::Draft);
    if spec_status != Status::Locked {
        bail!(
            "`finish_plan` exige `specs.md` LOCKED (status courant : {})",
            spec_status.as_str()
        );
    }
    let plan_text = read_to_string(dir.join("plan.md"))
        .with_context(|| format!("Unable to read `{}`", dir.join("plan.md").display()))?;
    let tasks = parse_plan_tasks(&plan_text);
    // Un plan réel contient au moins une tâche `T-<num>` (ex. `T-1`) ; le
    // template ne contient que le placeholder `T-x` (non numérique).
    if !tasks.iter().any(|t| is_valid_task_id(&t.id)) {
        bail!(
            "`finish_plan` refusé : le corps de `plan.md` est vide ou encore template — appelez `write_plan` avec le plan complet (tâches `T-x`) avant `finish_plan`"
        );
    }
    update_state_typed(dir, "plan.md", &[("status", "APPROVED")])?;
    // Correction C37 : plus de transition automatique.
    Ok(Vec::new())
}

// --- finish_execution ---

/// `finish_execution()` : erreur si des tâches `[ ]` restent dans `plan.md`
/// (Q2), sinon retourne la transition Phase 5 déduite de l'état.
pub fn finish_execution(dir: &Path) -> Result<Vec<Phase>> {
    let plan_text = read_to_string(dir.join("plan.md"))
        .with_context(|| format!("Unable to read `{}`", dir.join("plan.md").display()))?;
    if !all_tasks_done(&plan_text) {
        let tasks = parse_plan_tasks(&plan_text);
        let pending: Vec<&str> = tasks
            .iter()
            .filter(|t| !t.done)
            .map(|t| t.id.as_str())
            .collect();
        bail!(
            "`finish_execution` refusé : tâches non cochées restantes dans `plan.md` : {}",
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
    /// `true` si un commit `penpen(T-x): …` a été créé (working tree dirty).
    pub committed: bool,
    /// Compteur BLOCKED courant (status `blocked` uniquement).
    pub blocked_count: u32,
    /// Action d'escalade déduite du compteur (status `blocked` uniquement).
    pub escalation: Option<Escalation>,
}

/// `report_task(task_id, status)` : valide `^T-\d+$` puis :
/// - `done` → `mark_task_done` + `commit_task_if_dirty` (commit UNIQUEMENT
///   si working tree dirty, Q4) + reset du compteur BLOCKED ;
/// - `blocked` → `record_blocked` (compteur global RAM, Q4/Q7) +
///   `escalation_action`.
pub fn report_task(dir: &Path, task_id: &str, status: &str) -> Result<TaskReport> {
    if !is_valid_task_id(task_id) {
        bail!("Invalid task_id `{task_id}` (expected `^T-\\d+$`, ex. T-1)");
    }
    let status = TaskStatus::parse(status)?;
    match status {
        TaskStatus::Done => {
            mark_task_done(dir, task_id)?;
            let plan_text = read_to_string(dir.join("plan.md"))?;
            let task = parse_plan_tasks(&plan_text)
                .into_iter()
                .find(|t| t.id == task_id)
                .ok_or_else(|| anyhow::anyhow!("Tâche `{task_id}` introuvable dans `plan.md`"))?;
            let committed = commit_task_if_dirty(&task)?;
            reset_blocked(task_id);
            Ok(TaskReport {
                task_id: task_id.to_string(),
                status,
                committed,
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
    use super::*;
    use crate::harness_phases::{all_tasks_done, next_pending_task};
    use crate::harness_state::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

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
    /// plan APPROVED, review PENDING) avec une tâche T-1 non cochée.
    fn phase4_blackboard(dir: &Path) {
        write_blackboard_file(dir, "specs.md", "status: LOCKED\nbase_branch: main", "# Spec\n").unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        fs::write(dir.join("plan.md"), "- [ ] T-1 : tâche un\n").unwrap();
        update_state_typed(dir, "plan.md", &[("status", "APPROVED")]).unwrap();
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
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git must be runnable");
        assert!(out.status.success(), "git {args:?} failed");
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
        update_state_typed(&dir, "audit.md", &[("verdict", "PENDING"), ("gate", "PENDING")]).unwrap();
        let phases = finish_audit(&dir, "GO").unwrap();
        let fm = crate::harness_state::read_state_file(&dir, "audit.md").unwrap();
        assert!(fm.contains(&("verdict".to_string(), "GO".to_string())), "state.yaml must contain GO: {fm:?}");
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
        let fm = crate::harness_state::read_state_file(&dir, "audit.md").unwrap();
        assert!(fm.contains(&("verdict".to_string(), "GO".to_string())), "verdict must be unchanged: {fm:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_review_writes_verdict_and_transitions() {
        let dir = temp_dir("review-ok");
        phase4_blackboard(&dir);
        let phases = finish_review(&dir, "APPROVED").unwrap();
        let fm = crate::harness_state::read_state_file(&dir, "review.md").unwrap();
        assert!(fm.contains(&("verdict".to_string(), "APPROVED".to_string())), "got: {fm:?}");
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
        assert!(err.to_string().contains("APPROVED | CHANGES_REQUESTED"), "got: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    // --- finish_plan ---

    #[test]
    fn finish_plan_requires_specs_locked() {
        let dir = temp_dir("plan-nolock");
        phase4_blackboard(&dir);
        update_state_typed(&dir, "specs.md", &[("status", "DRAFT")]).unwrap();
        let err = finish_plan(&dir).unwrap_err();
        assert!(err.to_string().contains("LOCKED"), "got: {err}");
        // plan.md inchangé.
        let fm = crate::harness_state::read_state_file(&dir, "plan.md").unwrap();
        assert!(fm.contains(&("status".to_string(), "APPROVED".to_string())), "plan must be unchanged: {fm:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_plan_approves_plan_when_specs_locked() {
        let dir = temp_dir("plan-ok");
        phase4_blackboard(&dir);
        update_state_typed(&dir, "plan.md", &[("status", "DRAFT")]).unwrap();
        let phases = finish_plan(&dir).unwrap();
        let fm = crate::harness_state::read_state_file(&dir, "plan.md").unwrap();
        assert!(fm.contains(&("status".to_string(), "APPROVED".to_string())), "got: {fm:?}");
        // C37 : plus de transition automatique retournée.
        assert!(phases.is_empty(), "got: {phases:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_plan_keeps_body_written_by_write_plan() {
        // C12 : après `write_plan` (corps complet) puis `finish_plan`,
        // plan.md contient bien le corps passé (pas le template).
        let dir = temp_dir("plan-body");
        phase4_blackboard(&dir);
        update_state_typed(&dir, "plan.md", &[("status", "DRAFT")]).unwrap();
        let body = "# Plan\n\n- [ ] T-1 : implémenter la feature\n- [ ] T-2 : tester\n";
        crate::harness_state::write_body(&dir, "plan.md", body).unwrap();
        let phases = finish_plan(&dir).unwrap();
        let text = fs::read_to_string(dir.join("plan.md")).unwrap();
        let fm = crate::harness_state::read_state_file(&dir, "plan.md").unwrap();
        assert!(fm.contains(&("status".to_string(), "APPROVED".to_string())), "got: {fm:?}");
        assert!(text.contains("- [ ] T-1 : implémenter la feature"), "corps perdu: {text}");
        assert!(text.contains("- [ ] T-2 : tester"), "corps perdu: {text}");
        assert!(!text.contains("[Titre]"), "template encore présent: {text}");
        assert!(phases.is_empty(), "C37: got: {phases:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_plan_accepts_real_plan_with_heading_tasks() {
        // Bug utilisateur : un plan réel complet (tâches `### [ ] T-x` sous
        // une section, comme le template architect) était refusé car
        // `parse_plan_tasks` ne reconnaissait que `- [ ]` en début de ligne.
        let dir = temp_dir("plan-heading");
        phase4_blackboard(&dir);
        update_state_typed(&dir, "plan.md", &[("status", "DRAFT")]).unwrap();
        let body = "# Plan d'implémentation : Feature X\n\n## 3. Backlog\n\n### [ ] T-1 : Implémenter le flag\n\n- **Objectif** : ajouter le flag\n\n### [ ] T-2 : Tester le flag\n";
        crate::harness_state::write_body(&dir, "plan.md", body).unwrap();
        let phases = finish_plan(&dir).unwrap();
        let fm = crate::harness_state::read_state_file(&dir, "plan.md").unwrap();
        assert!(fm.contains(&("status".to_string(), "APPROVED".to_string())), "got: {fm:?}");
        assert!(phases.is_empty(), "C37: got: {phases:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finish_plan_rejects_template_body() {
        // C12 : un plan.md encore template (aucune tâche T-x) est refusé.
        let dir = temp_dir("plan-template");
        phase4_blackboard(&dir);
        update_state_typed(&dir, "plan.md", &[("status", "DRAFT")]).unwrap();
        fs::write(
            dir.join("plan.md"),
            "# Plan d'Implémentation : [Titre]\n\n### [ ] T-x : [Titre impératif court]\n",
        )
        .unwrap();
        let err = finish_plan(&dir).unwrap_err();
        assert!(err.to_string().contains("write_plan"), "got: {err}");
        // plan.md inchangé (pas APPROVED).
        let fm = crate::harness_state::read_state_file(&dir, "plan.md").unwrap();
        assert!(fm.contains(&("status".to_string(), "DRAFT".to_string())), "plan must be unchanged: {fm:?}");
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
        fs::write(dir.join("plan.md"), "- [x] T-1 : tâche un\n").unwrap();
        update_state_typed(&dir, "plan.md", &[("status", "APPROVED")]).unwrap();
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
            assert!(report_task(&dir, bad, "done").is_err(), "id {bad} must be rejected");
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

        let report = with_cwd(&repo, || report_task(&dir, "T-1", "done").unwrap());
        assert_eq!(report.status, TaskStatus::Done);
        assert!(!report.committed, "clean tree must not produce a commit");
        // Tâche cochée + compteur reset.
        let text = fs::read_to_string(dir.join("plan.md")).unwrap();
        assert!(text.contains("- [x] T-1"), "task must be checked: {text}");
        assert_eq!(crate::harness_routing::blocked_count("T-1"), 0);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn report_task_blocked_records_counter_and_escalation() {
        let dir = temp_dir("task-blocked");
        phase4_blackboard(&dir);
        reset_blocked("T-1");
        let r1 = report_task(&dir, "T-1", "blocked").unwrap();
        assert_eq!(r1.blocked_count, 1);
        assert_eq!(r1.escalation, Some(Escalation::ConsultExplorer));
        let r2 = report_task(&dir, "T-1", "blocked").unwrap();
        assert_eq!(r2.blocked_count, 2);
        assert_eq!(r2.escalation, Some(Escalation::ConsultArchitect));
        let r3 = report_task(&dir, "T-1", "blocked").unwrap();
        assert_eq!(r3.escalation, Some(Escalation::Interrupt));
        reset_blocked("T-1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_done_accepts_heading_tasks_then_marks_done() {
        // Bug utilisateur : plan réel au format `### [ ] T-x` (template
        // architect). `report_task(done)` doit accepter la tâche présente et
        // non cochée, puis `mark_task_done` (validation lead) la coche.
        let dir = temp_dir("task-heading");
        phase4_blackboard(&dir);
        let body = "# Plan d'implémentation : Feature X\n\n## 3. Backlog\n\n### [ ] T-1 : Implémenter le flag\n\n- **Objectif** : ajouter le flag\n\n### [ ] T-2 : Tester le flag\n";
        crate::harness_state::write_body(&dir, "plan.md", body).unwrap();
        update_state_typed(&dir, "plan.md", &[("status", "APPROVED")]).unwrap();

        // 1. Le report `done` est accepté (tâche présente, non cochée).
        let report = report_task(&dir, "T-1", "done").unwrap();
        assert_eq!(report.status, TaskStatus::Done);
        assert_eq!(report.task_id, "T-1");

        // 2. La tâche est cochée après le report (validation lead implicite).
        let text = fs::read_to_string(dir.join("plan.md")).unwrap();
        assert!(text.contains("### [x] T-1 : Implémenter le flag"), "task must be checked: {text}");
        assert!(text.contains("### [ ] T-2 : Tester le flag"), "other tasks untouched: {text}");
        assert!(!all_tasks_done(&text));

        // 3. mark_task_done reste idempotent-erreur sur tâche déjà cochée,
        //    et fonctionne sur la tâche suivante.
        mark_task_done(&dir, "T-2").unwrap();
        let text = fs::read_to_string(dir.join("plan.md")).unwrap();
        assert!(all_tasks_done(&text), "all tasks done: {text}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase4_entry_dispatches_first_pending_task() {
        // Bug 1 : l'entrée en Phase 4 (via `:exec` ou transition auto après
        // `finish_plan` APPROVED) doit déclencher le dispatch de la première
        // tâche pending — testé via la logique de boucle :
        // `next_pending_task` retourne bien la première tâche `[ ]` d'un plan
        // réel au format `### [ ] T-x`, et elle est retirée du pending une
        // fois cochée (mark_task_done), ce qui enchaîne sur la suivante.
        let dir = temp_dir("phase4-dispatch");
        phase4_blackboard(&dir);
        let body = "# Plan\n\n## 3. Backlog\n\n### [ ] T-1 : Implémenter le flag\n\n### [ ] T-2 : Tester le flag\n";
        crate::harness_state::write_body(&dir, "plan.md", body).unwrap();
        update_state_typed(&dir, "plan.md", &[("status", "APPROVED")]).unwrap();

        // Entrée Phase 4 : la première tâche pending est T-1 (dispatch auto).
        let plan = fs::read_to_string(dir.join("plan.md")).unwrap();
        let first = next_pending_task(&plan).expect("une tâche pending doit être dispatchée");
        assert_eq!(first.id, "T-1");
        assert_eq!(first.title, "Implémenter le flag");

        // Après validation (report done -> coche), la boucle enchaîne sur T-2.
        mark_task_done(&dir, "T-1").unwrap();
        let plan = fs::read_to_string(dir.join("plan.md")).unwrap();
        let next = next_pending_task(&plan).expect("T-2 doit être la suivante");
        assert_eq!(next.id, "T-2");

        // Plus de pending -> fin de boucle Phase 4.
        mark_task_done(&dir, "T-2").unwrap();
        let plan = fs::read_to_string(dir.join("plan.md")).unwrap();
        assert!(next_pending_task(&plan).is_none());
        assert!(all_tasks_done(&plan));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn report_task_rejects_invalid_status() {
        let dir = temp_dir("task-badstatus");
        phase4_blackboard(&dir);
        assert!(report_task(&dir, "T-1", "wip").is_err());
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
}
