//! Phases, transitions automatiques & boucle d'exécution Phase 4
//! (backlog partie J, étapes 34-36 ; spec penpenspecs.md sections 2 et 4).
//!
//! - **Étape 34** : démarrage autonome des phases — [`start_phase_pilot`]
//!   retourne le pilote + le kickoff à injecter comme premier message
//!   utilisateur (aucun appel LLM ici : l'injection réelle dans la session RAM
//!   du pilote est câblée côté REPL).
//! - **Étape 35** : transitions automatiques déduites de l'état —
//!   [`check_auto_transitions`] applique les verrous et retourne les phases
//!   à enchaîner sans commande manuelle.
//! - **Étape 36** : boucle Phase 4 `%lead%` -> `%dev%` par tâche — parsing des
//!   tâches `T-x`, commit auto `penpen(T-x): <titre>`, coche `[x]`, protocole
//!   d'escalade BLOCKED #1/#2/#3 avec compteur **purement RAM** (décision Q7 :
//!   jamais persisté dans `plan.md`).
//!
//! Aucune fonction de ce module ne fait d'appel LLM réel.

use crate::harness::phase_kickoff;
use crate::harness_state::{
    audit_state, current_phase, read_state_file, simple_state, spec_state,
    update_state_typed, Gate, Phase, Status, Verdict, BLACKBOARD_FILES,
};
use crate::harness::{git_commit_task, project_harness_dir};

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::fs::read_to_string;
use std::path::Path;

// --- Étape 34 : démarrage autonome + kickoff ---

/// Résultat du démarrage d'une phase : pilote à lancer + kickoff à injecter
/// comme premier message utilisateur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhaseStart {
    pub phase: Phase,
    pub pilot: &'static str,
    pub kickoff: &'static str,
}

/// Démarre une phase de manière autonome (étape 34) : retourne le pilote et
/// le message de kickoff à injecter immédiatement comme premier message
/// utilisateur, sans attendre de saisie.
///
/// Ne fait aucun appel LLM. `phase` est le nom court (`"specs"`, `"audit"`,
/// `"plan"`, `"exec"`, `"review"`).
pub fn start_phase_pilot(phase: &str) -> Result<PhaseStart> {
    let (p, kickoff) = match phase {
        "specs" => (Phase::Phase1Spec, phase_kickoff("specs")),
        "audit" => (Phase::Phase2Audit, phase_kickoff("audit")),
        "plan" => (Phase::Phase3Plan, phase_kickoff("plan")),
        "exec" => (Phase::Phase4Exec, phase_kickoff("exec")),
        "review" => (Phase::Phase5Review, phase_kickoff("review")),
        other => bail!("Unknown phase command `:{other}`"),
    };
    if kickoff.is_empty() {
        bail!("Aucun kickoff défini pour la phase `:{phase}`");
    }
    // Correction C1 : création des fichiers de la phase à son entrée.
    if let Ok(dir) = project_harness_dir() {
        let files: &[&str] = match phase {
            "audit" => &["audit.md", "exploration.md"],
            "plan" => &["plan.md"],
            "exec" => &["fix.md", "test_report.md"],
            "review" => &["review.md"],
            _ => &[],
        };
        for f in files {
            let _ = crate::harness::ensure_blackboard_file(&dir, f);
        }
    }
    Ok(PhaseStart {
        phase: p,
        pilot: p.pilot(),
        kickoff,
    })
}

// --- Étape 35 : transitions automatiques ---

/// Applique les transitions automatiques déduites de l'état du
/// Blackboard (étape 35) et retourne la liste des phases à enchaîner
/// (0, 1 ou plusieurs), dans l'ordre.
///
/// Règles (spec section 4, corrections C11/C14) :
/// - `audit.md` `verdict: BLOCKED` + `gate: PENDING` -> reste Phase 2
///   (`%auditor%`) pour précisions, aucune transition ;
/// - `audit.md` `verdict: GO` + `gate: APPROVED` -> Phase 3 (`%planner%`) ;
/// - `plan.md` `status: APPROVED` + toutes les tâches `[x]` cochées -> Phase 5
///   (`%reviewer%`) **uniquement si la Phase 4 a déjà été lancée** (`fix.md`
///   ou `test_report.md` existe — créés à l'entrée de `:exec`) ; sinon on
///   reste sur la phase courante (l'utilisateur doit taper `:exec`) ;
/// - `review.md` `verdict: APPROVED` -> fin de pipeline (attente utilisateur).
///
/// Ne fait aucun appel LLM.
///
/// C37 : conservée uniquement pour les tests (plus aucun appel en production —
/// les transitions sont manuelles via `:next`).
#[allow(dead_code)]
pub fn check_auto_transitions(dir: &Path) -> Result<Vec<Phase>> {
    let mut out: Vec<Phase> = Vec::new();
    // Lecture de l'état depuis `state.yaml` (valeurs par défaut C1 pour les
    // fichiers non encore créés).
    let spec_s = spec_state(dir)?;
    let spec_status = spec_s.status.unwrap_or(Status::Draft);
    let audit_s = audit_state(dir)?;
    let audit_verdict = audit_s.verdict.unwrap_or(Verdict::Pending);
    let audit_gate = audit_s.gate.unwrap_or(Gate::Pending);
    let plan_status = simple_state(dir, "plan.md")?.status.unwrap_or(Status::Draft);
    let review_verdict = simple_state(dir, "review.md")?.verdict.unwrap_or(Verdict::Pending);

    // Fin de pipeline : review APPROVED -> attente action utilisateur.
    if review_verdict == Verdict::Approved {
        out.push(Phase::EndOfPipeline);
        return Ok(out);
    }

    // Correction C14 : audit BLOCKED + gate PENDING -> on reste explicitement
    // en Phase 2 (audit) pour précisions ; aucune transition automatique.
    if spec_status == Status::Locked
        && audit_verdict == Verdict::Blocked
        && audit_gate == Gate::Pending
        && plan_status != Status::Approved
    {
        out.push(Phase::Phase2Audit);
        return Ok(out);
    }

    // audit GO + gate APPROVED -> Phase 3.
    if spec_status == Status::Locked
        && audit_verdict == Verdict::Go
        && audit_gate == Gate::Approved
        && plan_status != Status::Approved
    {
        out.push(Phase::Phase3Plan);
        return Ok(out);
    }

    // plan APPROVED -> Phase 4 (exécution) : dès que le plan est approuvé et
    // que la Phase 4 n'a pas encore été lancée (pas de fix.md/test_report.md),
    // on pousse Phase4Exec pour que la boucle démarre automatiquement.
    // Phase 4 lancée + toutes les tâches cochées -> Phase 5.
    if spec_status == Status::Locked
        && audit_gate == Gate::Approved
        && plan_status == Status::Approved
    {
        let phase4_started = dir.join("fix.md").exists() || dir.join("test_report.md").exists();
        if phase4_started {
            let body = read_to_string(dir.join("plan.md"))?;
            if all_tasks_done(&body) {
                // Retry après review : CHANGES_REQUESTED -> retour en Phase 4
                // (sinon boucle infinie Phase5Review -> Phase5Review).
                if review_verdict == Verdict::ChangesRequested {
                    out.push(Phase::Phase4Exec);
                } else {
                    out.push(Phase::Phase5Review);
                }
                return Ok(out);
            }
        } else {
            out.push(Phase::Phase4Exec);
            return Ok(out);
        }
    }

    // Phase courante sinon (pas de transition automatique).
    out.push(current_phase(dir)?);
    Ok(out)
}

// --- Étape 36 : boucle Phase 4 (tâches, commits, escalade BLOCKED) ---

/// Une tâche `T-x` du plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanTask {
    pub id: String,
    pub title: String,
    pub done: bool,
}

/// Parse les tâches `- [ ] T-x : titre` / `- [x] T-x : titre` du corps de
/// `plan.md` (le bloc `---` est ignoré).
pub fn parse_plan_tasks(plan_body: &str) -> Vec<PlanTask> {
    let mut tasks = Vec::new();
    // Ignore le bloc d'état en tête.
    let body = if plan_body.trim_start().starts_with("---") {
        match plan_body.find("\n---") {
            Some(end) => &plan_body[end + 4..],
            None => "",
        }
    } else {
        plan_body
    };
    for line in body.lines() {
        let line = line.trim_start();
        // Accepte `- [ ] T-x` (liste) et `### [ ] T-x` (titre de section,
        // format du template architect) : on retire d'abord les `#` liminaires.
        let line = line.trim_start_matches('#').trim_start();
        // `- [ ] T-x` (liste) ou `[ ] T-x` (titre `### [ ] T-x`).
        let line = line.strip_prefix("- ").unwrap_or(line);
        let rest = match line.strip_prefix('[') {
            Some(r) => r,
            None => continue,
        };
        let (mark, rest) = match rest.split_once(']') {
            Some((m, r)) => (m, r.trim_start()),
            None => continue,
        };
        let done = match mark {
            "x" | "X" => true,
            " " => false,
            _ => continue,
        };
        // Accepte l'id en gras : `- [ ] **T-1** : ...`.
        let rest = rest.strip_prefix("**").map(|r| r.trim_start_matches('*')).unwrap_or(rest);
        let rest = rest.strip_prefix('-').map(|r| r.trim_start()).unwrap_or(rest);
        let (id, title) = match rest.split_once(':') {
            Some((id, t)) => (id.trim().trim_end_matches('*').trim().to_string(), t.trim().to_string()),
            None => match rest.split_once(' ') {
                Some((id, t)) => (id.trim().trim_end_matches('*').trim().to_string(), t.trim().to_string()),
                None => (rest.trim().trim_end_matches('*').trim().to_string(), String::new()),
            },
        };
        if id.starts_with('T') && !id.is_empty() {
            tasks.push(PlanTask { id, title, done });
        }
    }
    tasks
}

/// `true` si toutes les tâches du plan sont cochées `[x]` (au moins une
/// tâche requise).
pub fn all_tasks_done(plan_body: &str) -> bool {
    let tasks = parse_plan_tasks(plan_body);
    !tasks.is_empty() && tasks.iter().all(|t| t.done)
}

/// Prochaine tâche non cochée `[ ]`, dans l'ordre du plan.
pub fn next_pending_task(plan_body: &str) -> Option<PlanTask> {
    parse_plan_tasks(plan_body).into_iter().find(|t| !t.done)
}

/// Coche `[x]` la tâche `task_id` dans le corps de `plan.md` (écriture
/// harnais : l'état est préservé via `write_body`-like).
pub fn mark_task_done(dir: &Path, task_id: &str) -> Result<()> {
    let path = dir.join("plan.md");
    let text = read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let mut out = String::with_capacity(text.len());
    let mut replaced = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if !replaced {
            // Reconnaît `- [ ] T-x` (liste) et `### [ ] T-x` (heading,
            // mêmes préfixes `#` optionnels que `parse_plan_tasks`).
            let stripped = trimmed.trim_start_matches('#').trim_start();
            let prefix = &line[..line.len() - stripped.len()];
            let content = stripped.strip_prefix("- ").unwrap_or(stripped);
            if content.starts_with("[ ]") {
                let rest = &content[3..];
                let rest_trimmed = rest.trim_start();
                // Accepte l'id en gras : `- [ ] **T-1** : ...`.
                let rest_unbold = rest_trimmed
                    .strip_prefix("**")
                    .map(|r| r.trim_start_matches('*'))
                    .unwrap_or(rest_trimmed);
                let id = rest_unbold
                    .strip_prefix('-')
                    .map(|r| r.trim_start())
                    .unwrap_or(rest_unbold);
                let id = id.split(|c: char| c == ':' || c == ' ' || c == '*').next().unwrap_or("");
                if id == task_id {
                    let dash = if stripped.starts_with("- ") { "- " } else { "" };
                    out.push_str(&format!("{prefix}{dash}[x]{rest}"));
                    replaced = true;
                    continue;
                }
            }
        }
        out.push_str(line);
    }
    if !replaced {
        bail!("Tâche `{task_id}` non trouvée non cochée dans `plan.md`");
    }
    std::fs::write(&path, out).with_context(|| format!("Unable to write `{}`", path.display()))?;
    Ok(())
}

/// Commit automatique `penpen(T-x): <titre>` sur la branche `penpen`
/// (étape 36). Retourne `Ok(true)` si un commit a été créé, `Ok(false)` si
/// le working tree était propre (rien à committer).
pub fn commit_task_if_dirty(task: &PlanTask) -> Result<bool> {
    git_commit_task(&task.id, &task.title)
}

/// Niveau d'escalade BLOCKED d'une tâche (étape 36, décision Q7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escalation {
    /// BLOCKED #1 : consulter `%explorer%` puis relancer `%dev%`.
    ConsultExplorer,
    /// BLOCKED #2 : consulter `%architect%` puis relancer `%dev%`.
    ConsultArchitect,
    /// BLOCKED #3 : interrompre la boucle, menu utilisateur.
    Interrupt,
}

/// Action d'escalade pour un compteur BLOCKED donné (1 -> explorer,
/// 2 -> architect, >= 3 -> interruption).
pub fn escalation_action(blocked_count: u32) -> Escalation {
    match blocked_count {
        1 => Escalation::ConsultExplorer,
        2 => Escalation::ConsultArchitect,
        _ => Escalation::Interrupt,
    }
}

/// Compteur BLOCKED par tâche `T-x`, **purement RAM** (décision Q7 : jamais
/// persisté dans `plan.md`). Détruit à chaque transition de phase / `:reload`.
#[derive(Debug, Default)]
pub struct BlockedCounter {
    counts: HashMap<String, u32>,
}

impl BlockedCounter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enregistre un retour BLOCKED de `%dev%` sur `task_id` et retourne le
    /// nouveau compteur.
    pub fn record_blocked(&mut self, task_id: &str) -> u32 {
        let c = self.counts.entry(task_id.to_string()).or_insert(0);
        *c += 1;
        *c
    }

    /// Compteur actuel pour `task_id` (0 si jamais bloquée).
    pub fn count(&self, task_id: &str) -> u32 {
        *self.counts.get(task_id).unwrap_or(&0)
    }

    /// Réinitialise le compteur de `task_id` (tâche DONE).
    pub fn reset(&mut self, task_id: &str) {
        self.counts.remove(task_id);
    }

    /// Purge complète (transition de phase / `:reload`).
    pub fn clear(&mut self) {
        self.counts.clear();
    }
}

/// Vérifie qu'aucun compteur BLOCKED n'est sérialisé dans `plan.md`
/// (décision Q7) : le corps ne doit contenir aucun marqueur de blocage.
pub fn plan_has_no_blocked_marker(plan_body: &str) -> bool {
    !plan_body.contains("BLOCKED")
}

/// Lit le corps complet d'un fichier du Blackboard.
pub fn read_blackboard_file(dir: &Path, name: &str) -> Result<String> {
    if !BLACKBOARD_FILES.contains(&name) {
        bail!("Not a blackboard file: {name}");
    }
    read_to_string(dir.join(name)).with_context(|| format!("Unable to read `{name}`"))
}

/// Met à jour des clés de l'état d'un fichier du Blackboard dans `state.yaml`
/// (harnais seul). API volontaire pour tests.
#[allow(dead_code)]
pub fn set_state(dir: &Path, file: &str, updates: &[(&str, &str)]) -> Result<()> {
    update_state_typed(dir, file, updates)
}

/// Phase courante du projet courant.
/// API volontaire pour tests (le REPL passe par `current_phase`, étape 41).
#[allow(dead_code)]
pub fn project_phase() -> Result<Phase> {
    current_phase(&project_harness_dir()?)
}

/// État brut (paires clé/valeur) d'un fichier du Blackboard, lu depuis
/// `state.yaml` (projet courant). API volontaire pour tests.
#[allow(dead_code)]
pub fn project_state(file: &str) -> Result<Vec<(String, String)>> {
    read_state_file(&project_harness_dir()?, file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness_state::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-phases-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_bb(dir: &Path) {
        write_blackboard_file(&dir, "specs.md", "status: DRAFT\nbase_branch: main", "# Spec\n").unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: PENDING\ngate: PENDING", "# Audit\n").unwrap();
        write_blackboard_file(dir, "plan.md", "status: DRAFT", "# Plan\n").unwrap();
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
        // C11 : pas de fichiers Phase 4 (fix.md / test_report.md) à l'init.
    }

    #[test]
    fn auto_transitions_work_with_only_specs_md() {
        // Correction C1 : check_auto_transitions fonctionne sur un blackboard
        // frais (seul specs.md existe).
        let dir = temp_dir("c1");
        write_blackboard_file(&dir, "specs.md", "status: DRAFT\nbase_branch: main", "# Spec\n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase1Spec]);
        let _ = fs::remove_dir_all(&dir);
    }

    // --- Étape 34 ---

    #[test]
    fn start_phase_pilot_returns_pilot_and_kickoff() {
        let s = start_phase_pilot("specs").unwrap();
        assert_eq!(s.phase, Phase::Phase1Spec);
        assert_eq!(s.pilot, "%specifier%");
        assert!(s.kickoff.contains("specs.md"));
        let e = start_phase_pilot("exec").unwrap();
        assert_eq!(e.pilot, "%lead%");
        assert!(e.kickoff.contains("plan.md"));
        assert!(start_phase_pilot("nope").is_err());
    }

    // --- Étape 35 ---

    #[test]
    fn auto_transition_audit_go_gate_approved_goes_phase3() {
        let dir = temp_dir("t35a");
        init_bb(&dir);
        update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase3Plan]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_audit_blocked_gate_pending_stays_phase2() {
        // C14 : audit BLOCKED + gate PENDING -> on reste explicitement en
        // Phase 2 (audit), aucune transition.
        let dir = temp_dir("t35e");
        init_bb(&dir);
        update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "BLOCKED"), ("gate", "PENDING")]).unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase2Audit]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_audit_blocked_gate_approved_unchanged() {
        // C14 : BLOCKED + gate APPROVED -> comportement inchangé (pas de
        // transition GO, retombe sur la phase courante).
        let dir = temp_dir("t35f");
        init_bb(&dir);
        update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "BLOCKED"), ("gate", "APPROVED")]).unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        // Comportement inchangé : gate APPROVED + plan DRAFT -> Phase 3.
        assert_eq!(phases, vec![Phase::Phase3Plan]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_plan_approved_without_phase4_goes_phase4() {
        // plan APPROVED mais pas de fichiers Phase 4 (fix.md /
        // test_report.md) -> transition auto vers Phase 4 (la boucle démarre
        // automatiquement, plus besoin de `:exec` manuel).
        let dir = temp_dir("t35b");
        init_bb(&dir);
        update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "plan.md", "status: APPROVED", "- [ ] T-1 : tâche\n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase4Exec]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_all_tasks_done_goes_phase5_only_after_phase4() {
        // C11 : toutes tâches cochées -> Phase 5 UNIQUEMENT si fix.md ou
        // test_report.md existe (Phase 4 déjà lancée via `:exec`).
        let dir = temp_dir("t35c");
        init_bb(&dir);
        update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "plan.md", "status: APPROVED", "- [x] T-1 : tâche\n- [x] T-2 : autre\n").unwrap();
        // Sans fichiers Phase 4 : transition auto vers Phase 4 (toutes les
        // tâches sont cochées mais la Phase 4 n'a jamais été lancée).
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase4Exec]);
        // Avec fix.md (créé à l'entrée de `:exec`) : transition Phase 5.
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase5Review]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_all_tasks_done_review_pending_goes_phase5() {
        // review PENDING + plan APPROVED + phase4 lancée + tâches cochées -> Phase 5.
        let dir = temp_dir("t35g");
        init_bb(&dir);
        update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "plan.md", "status: APPROVED", "- [x] T-1 : tâche\n").unwrap();
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        write_blackboard_file(&dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase5Review]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_all_tasks_done_review_changes_requested_goes_phase4() {
        // review CHANGES_REQUESTED + plan APPROVED + phase4 lancée + tâches
        // cochées -> retour Phase 4 (retry), PAS Phase 5 (boucle infinie).
        let dir = temp_dir("t35h");
        init_bb(&dir);
        update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&dir, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_blackboard_file(&dir, "plan.md", "status: APPROVED", "- [x] T-1 : tâche\n").unwrap();
        write_blackboard_file(&dir, "fix.md", "status: DRAFT", "# Fix\n").unwrap();
        write_blackboard_file(&dir, "review.md", "verdict: CHANGES_REQUESTED", "# Review\n").unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::Phase4Exec]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_transition_review_approved_is_end_of_pipeline() {
        let dir = temp_dir("t35d");
        init_bb(&dir);
        update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")]).unwrap();
        let phases = check_auto_transitions(&dir).unwrap();
        assert_eq!(phases, vec![Phase::EndOfPipeline]);
        let _ = fs::remove_dir_all(&dir);
    }

    // --- Étape 36 ---

    #[test]
    fn parse_plan_tasks_reads_ids_titles_done() {
        let body = "# Plan\n\n- [ ] T-1 : Ajouter le flag\n- [x] T-2 : Corriger le bug\n- [ ] T-3: Autre\n";
        let tasks = parse_plan_tasks(body);
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].id, "T-1");
        assert_eq!(tasks[0].title, "Ajouter le flag");
        assert!(!tasks[0].done);
        assert!(tasks[1].done);
        assert_eq!(tasks[2].id, "T-3");
    }

    #[test]
    fn next_pending_and_all_done() {
        let body = "- [x] T-1 : a\n- [ ] T-2 : b\n";
        let next = next_pending_task(body).unwrap();
        assert_eq!(next.id, "T-2");
        assert!(!all_tasks_done(body));
        assert!(all_tasks_done("- [x] T-1 : a\n- [x] T-2 : b\n"));
        assert!(!all_tasks_done("- [ ] T-1 : a\n"));
        assert!(!all_tasks_done("aucune tâche"));
    }

    #[test]
    fn mark_task_done_checks_box_and_preserves_état() {
        let dir = temp_dir("t36a");
        write_blackboard_file(&dir, "plan.md", "status: APPROVED", "# Plan\n\n- [ ] T-1 : a\n- [ ] T-2 : b\n").unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        let text = read_to_string(dir.join("plan.md")).unwrap();
        assert!(text.contains("- [x] T-1 : a"));
        assert!(text.contains("- [ ] T-2 : b"));
        assert!(!text.contains("---"), "plan.md reste du Markdown pur: {text}");
        assert!(crate::harness_state::read_state_file(&dir, "plan.md").unwrap().contains(&("status".to_string(), "APPROVED".to_string())));
        assert!(mark_task_done(&dir, "T-9").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_task_done_handles_heading_tasks() {
        let dir = temp_dir("t36b");
        write_blackboard_file(&dir, "plan.md", "status: APPROVED", "# Plan\n\n### [ ] T-1 : a\n### [ ] T-2 : b\n").unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        let text = read_to_string(dir.join("plan.md")).unwrap();
        assert!(text.contains("### [x] T-1 : a"), "{text}");
        assert!(text.contains("### [ ] T-2 : b"), "{text}");
        assert!(!all_tasks_done(&text));
        mark_task_done(&dir, "T-2").unwrap();
        let text = read_to_string(dir.join("plan.md")).unwrap();
        assert!(text.contains("### [x] T-2 : b"), "{text}");
        assert!(all_tasks_done(&text));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_task_done_handles_bold_task_id() {
        // Régression : format réel `- [ ] **T-1** : ...` (id en gras).
        let dir = temp_dir("t36c");
        write_blackboard_file(
            &dir,
            "plan.md",
            "status: APPROVED",
            "# Plan\n\n- [ ] **T-1** : tâche en gras\n- [ ] **T-2** : autre\n",
        )
        .unwrap();
        mark_task_done(&dir, "T-1").unwrap();
        let text = read_to_string(dir.join("plan.md")).unwrap();
        assert!(text.contains("- [x] **T-1** : tâche en gras"), "{text}");
        assert!(text.contains("- [ ] **T-2** : autre"), "{text}");
        assert!(!all_tasks_done(&text));
        // parse_plan_tasks reconnaît aussi l'id en gras.
        let tasks = parse_plan_tasks(&text);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].id, "T-1");
        assert!(tasks[0].done);
        assert_eq!(tasks[1].id, "T-2");
        assert!(!tasks[1].done);
        mark_task_done(&dir, "T-2").unwrap();
        let text = read_to_string(dir.join("plan.md")).unwrap();
        assert!(all_tasks_done(&text));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn escalation_action_bounded() {
        assert_eq!(escalation_action(1), Escalation::ConsultExplorer);
        assert_eq!(escalation_action(2), Escalation::ConsultArchitect);
        assert_eq!(escalation_action(3), Escalation::Interrupt);
        assert_eq!(escalation_action(99), Escalation::Interrupt);
    }

    #[test]
    fn blocked_counter_is_ram_only_and_resettable() {
        let mut c = BlockedCounter::new();
        assert_eq!(c.count("T-1"), 0);
        assert_eq!(c.record_blocked("T-1"), 1);
        assert_eq!(c.record_blocked("T-1"), 2);
        assert_eq!(c.record_blocked("T-1"), 3);
        assert_eq!(c.count("T-1"), 3);
        c.reset("T-1");
        assert_eq!(c.count("T-1"), 0);
        c.record_blocked("T-2");
        c.clear();
        assert_eq!(c.count("T-2"), 0);
        // Q7 : aucun marqueur BLOCKED dans plan.md.
        assert!(plan_has_no_blocked_marker("- [ ] T-1 : a\n"));
    }
}
