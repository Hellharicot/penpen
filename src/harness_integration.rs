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
        eval_control_tool_in, finish_architecture, finish_audit, finish_execution, finish_plan,
        finish_review, report_task, UserPrompter,
    };
    use crate::harness_state::{
        current_phase, read_state_file, state_path, update_state_typed, write_body, Phase,
    };
    use crate::harness_backlog;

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
        write_body(&bb, "plan.md", "# Plan\n\nVision globale.\n").unwrap();
        // C57d : chaîne Phase 3 complète — architecture APPROVED (posée par
        // finish_architecture) avant finish_plan.
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        write_body(&bb, "architecture.md", "# Architecture\n\nChoix structurants.\n").unwrap();
        finish_architecture(&bb).unwrap();
        assert_eq!(fm_val(&bb, "architecture.md", "status"), "APPROVED");
        // C57b : les tâches vivent dans backlog.yaml.
        harness_backlog::save_backlog(
            &bb,
            &[
                harness_backlog::BacklogTask {
                    id: "T-1".into(),
                    title: "implémenter la feature".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: harness_backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
                harness_backlog::BacklogTask {
                    id: "T-2".into(),
                    title: "tester la feature".into(),
                    description: String::new(),
                    oracle: String::new(),
                    status: harness_backlog::BacklogStatus::Pending,
                    depends_on: Vec::new(),
                    notes: String::new(),
                    history: Vec::new(),
                    review: None,
                },
            ],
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
        // propre. Ensuite `mark_task_done` modifie `backlog.yaml` (suivi) ->
        // le tree redevient dirty -> le commit a lieu (C57b).
        with_cwd(&repo, || -> anyhow::Result<()> {
            git_in(&repo, &["add", "-A"]);
            git_in(&repo, &["commit", "-m", "chore: blackboard"]);
            Ok(())
        }).unwrap();
        // T-1 : mark_task_done modifie backlog.yaml (suivi) -> commit créé.
        let tasks_before = harness_backlog::load_backlog(&bb).unwrap();
        assert!(tasks_before.iter().any(|t| t.id == "T-1" && t.status == harness_backlog::BacklogStatus::Pending), "T-1 doit être pending");
        let r = with_cwd(&repo, || report_task(&bb, "T-1", "done"))
            .unwrap_or_else(|e| panic!("T-1 done: {e}"));
        assert!(r.committed, "commit attendu (backlog.yaml modifié par mark_task_done): {r:?}");
        // T-2 : mark_task_done modifie backlog.yaml -> commit créé.
        let r = with_cwd(&repo, || report_task(&bb, "T-2", "done"))
            .unwrap_or_else(|e| panic!("T-2 done: {e}"));
        assert!(r.committed, "commit attendu (backlog.yaml modifié): {r:?}");
        let tasks = harness_backlog::load_backlog(&bb).unwrap();
        assert!(tasks.iter().all(|t| t.status == harness_backlog::BacklogStatus::Done));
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
                assert!(archive.join("backlog.yaml").exists(), "backlog.yaml archivé avec le blackboard (C57b)");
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
        write_body(&bb, "plan.md", "# Plan\n").unwrap();
        // C57b : tâche done dans backlog.yaml.
        harness_backlog::save_backlog(
            &bb,
            &[harness_backlog::BacklogTask {
                id: "T-1".into(),
                title: "done".into(),
                description: String::new(),
                oracle: String::new(),
                status: harness_backlog::BacklogStatus::Done,
                depends_on: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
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
        write_body(&bb, "plan.md", "# Plan\n").unwrap();
        // C57b : tâche dans backlog.yaml.
        harness_backlog::save_backlog(
            &bb,
            &[harness_backlog::BacklogTask {
                id: "T-1".into(),
                title: "t".into(),
                description: String::new(),
                oracle: String::new(),
                status: harness_backlog::BacklogStatus::Pending,
                depends_on: Vec::new(),
                notes: String::new(),
                history: Vec::new(),
                review: None,
            }],
        )
        .unwrap();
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
        // C57b : backlog.yaml non plus.
        let backlog = fs::read_to_string(bb.join("backlog.yaml")).unwrap();
        assert!(!backlog.contains("BLOCKED"));
        let _ = fs::remove_dir_all(&repo);
    }

    // =====================================================================
    // C57h — tests d'intégration Phase 3 / backlog / délégation / archive.
    // =====================================================================

    use crate::harness_assets::{filter_tools_for_role, harness_role_tool_cap, HARNESS_ROLES, HARNESS_TOOLS};
    use crate::harness_close::archive_blackboard;
    use crate::harness_delegate::build_delegate_user_message;

    /// Helper : crée une tâche de backlog complète.
    fn task(id: &str, title: &str, status: harness_backlog::BacklogStatus, depends_on: Vec<String>) -> harness_backlog::BacklogTask {
        harness_backlog::BacklogTask {
            id: id.into(),
            title: title.into(),
            description: format!("desc {id}"),
            oracle: format!("oracle {id}"),
            status,
            depends_on,
            notes: String::new(),
            history: Vec::new(),
            review: None,
        }
    }

    /// C57h-1 : scénario Phase 3 complet (mock délégation) — planner →
    /// ask_backlogger → finish_architecture → append_task → finish_plan →
    /// transition Phase 4. La délégation `ask_backlogger` est mockée (pas
    /// d'appel LLM) : on vérifie la chaîne de verrous côté harnais.
    #[test]
    fn c57h_phase3_full_chain_planner_to_phase4() {
        let repo = temp_git_repo("p3");
        let bb = repo.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        // Phase 1 → 2 → 3.
        write_body(&bb, "specs.md", "# Spec\n\nFaire X.\n").unwrap();
        update_state_typed(&bb, "specs.md", &[("status", "LOCKED")]).unwrap();
        crate::harness::ensure_blackboard_file(&bb, "audit.md").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "exploration.md").unwrap();
        finish_audit(&bb, "GO").unwrap();
        update_state_typed(&bb, "audit.md", &[("gate", "APPROVED")]).unwrap();
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase3Plan);

        // Entrée Phase 3 : plan.md + architecture.md + backlog.yaml créés.
        crate::harness::ensure_blackboard_file(&bb, "plan.md").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        harness_backlog::ensure_backlog_file(&bb).unwrap();
        write_body(&bb, "plan.md", "# Plan\n\nVision.\n").unwrap();

        // (mock) 1re délégation ask_backlogger : le planner délègue la rédaction
        // de architecture.md — simulé par write_body + finish_architecture.
        write_body(&bb, "architecture.md", "# Architecture\n\nChoix.\n").unwrap();
        finish_architecture(&bb).unwrap();
        assert_eq!(fm_val(&bb, "architecture.md", "status"), "APPROVED");

        // (mock) 2e délégation ask_backlogger : append_task une à une.
        let mut prompter = MockPrompter;
        let v = eval_control_tool_in(
            &bb,
            &mut prompter,
            "append_task",
            &serde_json::json!({"title": "implémenter X", "oracle": "cargo test vert"}),
        )
        .unwrap();
        assert_eq!(v["task_id"], "T-1");
        let v = eval_control_tool_in(
            &bb,
            &mut prompter,
            "append_task",
            &serde_json::json!({"title": "tester X", "depends_on": ["T-1"]}),
        )
        .unwrap();
        assert_eq!(v["task_id"], "T-2");

        // finish_plan : verrous OK (specs LOCKED + architecture APPROVED +
        // backlog non vide) → plan APPROVED → déduction Phase 4.
        let transitions = finish_plan(&bb).unwrap();
        assert!(transitions.is_empty());
        assert_eq!(fm_val(&bb, "plan.md", "status"), "APPROVED");
        assert_eq!(current_phase(&bb).unwrap(), Phase::Phase4Exec);
        let _ = fs::remove_dir_all(&repo);
    }

    /// C57h-2 : verrou `append_task` sans `architecture: APPROVED` → erreur
    /// explicite côté harnais.
    #[test]
    fn c57h_append_task_locked_without_architecture_approved() {
        let dir = temp_dir("lock");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "architecture.md").unwrap();
        harness_backlog::ensure_backlog_file(&bb).unwrap();
        // architecture.md existe mais vide / non approuvé.
        let err = crate::harness_control::append_task(&bb, "t", "", "", &[], "").unwrap_err();
        assert!(
            err.to_string().contains("architecture: APPROVED"),
            "erreur explicite attendue, got: {err}"
        );
        // Même refus via l'outil de contrôle.
        let mut prompter = MockPrompter;
        let res = eval_control_tool_in(
            &bb,
            &mut prompter,
            "append_task",
            &serde_json::json!({"title": "t"}),
        );
        assert!(res.is_err(), "append_task doit être verrouillé: {res:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// C57h-3 : migration one-shot plan.md (tâches `### [ ] T-x`) →
    /// backlog.yaml, plan.md archivé (`plan.md.pre-backlog`) puis réécrit
    /// sans tâches.
    #[test]
    fn c57h_migration_plan_md_to_backlog_archives_plan() {
        let dir = temp_dir("mig");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "plan.md").unwrap();
        write_body(
            &bb,
            "plan.md",
            "# Plan\n\n## Vision\n\n### [ ] T-1 : Ajouter le flag\n### [x] T-2 : Corriger le bug\n",
        )
        .unwrap();
        assert!(harness_backlog::migrate_plan_tasks_to_backlog(&bb).unwrap());
        let tasks = harness_backlog::load_backlog(&bb).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].id, "T-1");
        assert_eq!(tasks[0].status, harness_backlog::BacklogStatus::Pending);
        assert_eq!(tasks[1].id, "T-2");
        assert_eq!(tasks[1].status, harness_backlog::BacklogStatus::Done);
        // plan.md archivé puis réécrit sans tâches.
        let orig = fs::read_to_string(bb.join("plan.md.pre-backlog")).unwrap();
        assert!(orig.contains("### [ ] T-1 : Ajouter le flag"));
        let plan = fs::read_to_string(bb.join("plan.md")).unwrap();
        assert!(!plan.contains("T-1") && !plan.contains("T-2"), "tâches retirées: {plan}");
        assert!(plan.contains("## Vision"));
        // Idempotent.
        assert!(!harness_backlog::migrate_plan_tasks_to_backlog(&bb).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    /// C57h-4 : archive/`:reload` de backlog.yaml + architecture.md —
    /// `archive_blackboard` copie les deux avec le blackboard, et la copie
    /// depuis l'archive (même logique que `:reload`) les restaure à la racine.
    #[test]
    fn c57h_archive_and_reload_backlog_and_architecture() {
        let dir = temp_dir("arch");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        for f in ["audit.md", "plan.md", "architecture.md"] {
            crate::harness::ensure_blackboard_file(&bb, f).unwrap();
        }
        write_body(&bb, "architecture.md", "# Archi\n").unwrap();
        harness_backlog::save_backlog(&bb, &[task("T-1", "t", harness_backlog::BacklogStatus::Pending, vec![])]).unwrap();
        assert!(bb.join("backlog.yaml").exists());
        assert!(bb.join("architecture.md").exists());

        // Archivage (même code que `:reload`/close).
        let archive = archive_blackboard(&bb, "2024-06-01T12-00-00").unwrap();
        assert!(archive.join("backlog.yaml").exists(), "backlog.yaml archivé");
        assert!(archive.join("architecture.md").exists(), "architecture.md archivé");
        assert!(archive.join("state.yaml").exists(), "state.yaml archivé");
        assert!(!bb.join("backlog.yaml").exists(), "backlog.yaml déplacé hors racine");
        assert!(!bb.join("architecture.md").exists(), "architecture.md déplacé hors racine");

        // `:reload` : copie depuis l'archive vers la racine (même boucle que
        // reload_archive, sans passer par le REPL interactif).
        for name in crate::harness_state::BLACKBOARD_FILES {
            let from = archive.join(name);
            if from.exists() {
                fs::copy(&from, bb.join(name)).unwrap();
            }
        }
        let backlog_from = archive.join(harness_backlog::BACKLOG_FILE);
        if backlog_from.exists() {
            fs::copy(&backlog_from, bb.join(harness_backlog::BACKLOG_FILE)).unwrap();
        }
        let state_from = archive.join("state.yaml");
        if state_from.exists() {
            fs::copy(&state_from, crate::harness_state::state_path(&bb)).unwrap();
        }
        assert!(bb.join("backlog.yaml").exists(), "backlog.yaml rechargé");
        assert!(bb.join("architecture.md").exists(), "architecture.md rechargé");
        let tasks = harness_backlog::load_backlog(&bb).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].id, "T-1");
        let _ = fs::remove_dir_all(&dir);
    }

    /// C58 : `activity.csv` est archivé avec le blackboard et restauré au
    /// `:reload` (bloc dédié, comme backlog.yaml/state.yaml).
    #[test]
    fn c58_archive_and_reload_activity_csv() {
        let dir = temp_dir("c58-arch");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness_activity::append_activity(&bb, 1000, "Phase 1 (Spec)", "specifier", "llm_round", "", "round 0", "m1", 10, 2, 5, 17, 0.001).unwrap();
        crate::harness_activity::append_activity(&bb, 1000, "Phase 1 (Spec)", "specifier", "tool_call", "edit_specs", "{}", "", 0, 0, 0, 0, 0.0).unwrap();
        assert!(bb.join("activity.csv").exists());

        // Archivage : activity.csv déplacé avec le blackboard.
        let archive = archive_blackboard(&bb, "2024-06-02T12-00-00").unwrap();
        assert!(archive.join("activity.csv").exists(), "activity.csv archivé");
        assert!(!bb.join("activity.csv").exists(), "activity.csv déplacé hors racine");

        // `:reload` : copie depuis l'archive vers la racine.
        fs::copy(archive.join("activity.csv"), bb.join("activity.csv")).unwrap();
        let content = fs::read_to_string(bb.join("activity.csv")).unwrap();
        assert!(content.starts_with(crate::harness_activity::ACTIVITY_HEADER));
        assert!(content.contains("llm_round") && content.contains("tool_call"));
        assert!(content.contains("10,2,5,17,0.001000"), "usage loggé: {content}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// C58 : `llm_round` avec usage mock — vérifie le format de la ligne
    /// (tokens + coût) écrite par l'instrumentation.
    #[test]
    fn c58_llm_round_row_with_usage() {
        let dir = temp_dir("c58-llm");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness_activity::append_activity(&bb, 1000, "Phase 4 (Exec)", "dev", "llm_round", "", "round 3", "dev-model", 120, 20, 30, 170, 0.0021).unwrap();
        let tail = crate::harness_activity::read_activity_tail(&bb, 10).unwrap();
        let row = tail.lines().last().unwrap();
        assert!(row.contains(",llm_round,"), "event llm_round: {row}");
        assert!(row.ends_with(",120,20,30,170,0.002100"), "usage+coût: {row}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// C57h-5 : split review — review.md = verdict e2e global ; review par
    /// tâche dans backlog.yaml[].review via review_task.
    #[test]
    fn c57h_split_review_task_vs_e2e() {
        let dir = temp_dir("split");
        let bb = dir.join("blackboard");
        init_blackboard(&bb, "main").unwrap();
        crate::harness::ensure_blackboard_file(&bb, "review.md").unwrap();
        harness_backlog::save_backlog(
            &bb,
            &[
                task("T-1", "a", harness_backlog::BacklogStatus::Done, vec![]),
                task("T-2", "b", harness_backlog::BacklogStatus::Pending, vec![]),
            ],
        )
        .unwrap();
        // Review par tâche (backlog.yaml[].review) via review_task.
        harness_backlog::review_task(&bb, "T-1", "OK, code propre").unwrap();
        let tasks = harness_backlog::load_backlog(&bb).unwrap();
        assert_eq!(tasks[0].review.as_deref(), Some("OK, code propre"));
        assert!(tasks[1].review.is_none());
        // review.md reste le verdict e2e global (indépendant des tâches).
        finish_review(&bb, "APPROVED").unwrap();
        assert_eq!(fm_val(&bb, "review.md", "verdict"), "APPROVED");
        // Le verdict e2e n'a pas pollué le champ review des tâches.
        let tasks = harness_backlog::load_backlog(&bb).unwrap();
        assert_eq!(tasks[0].review.as_deref(), Some("OK, code propre"));
        assert!(tasks[1].review.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    /// C57h-6 : dispatch_dev/ask_fixer — task_id invalide / inconnu / non
    /// pending / depends_on non résolues → erreur côté harnais ; le contexte
    /// est construit depuis backlog.yaml (pas de champ `instructions`).
    /// On teste via `build_delegate_user_message` avec PENPEN_HARNESS_DIR
    /// isolé + cwd projet sous CWD_TEST_LOCK.
    #[test]
    fn c57h_dispatch_dev_task_id_validation_and_context_from_backlog() {
        let root = temp_dir("disp");
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        git_in(&repo, &["config", "user.name", "t"]);
        fs::write(repo.join("f.txt"), "x").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "init"]);

        let harness_root = root.join("harness");
        let bb = harness_root.join("repo"); // project_name = "repo"
        init_blackboard(&bb, "main").unwrap();
        harness_backlog::save_backlog(
            &bb,
            &[
                task("T-1", "tâche un", harness_backlog::BacklogStatus::Pending, vec!["T-2".into()]),
                task("T-2", "tâche deux", harness_backlog::BacklogStatus::Pending, vec![]),
                task("T-3", "tâche trois", harness_backlog::BacklogStatus::Done, vec![]),
            ],
        )
        .unwrap();

        // Mutex global + env var + cwd projet (project_harness_dir lit le cwd).
        let _guard = cwd_guard();
        let prev_harness = std::env::var("PENPEN_HARNESS_DIR").ok();
        std::env::set_var("PENPEN_HARNESS_DIR", &harness_root);
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&repo).unwrap();

        // task_id absent → erreur explicite.
        let err = build_delegate_user_message("dispatch_dev", &serde_json::json!({})).unwrap_err();
        assert!(err.to_string().contains("task_id"), "got: {err}");
        // Champ `instructions` ignoré (pas de champ libre) → task_id manquant.
        let err = build_delegate_user_message("dispatch_dev", &serde_json::json!({"instructions": "fais X"})).unwrap_err();
        assert!(err.to_string().contains("task_id"), "got: {err}");
        // task_id inconnu → erreur.
        let err = build_delegate_user_message("dispatch_dev", &serde_json::json!({"task_id": "T-99"})).unwrap_err();
        assert!(err.to_string().contains("T-99"), "got: {err}");
        // task_id non pending (done) → erreur.
        let err = build_delegate_user_message("ask_fixer", &serde_json::json!({"task_id": "T-3"})).unwrap_err();
        assert!(err.to_string().contains("done"), "got: {err}");
        // depends_on non résolues → erreur.
        let err = build_delegate_user_message("dispatch_dev", &serde_json::json!({"task_id": "T-1"})).unwrap_err();
        assert!(err.to_string().contains("T-2"), "got: {err}");
        // task_id valide (pending, deps résolues) → contexte depuis backlog.yaml.
        let msg = build_delegate_user_message("dispatch_dev", &serde_json::json!({"task_id": "T-2"})).unwrap();
        assert!(msg.contains("T-2") && msg.contains("tâche deux"), "ctx: {msg}");
        assert!(msg.contains("desc T-2") && msg.contains("oracle T-2"), "ctx champs: {msg}");
        assert!(!msg.contains("instructions"), "pas de champ libre: {msg}");
        let msg = build_delegate_user_message("ask_fixer", &serde_json::json!({"task_id": "T-2"})).unwrap();
        assert!(msg.contains("T-2"), "ask_fixer même validation: {msg}");

        let _ = std::env::set_current_dir(cwd);
        match prev_harness {
            Some(v) => std::env::set_var("PENPEN_HARNESS_DIR", v),
            None => std::env::remove_var("PENPEN_HARNESS_DIR"),
        }
        drop(_guard);
        let _ = fs::remove_dir_all(&root);
    }

    /// C57h-7 : dev/fixer sans `read_tasks` (matrice ISP fail-closed).
    #[test]
    fn c57h_dev_fixer_without_read_tasks() {
        for role in ["dev", "fixer"] {
            let cap = harness_role_tool_cap(role);
            assert!(!cap.contains(&"read_tasks"), "read_tasks doit être absent pour {role}");
            // Le filtre fail-closed ne le réexpose jamais.
            let mut requested: Vec<&str> = HARNESS_TOOLS.to_vec();
            requested.push("read_tasks");
            assert!(!filter_tools_for_role(role, &requested).contains(&"read_tasks"));
        }
        // Seuls specifier, backlogger et lead ont read_tasks.
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_tasks");
            assert_eq!(has, role == "specifier" || role == "backlogger" || role == "lead", "read_tasks pour {role}");
        }
    }

    /// C57h-8 : matrice ISP exhaustive — on rejoue ici les invariants clés
    /// (le test exhaustif complet vit dans harness_assets.rs).
    #[test]
    fn c57h_isp_matrix_exhaustive_invariants() {
        assert_eq!(HARNESS_TOOLS.len(), 42);
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            // C75 : read_architecture pour tous les rôles SAUF auditor.
            assert_eq!(cap.contains(&"read_architecture"), role != "auditor", "read_architecture pour {role}");
            // write_architecture planner seul (C82).
            assert_eq!(cap.contains(&"write_architecture"), role == "planner");
            // C82 : planner architecte de fait — SANS read_plan ni finish_plan.
            assert_eq!(cap.contains(&"read_plan"), role == "lead" || role == "fixer" || role == "reviewer", "read_plan pour {role}");
            assert_eq!(cap.contains(&"finish_plan"), false, "finish_plan retiré du cap planner (C82)");
            // append_task backlogger seul (C81).
            assert_eq!(cap.contains(&"append_task"), role == "backlogger");
            // Délégation jamais exposée aux non-pilotes.
            for t in ["ask_explorer", "ask_backlogger", "ask_tester", "ask_fixer", "dispatch_dev"] {
                let expected = match t {
                    "ask_backlogger" => role == "planner",
                    "ask_fixer" | "dispatch_dev" => role == "lead",
                    "ask_explorer" => matches!(role, "auditor" | "planner" | "lead"),
                    "ask_tester" => role == "reviewer",
                    _ => false,
                };
                assert_eq!(cap.contains(&t), expected, "{t} pour {role}");
            }
        }
    }
}
