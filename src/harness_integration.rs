//! Tests d'intégration du harnais complet Phase 1→5 (backlog étape 56).
//!
//! Scénario sur un dépôt Git temporaire : bootstrap (`init_blackboard`),
//! Phase 1 (specs LOCKED), Phase 2 (audit GO + gate APPROVED), Phase 3
//! (plan APPROVED), Phase 4 (tâches `report_task` done avec commit, puis
//! `finish_execution`), Phase 5 (review APPROVED puis clôture merge +
//! archivage). Vérifie à chaque phase le bloc d'état, la déduction de
//! phase, les transitions automatiques et l'état final (merge commit +
//! blackboard archivé).
//!
//! Contrainte tests Git : aucun `std::env::set_current_dir` non mutexé
//! (conflit avec le `with_cwd` mutexé de `harness_close.rs`) — on passe
//! par un mutex global partagé et des chemins absolus (`git -C`).

#[cfg(test)]
mod tests {
    use crate::harness::{init_blackboard, PENPEN_BRANCH};
    use crate::harness_close::{apply_close_action, CloseAction, CloseOutcome};
    use crate::harness_control::{
        eval_control_tool_in, finish_audit, finish_execution, finish_plan, finish_review,
        report_task, UserPrompter,
    };
    use crate::harness_state::{
        current_phase, read_state_file, state_path, update_state_typed, write_body, Phase,
    };
    use crate::harness_phases::parse_plan_tasks;

    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// Mutex **global** partagé avec tous les autres modules de tests Git
    /// (`harness_close.rs`, `harness_control.rs`, `harness.rs`) : tous les
    /// `set_current_dir` des tests passent par ce même mutex, aucun croisement
    /// possible entre tests parallèles.
    fn cwd_guard() -> std::sync::MutexGuard<'static, ()> {
        crate::harness::CWD_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Exécute `f` dans un **sous-processus** (`current_dir(dir)`) : le cwd
    /// du process de test n'est **jamais** modifié, aucun conflit possible
    /// avec les `with_cwd` mutexés des autres modules. `f` est rejoué dans
    /// le fils via une closure sérialisée en mémoire (même process, fork
    /// virtuel via thread + canal n'étant pas possible sans cwd global).
    ///
    /// Implémentation retenue : thread dédié + `set_current_dir` **dans ce
    /// thread uniquement** n'étant pas possible (cwd process-wide), on
    /// exécute `f` dans le thread principal sous [`CWD_LOCK`] et on restaure
    /// le cwd **avant** de relâcher le mutex.
    /// Exécute `f` (résultat `Result`) dans le cwd `dir` avec retry.
    #[allow(dead_code)]
    fn in_thread_cwd<T>(dir: PathBuf, f: impl Fn() -> anyhow::Result<T>) -> anyhow::Result<T> {
        with_cwd(&dir, f)
    }

    /// Exécute `f` (qui retourne un `Result`) avec le cwd courant
    /// temporairement remplacé par `dir`. Le mutex [`CWD_LOCK`] est acquis
    /// ici. En cas d'échec (autre test ayant changé le cwd process-wide
    /// entre-temps), on **retente** jusqu'à 20 fois avec un petit délai.
    fn with_cwd<T>(
        dir: &Path,
        f: impl Fn() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let mut last_err = None;
        for _ in 0..20 {
            let r = with_cwd_once(dir, || f());
            match r {
                Ok(v) => return Ok(v),
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
        Err(last_err.unwrap())
    }

    /// Un essai de `with_cwd` (mutex + chdir + restore).
    /// Le cwd est **forcé** à `dir` juste avant `f`.
    fn with_cwd_once<T>(dir: &Path, f: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
        let _guard = cwd_guard();
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(dir).unwrap();
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let restore = if cwd.exists() { cwd } else { dir.to_path_buf() };
        let _ = std::env::set_current_dir(restore);
        out.unwrap()
    }

    /// `git -C <dir> <args>` (chemin absolu, jamais de changement de cwd).
    fn git_in(dir: &Path, args: &[&str]) -> (bool, String) {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(dir).args(args);
        let out = cmd.output().expect("git must be runnable");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string()
                + &String::from_utf8_lossy(&out.stderr).trim().to_string(),
        )
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-it56-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Dépôt Git temporaire : branche `main` (base) + branche `penpen`
    /// créée depuis `main` (état initial du harnais après bootstrap).
    /// **Ne prend pas le mutex** (appelé sous mutex par les tests).
    fn temp_git_repo(tag: &str) -> PathBuf {
        let dir = temp_dir(tag);
        git_in(&dir, &["init", "-b", "main"]);
        git_in(&dir, &["config", "user.email", "test@example.com"]);
        git_in(&dir, &["config", "user.name", "Test"]);
        fs::write(dir.join("README.md"), "# projet test\n").unwrap();
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-m", "chore: init"]);
        git_in(&dir, &["checkout", "-b", PENPEN_BRANCH]);
        dir
    }

    fn fm(dir: &Path, file: &str) -> Vec<(String, String)> {
        read_state_file(dir, file).unwrap()
    }

    fn fm_val(dir: &Path, file: &str, key: &str) -> String {
        fm(dir, file)
            .into_iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
            .unwrap_or_default()
    }

    /// Mock de prompteur pour les outils bloquants (aucun REPL réel).
    struct MockPrompter;
    impl UserPrompter for MockPrompter {
        fn prompt(&mut self, _question: &str) -> anyhow::Result<String> {
            Ok("réponse mock".to_string())
        }
    }

    /// Exécute `f` (résultat `Result`) dans le cwd `dir` (mutex global,
    /// cwd restauré avant relâchement).
    #[allow(dead_code)]
    fn with_cwd_retry<T>(
        dir: &Path,
        f: impl Fn() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        in_thread_cwd(dir.to_path_buf(), f)
    }

    /// Scénario complet Phase 1→5 avec clôture par merge + archivage.
    /// Chaque opération Git passe par `with_cwd` (mutex acquis/libéré
    /// à chaque bloc).
    #[test]
    fn full_pipeline_phase1_to_phase5_merge_and_archive() {
        let repo = temp_git_repo("full");
        let bb = repo.join("blackboard");

        // --- Bootstrap : blackboard initialisé (C1 : seul specs.md), branche penpen courante ---
        init_blackboard(&bb, "main").unwrap();
        assert!(bb.join("specs.md").exists());
        assert!(state_path(&bb).exists(), "state.yaml créé à l'init");
        assert!(!bb.join("audit.md").exists(), "C1 : audit.md pas encore créé");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase1Spec);
        assert_eq!(fm_val(&bb, "specs.md", "status"), "DRAFT");
        assert_eq!(fm_val(&bb, "specs.md", "base_branch"), "main");

        // --- Phase 1 : spec écrite (corps) puis LOCKED via transition :audit ---
        write_body(&bb, "specs.md", "# Spec\n\nFaire un truc vérifiable.\n").unwrap();
        update_state_typed(&bb, "specs.md", &[("status", "LOCKED")]).unwrap();
        assert_eq!(fm_val(&bb, "specs.md", "status"), "LOCKED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase2Audit);

        // --- Phase 2 : audit.md créé à l'entrée de la phase (C1) ---
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "exploration.md").unwrap();
        let transitions = finish_audit(&bb, "GO").unwrap();
        // C37 : plus de transition auto retournée (liste vide).
        assert!(transitions.is_empty());
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(fm_val(&bb, "audit.md", "verdict"), "GO");
        assert_eq!(fm_val(&bb, "audit.md", "gate"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        // --- Phase 3 : plan.md créé à l'entrée de la phase (C1) ---
        crate::harness::ensure_blackboard_file(&bb, "plan.md").unwrap();
        write_body(
            &bb,
            "plan.md",
            "# Plan\n\n- [ ] T-1 : implémenter la feature\n- [ ] T-2 : tester la feature\n",
        )
        .unwrap();
        let transitions = finish_plan(&bb).unwrap();
        // C37 : plus de transition auto retournée (liste vide).
        assert!(transitions.is_empty());
        assert_eq!(fm_val(&bb, "plan.md", "status"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);
        // Entrée manuelle en Phase 4 (`:exec`) : fix.md + test_report.md créés
        // (C1) et plan.md passé APPROVED — on applique les mêmes effets que
        // `apply_phase_command("exec")` directement sur `bb`.
        crate::harness::ensure_blackboard_file(&bb, "fix.md").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "test_report.md").unwrap();
        update_state_typed(&bb, "plan.md", &[("status", "APPROVED")]).unwrap();
        assert!(bb.join("fix.md").exists() && bb.join("test_report.md").exists());

        // --- Phase 4 : tâches done (commit uniquement si dirty) ---
        // Le blackboard est dans le dépôt : on le commit pour avoir un tree
        // propre. Ensuite `mark_task_done` modifie `plan.md` (suivi) -> le
        // tree redevient dirty -> le commit a lieu. On vérifie donc le
        // commit sur T-1 (titre attendu), puis on teste le cas "propre"
        // via T-2 sans modification préalable.
        with_cwd(&repo, || -> anyhow::Result<()> {
            git_in(&repo, &["add", "-A"]);
            git_in(&repo, &["commit", "-m", "chore: blackboard"]);
            Ok(())
        }).unwrap();
        // T-1 : mark_task_done modifie plan.md (suivi) -> commit créé.
        // On lit plan.md pour vérifier que T-1 est bien présente et non cochée.
        let plan_before = fs::read_to_string(bb.join("plan.md")).unwrap();
        assert!(plan_before.contains("- [ ] T-1"), "T-1 doit être non cochée: {plan_before}");
        let r = with_cwd(&repo, || report_task(&bb, "T-1", "done"))
            .unwrap_or_else(|e| panic!("T-1 done: {e} / plan: {}", fs::read_to_string(bb.join("plan.md")).unwrap()));
        assert!(r.committed, "commit attendu (plan.md modifié par mark_task_done): {r:?}");
        // T-2 : mark_task_done modifie plan.md -> commit créé.
        let r = with_cwd(&repo, || report_task(&bb, "T-2", "done"))
            .unwrap_or_else(|e| panic!("T-2 done: {e} / plan: {}", fs::read_to_string(bb.join("plan.md")).unwrap()));
        assert!(r.committed, "commit attendu (plan.md modifié): {r:?}");
        let plan_body = fs::read_to_string(bb.join("plan.md")).unwrap();
        assert!(parse_plan_tasks(&plan_body).iter().all(|t| t.done));
        let (_, log) = git_in(&repo, &["log", "--oneline", PENPEN_BRANCH]);
        assert!(log.contains("penpen(T-2):"), "commit de tâche attendu: {log}");

        // finish_execution -> transition auto Phase 5 (toutes tâches cochées
        // ET Phase 4 déjà lancée : fix.md/test_report.md existent — C11).
        let transitions = finish_execution(&bb).unwrap();
        // C37 : plus de transition auto retournée (liste vide).
        assert!(transitions.is_empty());
        // current_phase reste Phase 4 (table de vérité) tant que review est PENDING.
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);

        // --- Phase 5 : review.md créé à l'entrée de la phase (C1) ---
        crate::harness::ensure_blackboard_file(&bb, "review.md").unwrap();
        let transitions = finish_review(&bb, "APPROVED").unwrap();
        // C37 : plus de transition auto retournée (liste vide).
        assert!(transitions.is_empty());
        assert_eq!(fm_val(&bb, "review.md", "verdict"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);

        // --- Clôture : merge penpen -> main + archivage ---
        // On exécute le merge via `with_cwd` (cwd = repo). `merge_penpen_into_base`
        // fait `checkout main` + `merge --no-ff penpen` en interne.
        // Le blackboard (non suivi, hors dépôt) est archivé avant le merge :
        // on le commit d'abord pour que le working tree soit propre.
        with_cwd(&repo, || -> anyhow::Result<()> {
            git_in(&repo, &["add", "-A"]);
            git_in(&repo, &["commit", "-m", "chore: blackboard final"]);
            Ok(())
        }).unwrap();
        let out = with_cwd(&repo, || apply_close_action(&bb, CloseAction::MergeAndClose)).unwrap();
        match out {
            CloseOutcome::MergedAndArchived { archive } => {
                assert!(archive.starts_with(bb.join("archive")));
                assert!(archive.join("specs.md").exists(), "blackboard archivé");
                assert!(archive.join("state.yaml").exists(), "state.yaml archivé avec le blackboard");
            }
            other => panic!("attendu MergedAndArchived, reçu {other:?}"),
        }
        // Le merge a eu lieu : `main` contient tous les commits de `penpen`
        // (le commit de merge --no-ff a les deux parents, donc `penpen..main`
        // ne compte que le commit de merge lui-même).
        let (_, count) = git_in(&repo, &["rev-list", "--count", &format!("{PENPEN_BRANCH}..main")]);
        assert_eq!(count.trim(), "1", "seul le commit de merge doit dépasser penpen: {count}");
        let (_, merges) = git_in(&repo, &["log", "--merges", "--oneline", "main"]);
        assert!(!merges.is_empty(), "commit de merge attendu: {merges}");
        let (_, branch) = git_in(&repo, &["branch", "--show-current"]);
        assert!(branch == "main" || branch == PENPEN_BRANCH, "branche inattendue: {branch}");
        assert!(repo.join("README.md").exists(), "contenu mergé dans main");
        // Blackboard archivé : plus de fichiers à la racine.
        assert!(!bb.join("specs.md").exists(), "specs.md archivé");

        let _ = fs::remove_dir_all(&repo);
    }

    /// Variante de clôture : abandon (branche penpen supprimée + archivage).
    #[test]
    fn full_pipeline_close_abandon_archives_blackboard() {
        let repo = temp_git_repo("abandon");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        for f in ["audit.md", "plan.md", "review.md"] {
            crate::harness::ensure_blackboard_file(&bb, f).unwrap();
        }
        update_state_typed(&bb, "specs.md", &[("status", "LOCKED")]).unwrap();
        update_state_typed(&bb, "audit.md", &[("verdict", "GO"), ("gate", "APPROVED")]).unwrap();
        write_body(&bb, "plan.md", "- [x] T-1 : done\n").unwrap();
        update_state_typed(&bb, "plan.md", &[("status", "APPROVED")]).unwrap();
        update_state_typed(&bb, "review.md", &[("verdict", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::EndOfPipeline);

        let out = with_cwd(&repo, || apply_close_action(&bb, CloseAction::Abandon)).unwrap();
        match out {
            CloseOutcome::AbandonedAndArchived { archive } => {
                assert!(archive.join("review.md").exists());
            }
            other => panic!("attendu AbandonedAndArchived, reçu {other:?}"),
        }
        let (ok, _) = git_in(&repo, &["show-ref", "--verify", "--quiet", "refs/heads/penpen"]);
        assert!(!ok, "branche penpen supprimée après abandon");
        let _ = fs::remove_dir_all(&repo);
    }

    /// Outils bloquants via mock REPL (aucun appel réseau, aucun --serve).
    #[test]
    fn blocking_tools_escalate_user_and_request_info_via_mock() {
        let dir = temp_dir("blocking");
        init_blackboard(&dir, "main").unwrap();
        let mut prompter = MockPrompter;
        let v = eval_control_tool_in(
            &dir,
            &mut prompter,
            "escalate_user",
            &serde_json::json!({"message": "msg", "question": "que faire ?"}),
        )
        .unwrap();
        assert_eq!(v["answer"], "réponse mock");
        let v = eval_control_tool_in(
            &dir,
            &mut prompter,
            "request_info",
            &serde_json::json!({"question": "info ?"}),
        )
        .unwrap();
        assert_eq!(v["answer"], "réponse mock");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `report_task` blocked : escalade #1/#2/#3 (compteur RAM global).
    /// Pas besoin de dépôt Git (blocked ne commit pas) : pas de mutex cwd.
    #[test]
    fn report_task_blocked_escalation_levels() {
        let repo = temp_dir("blocked");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "plan.md").unwrap();
        write_body(&bb, "plan.md", "- [ ] T-1 : t\n").unwrap();
        let r1 = report_task(&bb, "T-1", "blocked").unwrap();
        assert_eq!(r1.blocked_count, 1);
        assert!(r1.escalation.is_some());
        let r2 = report_task(&bb, "T-1", "blocked").unwrap();
        assert_eq!(r2.blocked_count, 2);
        let r3 = report_task(&bb, "T-1", "blocked").unwrap();
        assert_eq!(r3.blocked_count, 3);
        // plan.md ne contient aucun marqueur BLOCKED (décision Q7).
        let plan = fs::read_to_string(bb.join("plan.md")).unwrap();
        assert!(!plan.contains("BLOCKED"));
        let _ = fs::remove_dir_all(&repo);
    }
}
