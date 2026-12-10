//! Clôture de pipeline (Phase 5) & archivage (backlog partie J/K, étapes 37-38).
//!
//! - **Étape 37** : verdict `review.md` (`APPROVED` / `CHANGES_REQUESTED`) +
//!   liste de sélection à 3 options par verdict (spec penpenspecs.md section 4,
//!   Phase 5) :
//!   - `APPROVED` : merge & clôture / reprendre `:specs` / abandonner ;
//!   - `CHANGES_REQUESTED` : reprendre `:specs` (décision Q9) / forcer le merge /
//!     abandonner.
//!
//!   Le merge `penpen` -> `base_branch` produit un commit de merge ; en cas de
//!   conflit, abort propre + message explicite, jamais de résolution
//!   automatique (décision Q10).
//! - **Étape 38** : archivage à la clôture — les 4 fichiers actifs sont
//!   déplacés vers `archive/<timestamp>/`.
//!
//! Aucune fonction de ce module ne fait d'appel LLM.

use crate::harness::state::{
    BLACKBOARD_FILES, Verdict, read_state_file, simple_state, update_state_typed,
};
use crate::harness::{PENPEN_BRANCH, timestamp};

use anyhow::{Context, Result, bail};
use std::fs::create_dir_all;
use std::path::{Path, PathBuf};

// --- Étape 37 : verdict Phase 5 & options de clôture ---

/// Action de clôture choisie dans la liste de sélection (étape 37).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Merger `penpen` dans `base_branch`, archiver, quitter vers :chat.
    MergeAndClose,
    /// Reprendre en Phase 1 (`:specs`) en conservant `review.md`.
    BackToSpecs,
    /// Supprimer la branche `penpen`, archiver, quitter vers :chat.
    Abandon,
}

/// Les 3 options de la liste de sélection pour un verdict donné (étape 37).
/// L'ordre correspond à l'ordre d'affichage du menu.
pub fn verdict_options(verdict: Verdict) -> Vec<CloseAction> {
    match verdict {
        Verdict::Approved => vec![
            CloseAction::MergeAndClose,
            CloseAction::BackToSpecs,
            CloseAction::Abandon,
        ],
        Verdict::ChangesRequested => vec![
            CloseAction::BackToSpecs,
            CloseAction::MergeAndClose,
            CloseAction::Abandon,
        ],
        _ => vec![],
    }
}

/// Libellé affiché dans la liste de sélection pour une action.
pub fn close_action_label(action: CloseAction) -> &'static str {
    match action {
        CloseAction::MergeAndClose => "Merger `penpen` dans la branche d'origine et clôturer",
        CloseAction::BackToSpecs => "Reprendre en Phase 1 (:specs) avec review.md",
        CloseAction::Abandon => "Abandonner et quitter vers :chat",
    }
}

/// Résultat de l'application d'une action de clôture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseOutcome {
    /// Merge effectué (ou forcé), blackboard archivé, retour en mode CHAT.
    MergedAndArchived { archive: PathBuf },
    /// Retour en Phase 1 : `specs.md` repassé DRAFT, gates aval réinitialisés,
    /// `review.md` conservé.
    BackToPhase1,
    /// Branche `penpen` supprimée, blackboard archivé, retour en mode CHAT.
    AbandonedAndArchived { archive: PathBuf },
}

/// Applique une action de clôture (étape 37) sur le blackboard `dir`.
///
/// `base_branch` est lu depuis `state.yaml` (clé `specs.base_branch`,
/// fallback sur la branche courante enregistrée). Ne fait aucun appel LLM.
pub fn apply_close_action(dir: &Path, action: CloseAction) -> Result<CloseOutcome> {
    let fm = read_state_file(dir, "specs.yaml")?;
    let base_branch = fm
        .iter()
        .find(|(k, _)| k == "base_branch")
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "main".to_string());

    match action {
        CloseAction::BackToSpecs => {
            // Q9 : CHANGES_REQUESTED -> retour à :specs (Phase 1), review.md conservé.
            update_state_typed(dir, "specs.yaml", &[("status", "DRAFT")])?;
            update_state_typed(
                dir,
                "audit.md",
                &[("verdict", "PENDING"), ("gate", "PENDING")],
            )?;
            update_state_typed(dir, "backlog.yaml", &[("status", "DRAFT")])?;
            Ok(CloseOutcome::BackToPhase1)
        }
        CloseAction::MergeAndClose => {
            merge_penpen_into_base(&base_branch)?;
            let archive = archive_blackboard(dir, &timestamp())?;
            Ok(CloseOutcome::MergedAndArchived { archive })
        }
        CloseAction::Abandon => {
            delete_penpen_branch(&base_branch)?;
            let archive = archive_blackboard(dir, &timestamp())?;
            Ok(CloseOutcome::AbandonedAndArchived { archive })
        }
    }
}

/// Merge `penpen` -> `base_branch` avec commit de merge (décision Q10).
/// En cas de conflit : `git merge --abort` + erreur explicite, jamais de
/// résolution automatique.
pub fn merge_penpen_into_base(base_branch: &str) -> Result<()> {
    git(&["checkout", base_branch])?;
    let (ok, _, stderr) = git(&[
        "merge",
        "--no-ff",
        PENPEN_BRANCH,
        "-m",
        &format!("Merge branch '{PENPEN_BRANCH}' into {base_branch}"),
    ])
    .map_err(|e| e.context("merge"))?;
    if !ok {
        // Abort propre + message explicite (Q10).
        let _ = git(&["merge", "--abort"]);
        bail!(
            "Conflit lors du merge de `{PENPEN_BRANCH}` dans `{base_branch}` : merge annulé (`git merge --abort`), aucune résolution automatique. Résolvez le conflit manuellement. Détail : {}",
            stderr.trim()
        );
    }
    Ok(())
}

/// Supprime la branche `penpen` après être revenu sur `base_branch`.
pub fn delete_penpen_branch(base_branch: &str) -> Result<()> {
    git(&["checkout", base_branch])?;
    let (ok, _, stderr) = git(&["branch", "-D", PENPEN_BRANCH])?;
    if !ok {
        bail!(
            "Échec de la suppression de la branche `{PENPEN_BRANCH}` : {}",
            stderr.trim()
        );
    }
    Ok(())
}

// --- Étape 38 : archivage à la clôture ---

/// Déplace les fichiers actifs du blackboard `dir` vers
/// `dir/archive/<ts>/` (étape 38, correction C1 : seuls les fichiers
/// existants sont archivés). Retourne le chemin de l'archive créée.
/// Erreur si `specs.md` manque à la racine.
pub fn archive_blackboard(dir: &Path, ts: &str) -> Result<PathBuf> {
    let dest = dir.join("archive").join(ts);
    create_dir_all(&dest).with_context(|| format!("Unable to create `{}`", dest.display()))?;
    if !dir.join("specs.yaml").exists() {
        bail!(
            "Fichier blackboard `specs.yaml` manquant dans `{}` : archivage impossible",
            dir.display()
        );
    }
    for name in BLACKBOARD_FILES {
        let src = dir.join(name);
        if src.exists() {
            std::fs::rename(&src, dest.join(name))
                .with_context(|| format!("Unable to move `{name}` to archive"))?;
        }
    }
    // C57b : backlog.yaml est archivé avec le blackboard.
    let backlog_src = dir.join(crate::harness::backlog::BACKLOG_FILE);
    if backlog_src.exists() {
        std::fs::rename(
            &backlog_src,
            dest.join(crate::harness::backlog::BACKLOG_FILE),
        )
        .with_context(|| "Unable to move `backlog.yaml` to archive".to_string())?;
    }
    // state.yaml est archivé avec le blackboard.
    let state_src = crate::harness::state::state_path(dir);
    if state_src.exists() {
        std::fs::rename(&state_src, dest.join("state.yaml"))
            .with_context(|| "Unable to move `state.yaml` to archive".to_string())?;
    }
    // C58 : activity.csv est archivé avec le blackboard.
    let activity_src = dir.join(crate::harness::activity::ACTIVITY_FILE);
    if activity_src.exists() {
        std::fs::rename(
            &activity_src,
            dest.join(crate::harness::activity::ACTIVITY_FILE),
        )
        .with_context(|| "Unable to move `activity.csv` to archive".to_string())?;
    }
    Ok(dest)
}

/// `true` si la racine du blackboard `dir` ne contient plus aucun des 8
/// fichiers actifs (critère étape 38).
pub fn blackboard_root_is_empty(dir: &Path) -> bool {
    BLACKBOARD_FILES.iter().all(|n| !dir.join(n).exists())
        && !dir.join(crate::harness::backlog::BACKLOG_FILE).exists()
        && !dir.join(crate::harness::activity::ACTIVITY_FILE).exists()
}

/// Verdict courant de `review` dans `state.yaml` (dossier `dir`).
pub fn current_review_verdict(dir: &Path) -> Result<Verdict> {
    Ok(simple_state(dir, "review.md")?
        .verdict
        .unwrap_or(Verdict::Pending))
}

// --- Helpers git locaux (évite d'exposer `git` privé de harness.rs) ---

fn git(args: &[&str]) -> Result<(bool, String, String)> {
    crate::utils::run_command_with_output("git", args, None)
        .with_context(|| format!("Unable to run `git {}`", args.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::{
        CloseAction, CloseOutcome, PENPEN_BRANCH, Path, Verdict, apply_close_action,
        archive_blackboard, blackboard_root_is_empty, current_review_verdict,
        merge_penpen_into_base, read_state_file, update_state_typed, verdict_options,
    };
    use crate::harness::state::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-close-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_bb(dir: &Path, base_branch: &str) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            &format!("status: LOCKED\nbase_branch: {base_branch}"),
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
        write_blackboard_file(dir, "fix.md", "status: DRAFT", "# Correctif\n").unwrap();
    }

    fn git_in(dir: &Path, args: &[&str]) -> (bool, String) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git must be runnable");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string()
                + String::from_utf8_lossy(&out.stderr).trim(),
        )
    }

    /// Exécute `f` avec le cwd courant temporairement remplacé par `dir`
    /// (sérialisé par un mutex global : les tests parallèles ne s'écrasent pas).
    fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::harness::CWD_TEST_LOCK.lock().unwrap();
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(dir).unwrap();
        let out = f();
        env::set_current_dir(cwd).unwrap();
        out
    }

    /// Crée un dépôt git temporaire avec une branche `main` et une branche
    /// `penpen` contenant un commit supplémentaire sur un fichier distinct
    /// (pas de conflit possible avec `main`).
    fn temp_git_repo(tag: &str) -> PathBuf {
        let dir = temp_dir(tag);
        git_in(&dir, &["init", "-b", "main"]);
        git_in(&dir, &["config", "user.email", "test@example.com"]);
        git_in(&dir, &["config", "user.name", "Test"]);
        fs::write(dir.join("base.txt"), "base\n").unwrap();
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-m", "base"]);
        git_in(&dir, &["checkout", "-b", PENPEN_BRANCH]);
        fs::write(dir.join("penpen.txt"), "penpen\n").unwrap();
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-m", "penpen work"]);
        dir
    }

    // --- Étape 37 ---

    #[test]
    fn verdict_options_three_per_final_verdict() {
        let approved = verdict_options(Verdict::Approved);
        assert_eq!(approved.len(), 3);
        assert_eq!(approved[0], CloseAction::MergeAndClose);
        assert_eq!(approved[1], CloseAction::BackToSpecs);
        assert_eq!(approved[2], CloseAction::Abandon);

        let changes = verdict_options(Verdict::ChangesRequested);
        assert_eq!(changes.len(), 3);
        // Q9 : CHANGES_REQUESTED -> option 1 = retour :specs.
        assert_eq!(changes[0], CloseAction::BackToSpecs);
        assert_eq!(changes[1], CloseAction::MergeAndClose);
        assert_eq!(changes[2], CloseAction::Abandon);

        assert!(verdict_options(Verdict::Pending).is_empty());
    }

    #[test]
    fn close_action_back_to_specs_resets_gates_and_keeps_review() {
        let dir = temp_dir("t37a");
        init_bb(&dir, "main");
        update_state_typed(&dir, "review.md", &[("verdict", "CHANGES_REQUESTED")]).unwrap();
        let out = apply_close_action(&dir, CloseAction::BackToSpecs).unwrap();
        assert_eq!(out, CloseOutcome::BackToPhase1);
        let specs = read_state_file(&dir, "specs.yaml").unwrap();
        let audit = read_state_file(&dir, "audit.md").unwrap();
        let backlog = read_state_file(&dir, "backlog.yaml").unwrap();
        let review = read_state_file(&dir, "review.md").unwrap();
        assert!(specs.contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(
            audit.contains(&("verdict".to_string(), "PENDING".to_string()))
                && audit.contains(&("gate".to_string(), "PENDING".to_string()))
        );
        assert!(backlog.contains(&("status".to_string(), "DRAFT".to_string())));
        // review conservé et lisible dans state.yaml.
        assert!(review.contains(&("verdict".to_string(), "CHANGES_REQUESTED".to_string())));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_penpen_into_base_creates_merge_commit() {
        let repo = temp_git_repo("t37b");
        with_cwd(&repo, || merge_penpen_into_base("main")).unwrap();
        let (ok, log) = git_in(&repo, &["log", "--merges", "--oneline", "main"]);
        assert!(ok && !log.is_empty(), "merge commit attendu: {log}");
        assert!(repo.join("penpen.txt").exists(), "contenu de penpen mergé");
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn merge_conflict_aborts_cleanly_without_auto_resolution() {
        let repo = temp_dir("t37c");
        git_in(&repo, &["init", "-b", "main"]);
        git_in(&repo, &["config", "user.email", "test@example.com"]);
        git_in(&repo, &["config", "user.name", "Test"]);
        fs::write(repo.join("f.txt"), "main\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "base"]);
        git_in(&repo, &["checkout", "-b", PENPEN_BRANCH]);
        fs::write(repo.join("f.txt"), "penpen\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "penpen"]);
        git_in(&repo, &["checkout", "main"]);
        fs::write(repo.join("f.txt"), "main2\n").unwrap();
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-m", "main2"]);

        let err = with_cwd(&repo, || merge_penpen_into_base("main"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("Conflit"), "message explicite attendu: {err}");
        // Q10 : abort propre — plus de merge en cours.
        let (ok, status) = git_in(&repo, &["status", "--porcelain"]);
        assert!(ok);
        assert!(!status.contains("UU"), "merge non annulé: {status}");
        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn abandon_deletes_penpen_branch_and_archives() {
        let repo = temp_git_repo("t37d");
        let bb = repo.join("bb");
        fs::create_dir_all(&bb).unwrap();
        init_bb(&bb, "main");

        let out = with_cwd(&repo, || apply_close_action(&bb, CloseAction::Abandon));
        match out.unwrap() {
            CloseOutcome::AbandonedAndArchived { archive } => {
                assert!(archive.starts_with(bb.join("archive")));
                assert!(archive.join("specs.yaml").exists());
            }
            other => panic!("attendu AbandonedAndArchived, reçu {other:?}"),
        }
        let (ok, _) = git_in(
            &repo,
            &["show-ref", "--verify", "--quiet", "refs/heads/penpen"],
        );
        assert!(!ok, "la branche penpen doit être supprimée");
        assert!(blackboard_root_is_empty(&bb));
        let _ = fs::remove_dir_all(&repo);
    }

    // --- Étape 38 ---

    #[test]
    fn archive_blackboard_moves_existing_files_and_empties_root() {
        // Correction C1 : seuls les fichiers existants sont archivés.
        let dir = temp_dir("t38");
        init_bb(&dir, "main");
        fs::remove_file(dir.join("backlog.yaml")).unwrap();
        fs::remove_file(dir.join("review.md")).unwrap();
        let dest = archive_blackboard(&dir, "2024-01-01T00-00-00").unwrap();
        assert_eq!(dest, dir.join("archive").join("2024-01-01T00-00-00"));
        assert!(dest.join("specs.yaml").exists());
        assert!(dest.join("audit.md").exists());
        assert!(
            dest.join("state.yaml").exists(),
            "state.yaml archivé avec le blackboard"
        );
        assert!(
            !dest.join("backlog.yaml").exists(),
            "backlog.yaml absent -> non archivé"
        );
        assert!(blackboard_root_is_empty(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_blackboard_fails_if_specs_missing() {
        let dir = temp_dir("t38b");
        init_bb(&dir, "main");
        fs::remove_file(dir.join("specs.yaml")).unwrap();
        assert!(archive_blackboard(&dir, "2024-01-01T00-00-00").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn current_review_verdict_reads_état() {
        let dir = temp_dir("t38c");
        init_bb(&dir, "main");
        assert_eq!(current_review_verdict(&dir).unwrap(), Verdict::Pending);
        update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")]).unwrap();
        assert_eq!(current_review_verdict(&dir).unwrap(), Verdict::Approved);
        let _ = fs::remove_dir_all(&dir);
    }
}
