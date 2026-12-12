//! Harnais d'orchestration DEV — bootstrap à l'entrée en mode DEV (backlog partie E).
//!
//! Contient :
//! - les utilitaires de nommage (`project_name`, `timestamp`) ;
//! - la séquence d'init interactive (confirmation lecture pwd, état Git, branche
//!   `penpen`) ;
//! - l'initialisation du Blackboard (4 fichiers + états par défaut).
//!
//! L'hydratation à froid (reprise quand `specs.md` existe déjà) est hors périmètre
//! ici (partie F).

pub mod activity;
pub mod agents;
pub mod assets;
pub mod backlog;
pub mod blackboard;
pub mod close;
pub mod control;
pub mod delegate;
pub mod dev_state;
pub mod integration;
pub mod oracle;
pub mod phases;
pub mod pilot_session;
pub mod repl;
pub mod routing;
pub mod specs;
pub mod state;
pub mod tools;

use crate::chat::AppContext;
use crate::config::WorkingMode;
use crate::config::paths;
use crate::harness::assets::blackboard_template;
use crate::harness::dev_state::{dev_state, dev_state_mut};
use crate::harness::state::{read_state_file, update_state_typed};
use crate::utils::current_branch;
use crate::utils::git;
use crate::utils::{confirm, select_menu};

use anyhow::{Context, Result, bail};
use std::env;
use std::fs::{create_dir_all, write};
use std::path::{Path, PathBuf};

/// Nom de la branche de travail du harnais.
pub const PENPEN_BRANCH: &str = "penpen";

/// Mutex **global** partagé par tous les tests qui modifient le cwd du
/// process (`std::env::set_current_dir`) : `crate::harness::close.rs`,
/// `crate::harness::control.rs`, `crate::harness::integration.rs` et `harness.rs`.
/// Sans ce mutex commun, un `set_current_dir` d'un module peut croiser
/// celui d'un autre en parallèle et faire échouer les tests Git.
#[cfg(test)]
pub static CWD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Translittération des accents puis sanitisation en minuscules ASCII :
/// tout caractère non alphanumérique devient `-`, les tirets consécutifs sont
/// fusionnés, on trim les tirets de début/fin, et `default` si vide.
/// Ex. `My Project!.git` -> `my-project-git`, `café` -> `cafe`.
pub fn project_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        let lower = c.to_lowercase().to_string();
        for lc in lower.chars() {
            let ch = match lc {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
                'ç' => 'c',
                'è' | 'é' | 'ê' | 'ë' => 'e',
                'ì' | 'í' | 'î' | 'ï' => 'i',
                'ñ' => 'n',
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
                'ù' | 'ú' | 'û' | 'ü' => 'u',
                'ý' | 'ÿ' => 'y',
                other if other.is_ascii_alphanumeric() => other,
                _ => '-',
            };
            if ch == '-' && out.ends_with('-') {
                continue;
            }
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Timestamp compact `YYYY-MM-DDTHH-MM-SS` (compatible tous systèmes de fichiers).
pub fn timestamp() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H-%M-%S").to_string()
}

/// `project_name` dérivé du `basename` du dossier courant (`pwd`).
pub fn current_project_name() -> Result<String> {
    let pwd = env::current_dir().context("Unable to read current directory")?;
    let base = pwd.file_name().and_then(|v| v.to_str()).unwrap_or_default();
    Ok(project_name(base))
}

/// Chemin du dossier harness du projet courant.
pub fn project_harness_dir() -> Result<PathBuf> {
    Ok(paths::harness_project_dir(&current_project_name()?))
}

/// Chemin du dossier d'archive horodaté : `<harness>/<project>/archive/<timestamp>/`.
pub fn archive_dir(ts: &str) -> Result<PathBuf> {
    Ok(project_harness_dir()?.join("archive").join(ts))
}

// --- Helpers Git (exécutés dans le cwd courant) ---

fn git_ok(args: &[&str]) -> Result<bool> {
    Ok(git(args)?.0)
}

/// `true` si le cwd courant est un dépôt Git.
pub fn is_git_repo() -> bool {
    git_ok(&["rev-parse", "--is-inside-work-tree"]).unwrap_or(false)
}

/// `true` si le working tree est sale (`git status --porcelain` non vide).
pub fn is_git_dirty() -> Result<bool> {
    let (ok, stdout, _) = git(&["status", "--porcelain"])?;
    Ok(ok && !stdout.trim().is_empty())
}

/// `true` si la branche `penpen` existe localement.
pub fn penpen_branch_exists() -> Result<bool> {
    git_ok(&["show-ref", "--verify", "--quiet", "refs/heads/penpen"])
}

/// Type de commit Angular (Conventional Commits) déduit de la nature du
/// travail rapporté (backlog étape 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitType {
    Feat,
    Fix,
    Refactor,
    Test,
    Docs,
    Chore,
}

impl CommitType {
    pub fn as_str(&self) -> &'static str {
        match self {
            CommitType::Feat => "feat",
            CommitType::Fix => "fix",
            CommitType::Refactor => "refactor",
            CommitType::Test => "test",
            CommitType::Docs => "docs",
            CommitType::Chore => "chore",
        }
    }
}

/// Déduit le type Angular d'un commit depuis le résumé de `report_task`
/// (minuscules, recherche par mots-clés ; `feat` par défaut).
pub fn commit_type_for_summary(summary: &str) -> CommitType {
    let s = summary.to_lowercase();
    let has = |keywords: &[&str]| keywords.iter().any(|k| s.contains(k));
    if has(&["test", "tests", "cargo test", "unit test"]) {
        CommitType::Test
    } else if has(&["fix", "bug", "hotfix", "corrige", "répare", "repare"]) {
        CommitType::Fix
    } else if has(&["refactor", "refacto", "clean", "nettoie", "renomme", "renomme"]) {
        CommitType::Refactor
    } else if has(&["doc", "readme", "documentation"]) {
        CommitType::Docs
    } else if has(&["chore", "ci", "deps", "dépendance", "dependance", "config"]) {
        CommitType::Chore
    } else {
        CommitType::Feat
    }
}

/// Nettoie un sujet de commit : espaces/sauts de ligne ramenés à une seule
/// espace, trim, tronqué à 72 caractères sans couper un mot ; repli
/// descriptif si vide.
pub fn sanitize_commit_subject(summary: &str) -> String {
    let collapsed: String = summary
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return "tâche terminée".to_string();
    }
    const MAX: usize = 72;
    if trimmed.len() <= MAX {
        return trimmed.to_string();
    }
    let cut = &trimmed[..MAX];
    match cut.rfind(' ') {
        Some(idx) if idx > 0 => cut[..idx].to_string(),
        _ => cut.to_string(),
    }
}

/// Construit le message de commit au standard Angular
/// `type(scope): sujet`, ex. `feat(T-1): ajoute le flag --x`.
pub fn angular_commit_message(commit_type: CommitType, task_id: &str, summary: &str) -> String {
    format!(
        "{}({}): {}",
        commit_type.as_str(),
        task_id,
        sanitize_commit_subject(summary)
    )
}

/// Commit automatique d'une tâche Phase 4 (backlog étape 36) au standard
/// Angular `type(T-x): <sujet>` sur la branche courante, le type étant
/// déduit du résumé et le sujet étant le résumé nettoyé. Retourne `Ok(true)`
/// si un commit a été créé, `Ok(false)` si le working tree était propre.
pub fn git_commit_task(task_id: &str, summary: &str) -> Result<bool> {
    if !is_git_dirty()? {
        return Ok(false);
    }
    git(&["add", "-A"])?;
    let msg = angular_commit_message(commit_type_for_summary(summary), task_id, summary);
    let (ok, _, stderr) = git(&["commit", "-m", &msg])?;
    if !ok {
        bail!("Échec du commit automatique `{msg}` : {stderr}");
    }
    Ok(true)
}

/// Détermine `base_branch` : branche courante si différente de `penpen`,
/// sinon la branche par défaut (`main` puis `master`).
pub fn determine_base_branch() -> Result<String> {
    let current = current_branch()?;
    if !current.is_empty() && current != PENPEN_BRANCH {
        return Ok(current);
    }
    for candidate in ["main", "master"] {
        if git_ok(&[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{candidate}"),
        ])
        .unwrap_or(false)
        {
            return Ok(candidate.to_string());
        }
    }
    bail!("Unable to determine base branch (neither current branch nor main/master)")
}

// --- Séquence d'init interactive ---

/// Vérifie l'intégrité Git au démarrage/reprise du harnais (backlog étape 48) :
/// 1. `.git` doit exister à la racine du projet (cwd courant) ;
/// 2. si `specs.md` existe (reprise), la branche courante doit être la
///    branche de travail du harnais `penpen` (`PENPEN_BRANCH`).
///
/// Toute anomalie produit une erreur explicite et arrêt.
pub fn ensure_git_integrity(harness_dir: &Path) -> Result<()> {
    let current = current_branch()?;
    verify_git_integrity(harness_dir, Path::new(".git"), &current)
}

/// Cœur testable de [`ensure_git_integrity`] : `git_dir` et `current` sont
/// injectés pour permettre les tests sans changer de cwd (tests parallèles).
fn verify_git_integrity(harness_dir: &Path, git_dir: &Path, current: &str) -> Result<()> {
    if !git_dir.exists() {
        bail!(
            "Dossier `.git` absent à la racine du projet (cwd courant) : le harnais exige un dépôt Git. Arrêt."
        );
    }
    let specs = harness_dir.join("specs.yaml");
    if specs.exists() && current != PENPEN_BRANCH {
        bail!(
            "Branche courante `{current}` != branche attendue `{PENPEN_BRANCH}` (reprise du harnais, `specs.yaml` présent dans `{}`) : reprise refusée pour éviter toute modification sur une mauvaise branche.",
            harness_dir.display()
        );
    }
    Ok(())
}

/// Applique le choix de l'utilisateur face à une session harnais orpheline
/// (`.git` absent alors que `specs.md` existe) :
/// - `Some(0)` : copie le dossier harness vers
///   `<harness_dir>/archives/<project>-<timestamp>/` puis supprime le dossier
///   harness du projet ;
/// - `Some(1)` : supprime le dossier harness du projet ;
/// - `Some(2)` ou `None` : aucun effet de bord, retourne `Ok(None)`.
///
/// Retourne `Ok(Some(()))` si le flux « nouveau projet » doit continuer,
/// `Ok(None)` pour un retour en CHAT sans effet de bord.
fn apply_orphan_session_choice(
    harness_dir: &Path,
    project: &str,
    choice: Option<usize>,
) -> Result<Option<()>> {
    apply_orphan_session_choice_in(
        &paths::harness_dir().join("archives"),
        harness_dir,
        project,
        choice,
    )
}

/// Cœur testable de [`apply_orphan_session_choice`] : `archives_root` est
/// injecté pour permettre les tests sans toucher au vrai `~/.config`.
fn apply_orphan_session_choice_in(
    archives_root: &Path,
    harness_dir: &Path,
    project: &str,
    choice: Option<usize>,
) -> Result<Option<()>> {
    match choice {
        Some(0) => {
            let dest = archives_root.join(format!("{project}-{}", timestamp()));
            create_dir_all(&dest)
                .with_context(|| format!("Unable to create `{}`", dest.display()))?;
            copy_dir_recursive(harness_dir, &dest)?;
            std::fs::remove_dir_all(harness_dir)
                .with_context(|| format!("Unable to remove `{}`", harness_dir.display()))?;
            println!("✓ Session orpheline archivée dans `{}`.", dest.display());
            Ok(Some(()))
        }
        Some(1) => {
            std::fs::remove_dir_all(harness_dir)
                .with_context(|| format!("Unable to remove `{}`", harness_dir.display()))?;
            println!("✓ Session orpheline supprimée.");
            Ok(Some(()))
        }
        _ => Ok(None),
    }
}

/// Copie récursive `src` -> `dest` (répertoires inclus).
fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<()> {
    create_dir_all(dest).with_context(|| format!("Unable to create `{}`", dest.display()))?;
    for entry in
        std::fs::read_dir(src).with_context(|| format!("Unable to read `{}`", src.display()))?
    {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).with_context(|| {
                format!("Unable to copy `{}` -> `{}`", from.display(), to.display())
            })?;
        }
    }
    Ok(())
}

/// Résultat du bootstrap : succès (blackboard initialisé) ou retour en CHAT.
pub enum BootstrapOutcome {
    /// Bootstrap terminé, blackboard initialisé (nouveau projet).
    Initialized,
    /// Reprise d'une session existante (specs.md existe déjà) : on ne doit
    /// PAS reset `harness_usage` (le cumul continue).
    Resumed,
    /// L'utilisateur a refusé/annulé : retour en mode CHAT, aucun effet de bord.
    BackToChat,
}

/// Empreinte composite de l'état exact laissé dans le dépôt courant :
/// `"{branche}|{HEAD}|{sha256(git status --porcelain)}"`.
/// - branche : `git rev-parse --abbrev-ref HEAD` ;
/// - commit : `git rev-parse HEAD` ;
/// - working tree : `git status --porcelain` (inclut les fichiers non trackés,
///   donc couvre le cas « tout supprimé sauf `.git` » → plein de ` D`), hashé
///   en sha256 hex via `crate::utils::sha256`.
///
/// Un commit sur la branche de base (ex. merge de `penpen` après clôture de
/// pipeline) ne change pas l'empreinte tant que la branche `penpen` et son
/// working tree sont inchangés ; toute modification du working tree, elle,
/// invalide la reprise.
fn current_repo_fingerprint(_harness_dir: &Path) -> Result<String> {
    let (ok, branch, _) = git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
    if !ok || branch.trim().is_empty() {
        bail!("Unable to compute repo fingerprint (`git rev-parse --abbrev-ref HEAD`)");
    }
    let (ok, head, _) = git(&["rev-parse", "HEAD"])?;
    if !ok || head.trim().is_empty() {
        bail!("Unable to compute repo fingerprint (`git rev-parse HEAD`)");
    }
    let (ok, status, _) = git(&["status", "--porcelain"])?;
    if !ok {
        bail!("Unable to compute repo fingerprint (`git status --porcelain`)");
    }
    Ok(format!(
        "{}|{}|{}",
        branch.trim(),
        head.trim(),
        crate::utils::sha256(&status)
    ))
}

/// Séquence d'init à l'entrée en mode DEV (backlog étapes 16-18).
///
/// Si `specs.md` existe déjà dans le dossier harness du projet, on reprend
/// (l'hydratation est partie F) : retourne `Initialized` sans réinitialiser.
/// Chaque refus/annulation ramène en mode CHAT sans effet de bord.
pub async fn bootstrap_dev() -> Result<BootstrapOutcome> {
    let project = current_project_name()?;
    let harness_dir = paths::harness_project_dir(&project);
    let specs_path = harness_dir.join("specs.yaml");

    // Reprise : specs.yaml existe déjà -> on reprend (hydratation partie F).
    if specs_path.exists() {
        if !Path::new(".git").exists() {
            // Session orpheline : `.git` a disparu, la reprise est impossible.
            // Menu interactif au lieu d'un arrêt dur.
            let options = vec![
                "Archiver la session orpheline et repartir à zéro".to_string(),
                "Supprimer la session orpheline et repartir à zéro".to_string(),
                "Annuler".to_string(),
            ];
            match apply_orphan_session_choice(
                &harness_dir,
                &project,
                select_menu(
                    "Le dossier `.git` du projet a disparu : la session harnais est orpheline. Que faire ?",
                    options,
                ),
            )? {
                Some(()) => {
                    // Flux « nouveau projet » : on continue ci-dessous.
                }
                None => {
                    println!("Retour en mode CHAT.");
                    return Ok(BootstrapOutcome::BackToChat);
                }
            }
        } else {
            // Détection d'un changement de dépôt : si l'empreinte enregistrée
            // diffère de celle du dépôt courant, la session est orpheline.
            let saved = crate::harness::state::repo_fingerprint(&harness_dir);
            let current = current_repo_fingerprint(&harness_dir)?;
            if crate::harness::state::repo_changed(saved.as_deref(), &current) {
                let options = vec![
                    "Archiver la session orpheline et repartir à zéro".to_string(),
                    "Supprimer la session orpheline et repartir à zéro".to_string(),
                    "Annuler".to_string(),
                ];
                match apply_orphan_session_choice(
                    &harness_dir,
                    &project,
                    select_menu(
                        "Le dépôt Git du dossier courant ne correspond plus à celui de la session harnais (fingerprint différent) : la session est orpheline. Que faire ?",
                        options,
                    ),
                )? {
                    Some(()) => {
                        // Flux « nouveau projet » : on continue ci-dessous.
                    }
                    None => {
                        println!("Retour en mode CHAT.");
                        return Ok(BootstrapOutcome::BackToChat);
                    }
                }
            } else {
                // Étape 48 : intégrité Git vérifiée avant toute reprise.
                ensure_git_integrity(&harness_dir)?;
                println!(
                    "✓ Reprise du harnais pour le projet `{project}` (specs.yaml existe déjà)."
                );
                return Ok(BootstrapOutcome::Resumed);
            }
        }
    }

    // 1. Confirmation Y/n : autoriser la lecture du dossier courant.
    match confirm(
        &format!(
            "Autoriser la lecture du dossier courant `{}` ?",
            env::current_dir()?.display()
        ),
        true,
    ) {
        Some(true) => {}
        _ => {
            println!("Retour en mode CHAT.");
            return Ok(BootstrapOutcome::BackToChat);
        }
    }

    // 2. Vérification de l'état Git.
    if !is_git_repo() {
        match confirm(
            "Le dossier courant n'est pas un dépôt Git. Exécuter `git init` + commit vide initial ?",
            true,
        ) {
            Some(true) => {
                git(&["init"])?;
                git(&[
                    "commit",
                    "--allow-empty",
                    "-m",
                    "chore: init PenPen baseline",
                ])?;
            }
            _ => {
                println!("Retour en mode CHAT.");
                return Ok(BootstrapOutcome::BackToChat);
            }
        }
    } else if is_git_dirty()? {
        match confirm(
            "Le dépôt Git est sale. Créer un commit WIP `chore: wip before penpen` ?",
            true,
        ) {
            Some(true) => {
                git(&["add", "-A"])?;
                git(&["commit", "-m", "chore: wip before penpen"])?;
            }
            _ => {
                println!("Retour en mode CHAT.");
                return Ok(BootstrapOutcome::BackToChat);
            }
        }
    }

    // Étape 48 (chemin « nouveau projet ») : intégrité Git vérifiée APRÈS le
    // bloc git init/commit/dirty, jamais avant — sans dépôt initial, `.git`
    // n'existe pas encore et la vérification échouerait prématurément.
    ensure_git_integrity(&harness_dir)?;

    // 3. Gestion de la branche `penpen`.
    let base_branch = determine_base_branch()?;
    if penpen_branch_exists()? {
        let options = vec![
            "Reprendre sur la branche penpen existante".to_string(),
            format!("Supprimer la branche penpen et repartir proprement de {base_branch}"),
            "Annuler et revenir en mode :chat".to_string(),
        ];
        match select_menu("Une branche `penpen` existe déjà :", options) {
            Some(0) => {
                git(&["checkout", PENPEN_BRANCH])?;
            }
            Some(1) => {
                match confirm(
                    &format!(
                        "Supprimer la branche `penpen` et la recréer depuis `{base_branch}` ?"
                    ),
                    false,
                ) {
                    Some(true) => {
                        git(&["checkout", &base_branch])?;
                        git(&["branch", "-D", PENPEN_BRANCH])?;
                        git(&["checkout", "-b", PENPEN_BRANCH])?;
                    }
                    _ => {
                        println!("Retour en mode CHAT.");
                        return Ok(BootstrapOutcome::BackToChat);
                    }
                }
            }
            _ => {
                println!("Retour en mode CHAT.");
                return Ok(BootstrapOutcome::BackToChat);
            }
        }
    } else {
        git(&["checkout", "-b", PENPEN_BRANCH])?;
    }

    // 4. Initialisation du Blackboard.
    init_blackboard(&harness_dir, &base_branch)?;
    // Empreinte composite de l'état laissé (branche + HEAD + working tree)
    // pour détecter toute divergence à la reprise — même fonction que la
    // comparaison.
    let fingerprint = current_repo_fingerprint(&harness_dir)?;
    crate::harness::state::set_repo_fingerprint(&harness_dir, &fingerprint)?;
    println!("✓ Blackboard initialisé dans `{}`.", harness_dir.display());
    Ok(BootstrapOutcome::Initialized)
}

/// Vide le rôle courant sans `guard_empty` (étape 43) : en mode DEV la session
/// est 100 % RAM/purgée, donc `exit_role()` échouerait si la session contient
/// des messages. On vide donc le rôle directement, que la session existe ou non,
/// pour garantir l'état « role + agent simultané » interdit.
pub fn clear_role_for_dev(config: &AppContext) {
    let mut cfg = config.conversation.write();
    cfg.role = None;
    if let Some(session) = cfg.session.as_mut() {
        session.clear_role();
    }
}

/// Enregistre le pilote actif de la phase courante (étape 47) : exposé au
/// prompt du REPL via la variable `dev_pilot` (ex. `[DEV/%specifier%]`).
pub fn set_dev_pilot(config: &AppContext, pilot: &str) {
    dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
    // P6 : à chaque changement de pilote, on recharge la surcharge agent
    // (model + température + top_p) associée.
    load_pilot_agent_override(config, pilot);
}

/// P6 : charge la surcharge `~/.config/penpen/agents/%role%/config.yaml` du
/// pilote actif et stocke `model` / `temperature` / `top_p` résolus sur
/// `Conversation` (`dev_pilot_model`, `dev_pilot_temperature`, `dev_pilot_top_p`).
/// Sans surcharge (fichier absent), les champs sont remis à `None`.
pub fn load_pilot_agent_override(config: &AppContext, pilot: &str) {
    use crate::chat::AgentConfig;
    let path = crate::config::paths::agent_config_file(pilot);
    let agent_config = if path.exists() {
        AgentConfig::load(&path).ok()
    } else {
        None
    };
    let mut cfg = config.conversation.write();
    dev_state_mut(&mut cfg).pilot_model = agent_config.as_ref().and_then(|c| c.model_id.clone());
    dev_state_mut(&mut cfg).pilot_temperature = agent_config.as_ref().and_then(|c| c.temperature);
    dev_state_mut(&mut cfg).pilot_top_p = agent_config.as_ref().and_then(|c| c.top_p);
}

/// C59 : force `stream = true` UNIQUEMENT en mode DEV (jamais globalement),
/// même si la config utilisateur a `stream: false`, afin que pilotes et
/// sous-agents affichent leurs réponses en live via `render_stream`.
pub(crate) fn force_stream_in_dev(config: &AppContext) {
    let cfg = config.conversation.write();
    if cfg.working_mode.is_dev() {
        cfg.settings.run.write().stream = true;
    }
}

/// Applique le bootstrap : si l'utilisateur revient en CHAT, bascule le mode.
pub async fn enter_dev_mode(config: &AppContext) -> Result<()> {
    match bootstrap_dev().await? {
        BootstrapOutcome::Initialized => {
            config
                .conversation
                .write()
                .set_working_mode(WorkingMode::Dev)?;
            // Quitte proprement une éventuelle session CHAT active : en DEV il
            // ne doit rester que des sessions pilotes 100 % RAM (exit_session
            // force save_session=false en mode Dev, aucune proposition de
            // sauvegarde car working_mode n'est pas Repl).
            config.conversation.write().exit_session()?;
            // C59 : streaming effectif des réponses des agents en DEV.
            force_stream_in_dev(config);
            // Reset du compteur tokens/coût harnais UNIQUEMENT à l'init d'un
            // nouveau projet — pas en reprise (BootstrapOutcome::Resumed),
            // sinon le cumul `harness_usage` est perdu à chaque `:dev`.
            dev_state_mut(&mut config.conversation.write()).usage =
                crate::chat::TokenUsage::default();
            clear_role_for_dev(config);
            // Intégrité du blackboard à l'entrée en DEV (point 3).
            let dir = crate::harness::project_harness_dir()?;
            let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
            for f in &tampered {
                println!("⚠ Blackboard modifié hors harnais : `{f}` — verrous réinitialisés.");
            }
            // Étape 47 : le prompt reflète le pilote de la phase courante dès
            // l'entrée en DEV — en cas de reprise, la phase est déduite de
            // `state.yaml` (table de vérité) et affichée.
            let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
            let phase = crate::harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())
                .unwrap_or(crate::harness::state::Phase::Phase1Spec);
            set_dev_pilot(config, phase.pilot());
            // P6 : surcharge agent du pilote de phase au démarrage.
            load_pilot_agent_override(config, phase.pilot());
            if phase == crate::harness::state::Phase::Phase1Spec {
                println!("✓ Mode DEV actif. Phase 1 (Spec) démarrée.");
            } else {
                println!(
                    "✓ Mode DEV actif. Reprise phase {} — pilote {}.",
                    phase.as_str(),
                    phase.pilot()
                );
            }
        }
        BootstrapOutcome::Resumed => {
            config
                .conversation
                .write()
                .set_working_mode(WorkingMode::Dev)?;
            // Idem : aucune session CHAT active ne doit persister en DEV.
            config.conversation.write().exit_session()?;
            // C59 : idem branche reprise — streaming forcé en DEV uniquement.
            force_stream_in_dev(config);
            // Reprise : `harness_usage` conservé (pas de reset).
            clear_role_for_dev(config);
            let dir = crate::harness::project_harness_dir()?;
            let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
            for f in &tampered {
                println!("⚠ Blackboard modifié hors harnais : `{f}` — verrous réinitialisés.");
            }
            let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
            let phase = crate::harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())
                .unwrap_or(crate::harness::state::Phase::Phase1Spec);
            set_dev_pilot(config, phase.pilot());
            // P6 : surcharge agent du pilote de phase à la reprise.
            load_pilot_agent_override(config, phase.pilot());
            println!(
                "✓ Mode DEV actif. Reprise phase {} — pilote {}.",
                phase.as_str(),
                phase.pilot()
            );
        }
        BootstrapOutcome::BackToChat => {
            config
                .conversation
                .write()
                .set_working_mode(WorkingMode::Repl)?;
        }
    }
    Ok(())
}

// --- Blackboard ---

/// Construit le contenu Markdown pur d'un fichier du Blackboard : corps du
/// template embarqué (privé de son propre bloc d'état s'il en a un). Le
/// état des verrous vit désormais dans `state.yaml`.
pub fn blackboard_file_content(template_name: &str, _état: &str) -> Result<String> {
    let template = blackboard_template(template_name)
        .with_context(|| format!("Unknown blackboard template `{template_name}`"))?;
    Ok(strip_leading_delimiter(template).to_string())
}

/// Supprime le bloc d'état `--- ... ---` en tête de fichier, s'il existe.
fn strip_leading_delimiter(text: &str) -> &str {
    let trimmed = text.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---")
        && let Some(end) = rest.find("\n---")
    {
        return rest[end + 4..].trim_start_matches('\n');
    }
    trimmed
}

/// Initialise le Blackboard dans `dir` (backlog étape 18, correction C1 +
/// C91) : seul `specs.yaml` (template `objectives: []`) est créé au démarrage
/// (Phase 1, `specs.md` supprimé du blackboard) et `state.yaml` est créé avec
/// l'état par défaut (`specs: {status: DRAFT, base_branch: <base>}`, lock
/// `specs` attaché à `specs.yaml`). Chaque autre fichier est créé à l'entrée
/// de sa phase via [`ensure_blackboard_file`].
pub fn init_blackboard(dir: &Path, base_branch: &str) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    // C79 : dossier `explorations/` créé à l'init (vide ; vidé à chaque
    // changement de phase/tâche via `clear_explorations`).
    create_dir_all(dir.join("explorations"))
        .with_context(|| format!("Unable to create `{}`", dir.join("explorations").display()))?;
    // C91 : specs.yaml (template `objectives: []`) créé à l'init.
    crate::harness::specs::ensure_specs_file(dir)?;
    crate::harness::state::update_state_typed(
        dir,
        "specs.yaml",
        &[("status", "DRAFT"), ("base_branch", base_branch)],
    )?;
    Ok(())
}

/// Crée le fichier Blackboard `file` dans `dir` (Markdown pur) avec son état
/// par défaut dans `state.yaml` s'il n'existe pas encore (correction C1 :
/// création par phase). Retourne `true` si le fichier a été créé.
pub fn ensure_blackboard_file(dir: &Path, file: &str) -> Result<bool> {
    let path = dir.join(file);
    if path.exists() {
        return Ok(false);
    }
    let Some(fm) = crate::harness::state::default_state(file) else {
        bail!("Pas d'état par défaut pour `{file}`");
    };
    let template = file.strip_suffix(".md").unwrap_or(file);
    let content = blackboard_file_content(template, fm)?;
    write(&path, content).with_context(|| format!("Unable to write `{}`", path.display()))?;
    // Enregistre l'état par défaut dans state.yaml.
    let pairs: Vec<(&str, &str)> = fm
        .lines()
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim(), v.trim())))
        .collect();
    crate::harness::state::update_state_typed(dir, file, &pairs)?;
    Ok(true)
}

// --- Verrous d'état & commandes de phase (backlog partie D, étapes 22-24) ---
// La lecture/écriture de l'état est déléguée au module strict
// `crate::harness::state` (read_state_file / update_state_typed).

/// Message de kickoff de chaque phase (spec section 2).
pub fn phase_kickoff(phase: &str) -> &'static str {
    match phase {
        "specs" => {
            "Depuis `specs.yaml` (`DRAFT`) sur le blackboard, invite l'utilisateur à formuler son idée et affine-la avec lui jusqu'à obtenir une spec complète et vérifiable, que tu écris dans `specs.yaml` via `add_spec`/`update_spec`."
        }
        "audit" => {
            "Depuis `specs.yaml` (`LOCKED`) sur le blackboard, confronte la spec au dépôt réel et rends ton verdict dans `audit.md`."
        }
        "plan" => {
            "Depuis `specs.yaml` (`LOCKED`) et `architecture.md` sur le blackboard, fais produire le découpage en tâches `T-x` dans `backlog.yaml` (via `dispatch_backlogger` + `add_task`, champ `covers` obligatoire) et valide sa couverture des objectifs de `specs.yaml` avant `finish_backlog` (qui exige `backlog: APPROVED` + `architecture: APPROVED` + backlog non vide + `specs: LOCKED` + `gate: APPROVED` pour passer en Phase 4)."
        }
        "exec" => {
            "Depuis `backlog.yaml` (`APPROVED`) sur le blackboard, enchaîne les tâches `pending` dans l'ordre via `%dev%` jusqu'à épuisement du backlog."
        }
        "review" => {
            "Depuis `specs.yaml` et le diff de la branche `penpen`, évalue la conformité et rends ton verdict dans `review.md`."
        }
        _ => "",
    }
}

/// Nombre de commits de `penpen` au-delà de `base` dans le dépôt `repo`
/// (`git -C <repo> rev-list --count <base>..penpen`). Retourne 0 si la
/// branche `penpen` n'existe pas ou si la commande échoue.
fn rev_list_count_beyond(repo: &Path, base: &str) -> u64 {
    let range = format!("{base}..{PENPEN_BRANCH}");
    let (ok, stdout, _) = git(&["-C", &repo.to_string_lossy(), "rev-list", "--count", &range])
        .unwrap_or((false, String::new(), String::new()));
    if !ok {
        return 0;
    }
    stdout.trim().parse::<u64>().unwrap_or(0)
}

/// `true` si la branche `penpen` contient des commits au-delà de la
/// `base_branch` déclarée dans `state.yaml` (clé `specs.base_branch`)
/// (backlog étape 45 : détection des commits produits par la Phase 4).
pub fn penpen_has_phase4_commits(harness_dir: &Path) -> Result<bool> {
    let fm = read_state_file(harness_dir, "specs.yaml")?;
    let base = fm
        .iter()
        .find(|(k, _)| k == "base_branch")
        .map(|(_, v)| v.clone())
        .with_context(|| "Missing `base_branch` in `state.yaml` (specs)".to_string())?;
    let cwd = env::current_dir().context("Unable to read current directory")?;
    Ok(rev_list_count_beyond(&cwd, &base) > 0)
}

/// Applique les transitions de verrous d'état d'une commande de phase
/// (backlog étape 23). Retourne le nom de la phase activée.
pub fn apply_phase_command(phase: &str) -> Result<()> {
    let dir = project_harness_dir()?;
    // Intégrité du blackboard avant toute transition (point 3).
    let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
    for f in &tampered {
        println!("⚠ Blackboard modifié hors harnais : `{f}` — verrous réinitialisés.");
    }
    let specs = dir.join("specs.yaml");
    if !specs.exists() {
        bail!(
            "Blackboard non initialisé (`{}` manquant). Entrez d'abord en mode DEV.",
            specs.display()
        );
    }
    // Étape 5 : avant de changer de phase, on détruit la session persistante
    // de l'ancienne phase (fichier `<phase>.yaml` + `pilot_session = None`),
    // pour qu'un retour ultérieur sur cette phase démarre une session neuve.
    if let Ok(old_phase) = crate::harness::state::current_phase(&dir)
        && let Some(name) = crate::harness::pilot_session::phase_session_name(old_phase)
    {
        let _ = crate::harness::pilot_session::delete_pilot_session(&dir, name);
        // Étape 9 : on détruit aussi les sessions persistantes des
        // sous-agents de l'ancienne phase (sous-répertoire `<phase>/`).
        let _ = crate::harness::pilot_session::delete_subagent_sessions_for_phase(&dir, name);
    }
    // Correction C1 : création du fichier de la phase à son entrée.
    let phase_files: &[&str] = match phase {
        "specs" => &[],
        "audit" => &["audit.md"],
        "plan" => &["backlog.yaml", "architecture.md"],
        "exec" => &["fix.md"],
        "review" => &["review.md"],
        other => bail!("Unknown phase command `:{other}`"),
    };
    for f in phase_files {
        if f.ends_with(".yaml") {
            crate::harness::backlog::ensure_backlog_file(&dir)?;
        } else {
            ensure_blackboard_file(&dir, f)?;
        }
    }
    // C79 : à chaque transition de phase, on vide le buffer explorations/.
    crate::harness::blackboard::clear_explorations(&dir);
    let update = |path: &Path, updates: &[(&str, &str)]| -> Result<()> {
        update_state_typed(
            path.parent().unwrap_or(Path::new(".")),
            &path.file_name().unwrap_or_default().to_string_lossy(),
            updates,
        )
    };
    let update_if_exists = |path: &Path, updates: &[(&str, &str)]| -> Result<()> {
        if path.exists() {
            update(path, updates)?;
        }
        Ok(())
    };
    match phase {
        "specs" => {
            update(&specs, &[("status", "DRAFT")])?;
            update_if_exists(
                &dir.join("audit.md"),
                &[("gate", "PENDING"), ("verdict", "PENDING")],
            )?;
            update_if_exists(&dir.join("backlog.yaml"), &[("status", "DRAFT")])?;
            update_if_exists(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        "audit" => {
            update(&specs, &[("status", "LOCKED")])?;
            update(
                &dir.join("audit.md"),
                &[("verdict", "PENDING"), ("gate", "PENDING")],
            )?;
        }
        "plan" => {
            // C10 : on quitte la Phase 1 — specs.md est verrouillé.
            update(&specs, &[("status", "LOCKED")])?;
            update_if_exists(&dir.join("audit.md"), &[("gate", "APPROVED")])?;
            update(&dir.join("backlog.yaml"), &[("status", "DRAFT")])?;
            update_if_exists(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        "exec" => {
            // C40 : plus de forçage — les guards `:exec` (repl/mod.rs)
            // exigent déjà specs.md présent et backlog APPROVED.
        }
        "review" => {
            // C10 : on quitte la Phase 1 — specs.md est verrouillé.
            update(&specs, &[("status", "LOCKED")])?;
            update(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        _ => unreachable!(),
    }
    // Mémorise la phase explicitement activée (surcharge de la déduction,
    // ex. review après épuisement du backlog).
    crate::harness::state::set_active_phase(&dir, phase)?;
    Ok(())
}

/// `:reload [timestamp]` (backlog étape 24) : reprise depuis une archive.
pub async fn reload_archive(config: &AppContext, ts_arg: Option<&str>) -> Result<()> {
    let dir = project_harness_dir()?;
    let archive_root = dir.join("archive");
    let ts = match ts_arg {
        Some(t) => t.to_string(),
        None => {
            let mut entries: Vec<String> = Vec::new();
            if archive_root.exists() {
                for e in std::fs::read_dir(&archive_root)? {
                    let e = e?;
                    if e.path().is_dir()
                        && let Some(name) = e.file_name().to_str()
                    {
                        entries.push(name.to_string());
                    }
                }
            }
            entries.sort();
            entries.reverse();
            match select_menu("Archives disponibles :", entries.clone()) {
                Some(i) => entries[i].clone(),
                None => bail!("Rechargement annulé."),
            }
        }
    };
    let src = archive_root.join(&ts);
    if !src.join("specs.yaml").exists() {
        bail!(
            "Archive `{ts}` incomplète : `specs.yaml` manquant dans `{}`",
            src.display()
        );
    }
    // Working tree propre requis AVANT toute mutation (étape 46) : aucune
    // copie, purge RAM ou changement de mode ne doit avoir lieu si sale.
    if is_git_dirty()? {
        bail!("Working tree Git sale : commit ou stash avant `:reload`.");
    }
    // Étape 48 : intégrité Git vérifiée avant toute reprise depuis archive.
    ensure_git_integrity(&dir)?;
    // Confirmation si une session active existe déjà à la racine.
    if dir.join("specs.yaml").exists() {
        match confirm("Archiver la session courante avant de recharger ?", false) {
            Some(true) => {
                let dest = archive_dir(&timestamp())?;
                create_dir_all(&dest)?;
                for name in crate::harness::state::BLACKBOARD_FILES {
                    let from = dir.join(name);
                    if from.exists() {
                        std::fs::copy(from, dest.join(name))?;
                    }
                }
                // C57b : backlog.yaml copié avec le blackboard.
                let backlog_from = dir.join(crate::harness::backlog::BACKLOG_FILE);
                if backlog_from.exists() {
                    std::fs::copy(
                        backlog_from,
                        dest.join(crate::harness::backlog::BACKLOG_FILE),
                    )?;
                }
                let state_from = crate::harness::state::state_path(&dir);
                if state_from.exists() {
                    std::fs::copy(state_from, dest.join("state.yaml"))?;
                }
                // C58 : activity.csv copié avec le blackboard.
                let activity_from = dir.join(crate::harness::activity::ACTIVITY_FILE);
                if activity_from.exists() {
                    std::fs::copy(
                        activity_from,
                        dest.join(crate::harness::activity::ACTIVITY_FILE),
                    )?;
                }
            }
            _ => bail!("Rechargement annulé."),
        }
    }
    // Purge RAM complète (étape 40) + copie des 8 fichiers vers la racine
    // harness : la reprise se base uniquement sur le Blackboard.
    crate::harness::routing::purge_ram(config)?;
    create_dir_all(&dir)?;
    for name in crate::harness::state::BLACKBOARD_FILES {
        let from = src.join(name);
        if from.exists() {
            std::fs::copy(from, dir.join(name))
                .with_context(|| format!("Unable to copy `{name}` from archive"))?;
        }
    }
    // C57b : backlog.yaml rechargé depuis l'archive.
    let backlog_from = src.join(crate::harness::backlog::BACKLOG_FILE);
    if backlog_from.exists() {
        std::fs::copy(
            backlog_from,
            dir.join(crate::harness::backlog::BACKLOG_FILE),
        )
        .with_context(|| "Unable to copy `backlog.yaml` from archive".to_string())?;
    }
    let state_from = src.join("state.yaml");
    if state_from.exists() {
        std::fs::copy(state_from, crate::harness::state::state_path(&dir))
            .with_context(|| "Unable to copy `state.yaml` from archive".to_string())?;
    }
    // C58 : activity.csv rechargé depuis l'archive + événement `reload`.
    let activity_from = src.join(crate::harness::activity::ACTIVITY_FILE);
    if activity_from.exists() {
        std::fs::copy(
            &activity_from,
            dir.join(crate::harness::activity::ACTIVITY_FILE),
        )
        .with_context(|| "Unable to copy `activity.csv` from archive".to_string())?;
    }
    crate::harness::activity::log_event(
        &config.settings.harness,
        dev_state(&config.conversation.read())
            .pilot
            .as_deref()
            .unwrap_or(""),
        "reload",
        "",
        &format!("reprise depuis l'archive `{ts}`"),
        "",
        0,
        0,
        0,
        0.0,
    );
    // Passage en DEV.
    config
        .conversation
        .write()
        .set_working_mode(WorkingMode::Dev)?;
    clear_role_for_dev(config);
    // Étape 47 : hydratation du pilote de phase depuis state.yaml.
    if let Ok(phase) = crate::harness::state::current_phase(&dir) {
        set_dev_pilot(config, phase.pilot());
    }
    // Checkout de la branche enregistrée (erreur explicite si absente, Q11).
    read_state_file(&dir, "specs.yaml")?;
    let target = PENPEN_BRANCH;
    if !git_ok(&[
        "show-ref",
        "--verify",
        "--quiet",
        &format!("refs/heads/{target}"),
    ])
    .unwrap_or(false)
    {
        bail!(
            "La branche `{target}` enregistrée dans l'archive n'existe plus localement : aucune reprise possible (pas de fallback sur base_branch)."
        );
    }
    git(&["checkout", target])?;
    println!("✓ Reprise depuis l'archive `{ts}` (branche `{target}`).");
    // Hook d'hydratation à froid (partie F) : la déduction de phase sera branchée ici.
    if let Ok(phase) = crate::harness::state::current_phase(&dir) {
        println!(
            "(Hydratation à froid : reprise phase {} — pilote {}.)",
            phase.as_str(),
            phase.pilot()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AppContext, CWD_TEST_LOCK, PENPEN_BRANCH, Path, PathBuf, Result, WorkingMode,
        angular_commit_message, apply_orphan_session_choice_in, apply_phase_command, bail,
        blackboard_file_content, clear_role_for_dev, commit_type_for_summary, create_dir_all,
        current_repo_fingerprint, ensure_blackboard_file, force_stream_in_dev, git_commit_task,
        init_blackboard, penpen_has_phase4_commits, phase_kickoff, project_harness_dir,
        project_name, read_state_file, reload_archive, rev_list_count_beyond,
        sanitize_commit_subject, strip_leading_delimiter, timestamp, update_state_typed,
        verify_git_integrity, write, CommitType,
    };
    use crate::utils::run_command_with_output;

    use crate::config::paths;
    use std::env;

    #[test]
    fn project_name_sanitizes_example() {
        assert_eq!(project_name("My Project!.git"), "my-project-git");
    }

    #[test]
    fn project_name_transliterates_accents() {
        assert_eq!(project_name("café"), "cafe");
        assert_eq!(project_name("Élève à çù"), "eleve-a-cu");
    }

    #[test]
    fn project_name_fuses_and_trims_dashes() {
        assert_eq!(project_name("--a--b--"), "a-b");
        assert_eq!(project_name("a   b"), "a-b");
    }

    #[test]
    fn project_name_default_when_empty() {
        assert_eq!(project_name(""), "default");
        assert_eq!(project_name("!!!"), "default");
        assert_eq!(project_name("---"), "default");
    }

    #[test]
    fn commit_type_for_summary_detects_nature_of_work() {
        assert_eq!(commit_type_for_summary("Ajoute les tests unitaires"), CommitType::Test);
        assert_eq!(commit_type_for_summary("cargo test passe enfin"), CommitType::Test);
        assert_eq!(commit_type_for_summary("Corrige le bug du parseur"), CommitType::Fix);
        assert_eq!(commit_type_for_summary("Refactor du module harness"), CommitType::Refactor);
        assert_eq!(commit_type_for_summary("Met à jour le README"), CommitType::Docs);
        assert_eq!(commit_type_for_summary("Chore: bump des dépendances"), CommitType::Chore);
        assert_eq!(commit_type_for_summary("Implémente le flag --x"), CommitType::Feat);
    }

    #[test]
    fn sanitize_commit_subject_collapses_and_truncates() {
        assert_eq!(sanitize_commit_subject("  ligne1\n  ligne2  "), "ligne1 ligne2");
        assert_eq!(sanitize_commit_subject("   "), "tâche terminée");
        let long = "a ".repeat(100);
        let s = sanitize_commit_subject(&long);
        assert!(s.len() <= 72, "subject truncated to 72: {s:?}");
        assert!(!s.ends_with(' '), "no trailing space: {s:?}");
    }

    #[test]
    fn angular_commit_message_format_type_scope_subject() {
        assert_eq!(
            angular_commit_message(CommitType::Feat, "T-1", "Ajoute le flag --x"),
            "feat(T-1): Ajoute le flag --x"
        );
        assert_eq!(
            angular_commit_message(CommitType::Test, "T-2", "Ajoute les tests du parseur"),
            "test(T-2): Ajoute les tests du parseur"
        );
    }

    #[test]
    fn git_commit_task_produces_angular_message_in_real_repo() {
        let root = env::temp_dir().join(format!(
            "penpen-angular-commit-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = root.join("repo");
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), "a").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);

        // Tree propre -> aucun commit.
        let (created, log) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let created = git_commit_task("T-9", "Ajoute la fonctionnalité X").unwrap();
            let log = run_command_with_output("git", &["log", "--oneline"], None)
                .unwrap()
                .1;
            env::set_current_dir(cwd).unwrap();
            (created, log)
        };
        assert!(!created, "clean tree must not commit");
        assert!(!log.contains("feat(T-9)"), "no commit on clean tree: {log}");

        // Tree dirty -> commit Angular avec le résumé nettoyé.
        write(repo.join("g.txt"), "work").unwrap();
        let (created, log) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let created = git_commit_task("T-9", "Corrige le bug du parseur\nAjout des tests").unwrap();
            let log = run_command_with_output("git", &["log", "--oneline", "-1"], None)
                .unwrap()
                .1;
            env::set_current_dir(cwd).unwrap();
            (created, log)
        };
        assert!(created, "dirty tree must commit");
        assert!(
            log.contains("test(T-9): Corrige le bug du parseur Ajout des tests"),
            "angular commit expected: {log}"
        );
        assert!(!log.contains("penpen("), "no legacy prefix: {log}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn timestamp_format_is_compact_iso() {
        let ts = timestamp();
        let re = fancy_regex::Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}$").unwrap();
        assert!(re.is_match(&ts).unwrap(), "bad timestamp: {ts}");
    }

    #[test]
    fn harness_dir_env_override() {
        unsafe { env::set_var("PENPEN_HARNESS_DIR", "/tmp/penpen-harness-test") };
        assert_eq!(
            paths::harness_dir(),
            PathBuf::from("/tmp/penpen-harness-test")
        );
        assert_eq!(
            paths::harness_project_dir("my-proj"),
            PathBuf::from("/tmp/penpen-harness-test/my-proj")
        );
        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
    }

    #[test]
    fn strip_leading_delimiter_removes_yaml_block() {
        let input = "---\nstatus: DRAFT\n---\n\n# Titre\n";
        assert_eq!(strip_leading_delimiter(input), "# Titre\n");
        assert_eq!(strip_leading_delimiter("# Sans état\n"), "# Sans état\n");
    }

    #[test]
    fn blackboard_contents_are_pure_markdown() {
        let audit = blackboard_file_content("audit", "verdict: PENDING\ngate: PENDING").unwrap();
        assert!(!audit.starts_with("---\n"));

        let review = blackboard_file_content("review", "verdict: PENDING").unwrap();
        assert!(!review.starts_with("---\n"));
    }

    #[test]
    fn init_blackboard_writes_only_specs_yaml_and_state_yaml() {
        // C91 : seul specs.yaml est créé au démarrage + state.yaml (specs.md
        // supprimé du blackboard).
        let dir = env::temp_dir().join(format!("penpen-bb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init_blackboard(&dir, "main").unwrap();
        assert!(
            !dir.join("specs.md").exists(),
            "specs.md ne doit plus exister après init (C91)"
        );
        assert!(
            crate::harness::state::state_path(&dir).exists(),
            "state.yaml créé à l'init"
        );
        let fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(fm.contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(fm.contains(&("base_branch".to_string(), "main".to_string())));
        for name in [
            "audit.md",
            "review.md",
            "exploration.md",
            "fix.md",
            "architecture.md",
        ] {
            assert!(
                !dir.join(name).exists(),
                "{name} ne doit pas exister après init (C1)"
            );
        }
        // C79 : le dossier explorations/ est créé à l'init (vide).
        assert!(
            dir.join("explorations").is_dir(),
            "explorations/ créé à l'init (C79)"
        );
        assert_eq!(
            std::fs::read_dir(dir.join("explorations")).unwrap().count(),
            0
        );
        // C91 : specs.yaml créé à l'init avec le template vide.
        let specs_yaml = std::fs::read_to_string(dir.join("specs.yaml")).unwrap();
        assert!(
            specs_yaml.contains("objectives: []"),
            "specs.yaml template vide: {specs_yaml}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_blackboard_file_creates_with_default_state() {
        // Correction C1 : création par phase, état par défaut dans state.yaml.
        let dir = env::temp_dir().join(format!(
            "penpen-bb-ensure-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        init_blackboard(&dir, "main").unwrap();
        assert!(ensure_blackboard_file(&dir, "audit.md").unwrap());
        assert!(
            !ensure_blackboard_file(&dir, "audit.md").unwrap(),
            "déjà créé"
        );
        let audit = std::fs::read_to_string(dir.join("audit.md")).unwrap();
        assert!(
            !audit.contains("---"),
            "audit.md est du Markdown pur: {audit}"
        );
        let fm = read_state_file(&dir, "audit.md").unwrap();
        assert!(fm.contains(&("verdict".to_string(), "PENDING".to_string())));
        assert!(fm.contains(&("gate".to_string(), "PENDING".to_string())));
        assert!(ensure_blackboard_file(&dir, "review.md").unwrap());
        assert!(
            read_state_file(&dir, "review.md")
                .unwrap()
                .contains(&("verdict".to_string(), "PENDING".to_string()))
        );
        assert!(
            ensure_blackboard_file(&dir, "exploration.md").is_err(),
            "exploration.md n'est plus un fichier blackboard (C79)"
        );
        assert!(ensure_blackboard_file(&dir, "fix.md").unwrap());
        assert!(ensure_blackboard_file(&dir, "architecture.md").unwrap());
        assert!(
            read_state_file(&dir, "architecture.md")
                .unwrap()
                .contains(&("status".to_string(), "DRAFT".to_string()))
        );
        assert!(ensure_blackboard_file(&dir, "nope.md").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_blackboard_then_current_phase_has_no_error() {
        // Correction C1 : current_phase fonctionne sur un blackboard frais
        // (seul specs.md existe ; les autres fichiers ont un état
        // par défaut implicite PENDING/DRAFT).
        let dir = env::temp_dir().join(format!(
            "penpen-bb-phase-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        init_blackboard(&dir, "main").unwrap();
        let phase = crate::harness::state::current_phase(&dir).unwrap();
        assert_eq!(phase, crate::harness::state::Phase::Phase1Spec);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_read_update_preserves_body() {
        let dir = env::temp_dir().join(format!(
            "penpen-fm-test-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        create_dir_all(&dir).unwrap();
        let f = dir.join("specs.yaml");
        write(&f, "objectives: []\n").unwrap();
        update_state_typed(
            &dir,
            "specs.yaml",
            &[("status", "DRAFT"), ("base_branch", "main")],
        )
        .unwrap();

        let fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert_eq!(
            fm,
            vec![
                ("status".to_string(), "DRAFT".to_string()),
                ("base_branch".to_string(), "main".to_string()),
            ]
        );

        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        let content = std::fs::read_to_string(&f).unwrap();
        assert_eq!(content, "objectives: []\n", "le corps est inchangé");
        let fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "status LOCKED dans state.yaml"
        );
        assert!(
            fm.contains(&("base_branch".to_string(), "main".to_string())),
            "base_branch préservé"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_kickoffs_are_defined_for_all_phases() {
        for p in ["specs", "audit", "plan", "exec", "review"] {
            assert!(!phase_kickoff(p).is_empty(), "missing kickoff for {p}");
        }
        assert!(phase_kickoff("nope").is_empty());
    }

    #[test]
    fn force_stream_in_dev_sets_stream_only_in_dev_mode() {
        // C59 : `stream` forcé à true en DEV, même si la config utilisateur
        // avait `stream: false` ; hors DEV, la valeur utilisateur est conservée.
        let config: AppContext = AppContext::default();

        // Hors DEV (Repl) : stream=false conservé.
        config.settings.run.write().stream = false;
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Repl)
            .unwrap();
        force_stream_in_dev(&config);
        assert!(
            !config.settings.run.read().stream,
            "stream ne doit pas être forcé hors DEV"
        );

        // En DEV : stream forcé à true.
        config.settings.run.write().stream = false;
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Dev)
            .unwrap();
        force_stream_in_dev(&config);
        assert!(
            config.settings.run.read().stream,
            "stream doit être forcé à true en DEV"
        );
    }

    #[test]
    fn clear_role_for_dev_drops_active_role_on_dev_entry() {
        // Étape 43 : un rôle actif (ex. `default` via prelude) ne doit pas
        // survivre à l'entrée en mode DEV ni au démarrage d'un pilote.
        use crate::chat::StateFlags;

        let config: AppContext = AppContext::default();
        let role = crate::chat::Role::new("default", "Tu es le rôle default");
        config.conversation.write().use_role_obj(role).unwrap();
        assert!(
            config
                .conversation
                .read()
                .state()
                .contains(StateFlags::ROLE)
        );
        assert_eq!(config.conversation.read().extract_role().name(), "default");

        // Simulation de l'entrée en DEV (enter_dev_mode / reload_archive).
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Dev)
            .unwrap();
        clear_role_for_dev(&config);

        let state = config.conversation.read().state();
        assert!(
            !state.contains(StateFlags::ROLE),
            "ROLE flag must be gone: {state:?}"
        );
        assert!(state.contains(StateFlags::DEV));
        assert_ne!(config.conversation.read().extract_role().name(), "default");
    }

    /// Variante testable de `apply_phase_command` sur un dossier explicite
    /// (évite la dépendance à la env var globale PENPEN_HARNESS_DIR, source de
    /// flakiness en tests parallèles).
    fn apply_phase_command_in(dir: &Path, phase: &str) -> Result<()> {
        let specs = dir.join("specs.yaml");
        if !specs.exists() {
            bail!(
                "Blackboard non initialisé (`{}` manquant).",
                specs.display()
            );
        }
        let phase_files: &[&str] = match phase {
            "specs" => &[],
            "audit" => &["audit.md"],
            "plan" => &["backlog.yaml", "architecture.md"],
            "exec" => &["fix.md"],
            "review" => &["review.md"],
            other => bail!("Unknown phase command `:{other}`"),
        };
        for f in phase_files {
            if f.ends_with(".yaml") {
                crate::harness::backlog::ensure_backlog_file(dir)?;
            } else {
                ensure_blackboard_file(dir, f)?;
            }
        }
        // C79 : transition de phase -> buffer explorations/ vidé.
        crate::harness::blackboard::clear_explorations(dir);
        let update = |file: &str, updates: &[(&str, &str)]| -> Result<()> {
            update_state_typed(dir, file, updates)
        };
        let update_if_exists = |file: &str, updates: &[(&str, &str)]| -> Result<()> {
            if dir.join(file).exists() {
                update(file, updates)?;
            }
            Ok(())
        };
        match phase {
            "specs" => {
                update("specs.yaml", &[("status", "DRAFT")])?;
                update_if_exists("audit.md", &[("gate", "PENDING"), ("verdict", "PENDING")])?;
                update_if_exists("backlog.yaml", &[("status", "DRAFT")])?;
                update_if_exists("review.md", &[("verdict", "PENDING")])?;
            }
            "audit" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("audit.md", &[("verdict", "PENDING"), ("gate", "PENDING")])?;
            }
            "plan" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update_if_exists("audit.md", &[("gate", "APPROVED")])?;
                update("backlog.yaml", &[("status", "DRAFT")])?;
                update_if_exists("review.md", &[("verdict", "PENDING")])?;
            }
            "exec" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("backlog.yaml", &[("status", "APPROVED")])?;
            }
            "review" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("review.md", &[("verdict", "PENDING")])?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    #[test]
    fn apply_phase_command_deletes_subagent_sessions_of_old_phase() {
        // Étape 9 : apply_phase_command supprime le sous-répertoire
        // `pilot_sessions/<old_phase>/` des sessions de sous-agents.
        let root = env::temp_dir().join(format!(
            "penpen-phase-subagent-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("bb");
        init_blackboard(&dir, "main").unwrap();
        let session = crate::chat::session::Session::default();
        crate::harness::pilot_session::save_subagent_session(&dir, "specs", "explorer", &session)
            .unwrap();
        crate::harness::pilot_session::save_subagent_session(&dir, "specs", "dev", &session)
            .unwrap();
        let subdir = dir.join("pilot_sessions").join("specs");
        assert!(subdir.is_dir());

        // Transition de phase réelle via apply_phase_command (cwd placé dans
        // le projet pour que project_harness_dir() pointe sur `dir`).
        let prev = std::env::var("PENPEN_HARNESS_DIR").ok();
        unsafe { std::env::set_var("PENPEN_HARNESS_DIR", &root) };
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(&dir).unwrap();
        let result = apply_phase_command("audit");
        env::set_current_dir(cwd).unwrap();
        match prev {
            Some(v) => unsafe { std::env::set_var("PENPEN_HARNESS_DIR", v) },
            None => unsafe { std::env::remove_var("PENPEN_HARNESS_DIR") },
        }
        result.unwrap();
        assert!(
            !subdir.exists(),
            "sous-répertoire <phase>/ supprimé au changement de phase"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_phase_command_audit_locks_spec_and_resets_audit() {
        let root = env::temp_dir().join(format!(
            "penpen-phase-test-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("bb");
        init_blackboard(&dir, "main").unwrap();

        apply_phase_command_in(&dir, "audit").unwrap();
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must be LOCKED: {spec_fm:?}"
        );
        // C1 : audit.md créé à l'entrée de la phase.
        let audit_fm = read_state_file(&dir, "audit.md").unwrap();
        assert!(
            audit_fm.contains(&("verdict".to_string(), "PENDING".to_string()))
                && audit_fm.contains(&("gate".to_string(), "PENDING".to_string()))
        );
        assert!(
            !dir.join("exploration.md").exists(),
            "exploration.md n'est plus créé (C79 : dossier explorations/)"
        );

        apply_phase_command_in(&dir, "plan").unwrap();
        assert!(
            dir.join("backlog.yaml").exists(),
            "backlog.yaml créé en Phase 3 (C1)"
        );
        // C10 : quitter la Phase 1 verrouille specs.md.
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must be LOCKED after :plan: {spec_fm:?}"
        );
        apply_phase_command_in(&dir, "exec").unwrap();
        let backlog_fm = read_state_file(&dir, "backlog.yaml").unwrap();
        assert!(
            backlog_fm.contains(&("status".to_string(), "APPROVED".to_string())),
            "backlog must be APPROVED: {backlog_fm:?}"
        );

        // C79 : chaque transition de phase vide le buffer explorations/.
        let expl = dir.join("explorations");
        std::fs::create_dir_all(&expl).unwrap();
        std::fs::write(expl.join("q1.md"), "réponse").unwrap();
        apply_phase_command_in(&dir, "review").unwrap();
        assert!(expl.is_dir());
        assert_eq!(
            std::fs::read_dir(&expl).unwrap().count(),
            0,
            "explorations/ vidé à la transition de phase (C79)"
        );
        assert!(dir.join("fix.md").exists(), "fix.md créé en Phase 4 (C1)");

        apply_phase_command_in(&dir, "review").unwrap();
        assert!(
            dir.join("review.md").exists(),
            "review.md créé en Phase 5 (C1)"
        );
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must stay LOCKED after :review: {spec_fm:?}"
        );
        apply_phase_command_in(&dir, "specs").unwrap();
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(spec_fm.contains(&("status".to_string(), "DRAFT".to_string())));
        let review_fm = read_state_file(&dir, "review.md").unwrap();
        assert!(review_fm.contains(&("verdict".to_string(), "PENDING".to_string())));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn penpen_has_phase4_commits_detects_commits_beyond_base() {
        // Dépôt Git temporaire : branche `main` (base) + branche `penpen`.
        let root = env::temp_dir().join(format!(
            "penpen-p4-test-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = root.join("repo");
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), "a").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);

        // Harness dir avec state.yaml déclarant specs.base_branch: main.
        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();
        write(harness_dir.join("specs.yaml"), "objectives: []\n").unwrap();
        crate::harness::state::update_state_typed(
            &harness_dir,
            "specs.yaml",
            &[("status", "DRAFT"), ("base_branch", "main")],
        )
        .unwrap();

        // Sans commit sur `penpen` : false (branche inexistante -> 0).
        // Appel direct à `rev_list_count_beyond` (même module) pour ne pas
        // changer de cwd : un `set_current_dir` non sérialisé entre en conflit
        // avec le `with_cwd` mutexé de crate::harness::close.rs (tests parallèles).
        assert_eq!(rev_list_count_beyond(&repo, "main"), 0);

        // Un commit sur `penpen` au-delà de main : true.
        git_in(&[
            "-C",
            &repo.to_string_lossy(),
            "checkout",
            "-b",
            PENPEN_BRANCH,
        ]);
        write(repo.join("f.txt"), "b").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&[
            "-C",
            &repo.to_string_lossy(),
            "commit",
            "-m",
            "feat(T-x): work",
        ]);
        assert_eq!(rev_list_count_beyond(&repo, "main"), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn penpen_has_phase4_commits_requires_base_branch() {
        let dir = env::temp_dir().join(format!(
            "penpen-p4-nobase-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();
        crate::harness::state::update_state_typed(&dir, "specs.yaml", &[("status", "DRAFT")])
            .unwrap();
        assert!(penpen_has_phase4_commits(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Construit un dépôt git temporaire avec un commit initial sur `main`
    /// et une branche `penpen` avec un commit dessus (état « laissé »).
    fn mk_penpen_repo(root: &Path, name: &str, file_content: &str) -> PathBuf {
        let repo = root.join(name);
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), file_content).unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);
        git_in(&[
            "-C",
            &repo.to_string_lossy(),
            "checkout",
            "-b",
            PENPEN_BRANCH,
        ]);
        write(repo.join("g.txt"), "penpen").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "penpen work"]);
        repo
    }

    #[test]
    fn repo_fingerprint_stable_when_base_branch_advances() {
        // Un commit sur la branche de base entre deux sessions ne change pas
        // l'état laissé (branche `penpen` + HEAD + working tree) : empreinte
        // inchangée -> repo_changed = false.
        let root = env::temp_dir().join(format!(
            "penpen-fp-base-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp1, fp2) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let fp1 = current_repo_fingerprint(&harness_dir).unwrap();
            // Commit sur la base entre deux sessions (ex. merge de `penpen`).
            git_in(&["-C", &repo.to_string_lossy(), "checkout", "main"]);
            write(repo.join("f.txt"), "b").unwrap();
            git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
            git_in(&[
                "-C",
                &repo.to_string_lossy(),
                "commit",
                "-m",
                "advance base",
            ]);
            git_in(&["-C", &repo.to_string_lossy(), "checkout", PENPEN_BRANCH]);
            let fp2 = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp1, fp2)
        };

        assert_eq!(
            fp1, fp2,
            "base-branch commit must not change the fingerprint"
        );
        assert!(!crate::harness::state::repo_changed(Some(&fp1), &fp2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repo_fingerprint_changes_when_working_tree_files_deleted() {
        // Suppression de fichiers du working tree (cas « tout supprimé sauf
        // `.git` ») -> `git status --porcelain` change -> repo_changed = true.
        let root = env::temp_dir().join(format!(
            "penpen-fp-del-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp1, fp2) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let fp1 = current_repo_fingerprint(&harness_dir).unwrap();
            std::fs::remove_file(repo.join("f.txt")).unwrap();
            std::fs::remove_file(repo.join("g.txt")).unwrap();
            let fp2 = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp1, fp2)
        };

        assert_ne!(
            fp1, fp2,
            "deleted working-tree files must change the fingerprint"
        );
        assert!(crate::harness::state::repo_changed(Some(&fp1), &fp2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repo_fingerprint_differs_for_different_repo_dirs() {
        // Deux dossiers git distincts -> empreintes différentes -> repo_changed.
        let root = env::temp_dir().join(format!(
            "penpen-fp-diff-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo_a = mk_penpen_repo(&root, "a", "a");
        let repo_b = mk_penpen_repo(&root, "b", "b");
        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp_a, fp_b) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo_a).unwrap();
            let fp_a = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(&repo_b).unwrap();
            let fp_b = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp_a, fp_b)
        };

        assert_ne!(
            fp_a, fp_b,
            "different repo dirs must yield different fingerprints"
        );
        assert!(crate::harness::state::repo_changed(Some(&fp_a), &fp_b));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repo_fingerprint_changes_when_untracked_file_added() {
        // Working tree propre vs un fichier non tracké ajouté -> repo_changed.
        let root = env::temp_dir().join(format!(
            "penpen-fp-untracked-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp1, fp2) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let fp1 = current_repo_fingerprint(&harness_dir).unwrap();
            write(repo.join("untracked.txt"), "new").unwrap();
            let fp2 = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp1, fp2)
        };

        assert_ne!(fp1, fp2, "untracked file must change the fingerprint");
        assert!(crate::harness::state::repo_changed(Some(&fp1), &fp2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_session_without_fingerprint_is_orphan() {
        // Session créée par une build antérieure : `state.yaml` existe mais
        // sans `repo_fingerprint`, `specs.yaml` présent, dépôt git propre.
        // `repo_fingerprint()` renvoie None -> repo_changed(None, current)
        // doit être true (session orpheline, pas de reprise inconditionnelle).
        let root = env::temp_dir().join(format!(
            "penpen-fp-legacy-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();
        write(harness_dir.join("specs.yaml"), "objectives: []\n").unwrap();
        write(
            harness_dir.join("state.yaml"),
            "status: DRAFT\nbase_branch: main\n",
        )
        .unwrap();

        let changed = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let saved = crate::harness::state::repo_fingerprint(&harness_dir);
            let current = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            assert!(saved.is_none(), "state.yaml legacy sans empreinte -> None");
            crate::harness::state::repo_changed(saved.as_deref(), &current)
        };

        assert!(
            changed,
            "session legacy sans empreinte = orpheline, jamais de reprise"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the guard must span the cwd change
    async fn reload_archive_dirty_tree_aborts_before_any_mutation() {
        // Étape 46 : le check `is_git_dirty()` doit précéder toute mutation
        // (copie, purge RAM, changement de mode) dans `reload_archive`.
        let root = env::temp_dir().join(format!(
            "penpen-reload-dirty-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();

        // Dépôt Git temporaire avec un fichier non commité -> arbre sale.
        let repo = root.join("repo");
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), "a").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);
        write(repo.join("dirty.txt"), "uncommitted").unwrap();
        assert!(is_git_dirty_in(&repo));

        // Harness dir isolé avec une archive complète. Le nom de projet est
        // dérivé du cwd : on se place d'abord dans `repo` pour fixer le dir.
        let harness_root = root.join("harness");
        unsafe { env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let dir = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let dir = project_harness_dir().unwrap();
            env::set_current_dir(cwd).unwrap();
            dir
        };
        let archive = dir.join("archive").join("2024-01-01T00-00-00");
        create_dir_all(&archive).unwrap();
        for name in crate::harness::state::BLACKBOARD_FILES {
            write(archive.join(name), "# x\n").unwrap();
        }
        write(
            archive.join(crate::harness::backlog::BACKLOG_FILE),
            "tasks: []\n",
        )
        .unwrap();
        write(archive.join("state.yaml"), "specs:\n  status: DRAFT\n").unwrap();
        // Session courante présente à la racine (ne doit PAS être archivée).
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();

        let config: AppContext = AppContext::default();
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Repl)
            .unwrap();

        // Exécution depuis le dépôt sale : `is_git_dirty()` tourne dans le cwd.
        let res = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let res = reload_archive(&config, Some("2024-01-01T00-00-00")).await;
            env::set_current_dir(cwd).unwrap();
            res
        };

        let err = res.unwrap_err().to_string();
        assert!(
            err.contains("commit ou stash avant `:reload`"),
            "expected dirty-tree error, got: {err}"
        );
        // Aucune mutation : pas de copie depuis l'archive, pas de nouvelle
        // archive de la session courante, mode inchangé.
        let copied = std::fs::read_to_string(dir.join("specs.yaml")).unwrap();
        assert!(
            copied.contains("objectives: []"),
            "root specs.yaml must be untouched: {copied}"
        );
        let archives = std::fs::read_dir(dir.join("archive")).unwrap().count();
        assert_eq!(archives, 1, "only the pre-existing archive must remain");
        assert_eq!(
            config.conversation.read().working_mode,
            WorkingMode::Repl,
            "working mode must be unchanged"
        );

        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_choice_archive_copies_then_removes_harness_dir() {
        let root = env::temp_dir().join(format!(
            "penpen-orphan-arch-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let harness_root = root.join("harness");
        unsafe { env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let dir = harness_root.join("my-proj");
        create_dir_all(dir.join("sub")).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();
        write(dir.join("sub").join("note.txt"), "data").unwrap();

        let archives = harness_root.join("archives");
        let res = apply_orphan_session_choice_in(&archives, &dir, "my-proj", Some(0)).unwrap();
        assert!(res.is_some(), "flux nouveau projet doit continuer");
        assert!(!dir.exists(), "dossier harness du projet supprimé");
        let entries: Vec<_> = std::fs::read_dir(&archives).unwrap().collect();
        assert_eq!(entries.len(), 1, "une archive créée");
        let archived = entries[0].as_ref().unwrap().path();
        assert!(
            archived
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("my-proj-")
        );
        assert!(archived.join("specs.yaml").exists());
        assert_eq!(
            std::fs::read_to_string(archived.join("sub").join("note.txt")).unwrap(),
            "data"
        );

        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_choice_delete_removes_harness_dir_without_archive() {
        let root = env::temp_dir().join(format!(
            "penpen-orphan-del-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let harness_root = root.join("harness");
        unsafe { env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let dir = harness_root.join("my-proj");
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();

        let res = apply_orphan_session_choice_in(
            &harness_root.join("archives"),
            &dir,
            "my-proj",
            Some(1),
        )
        .unwrap();
        assert!(res.is_some());
        assert!(!dir.exists());
        assert!(
            !harness_root.join("archives").exists(),
            "aucune archive créée"
        );

        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_choice_cancel_has_no_side_effect() {
        let root = env::temp_dir().join(format!(
            "penpen-orphan-cancel-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let harness_root = root.join("harness");
        unsafe { env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let dir = harness_root.join("my-proj");
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();

        for choice in [Some(2), None] {
            let res = apply_orphan_session_choice_in(
                &harness_root.join("archives"),
                &dir,
                "my-proj",
                choice,
            )
            .unwrap();
            assert!(res.is_none(), "annulation -> retour CHAT");
            assert!(dir.join("specs.yaml").exists(), "aucun effet de bord");
            assert!(!harness_root.join("archives").exists());
        }

        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_git_integrity_fails_without_git_dir() {
        // Étape 48 : pas de `.git` -> erreur explicite.
        let root = env::temp_dir().join(format!(
            "penpen-gi-nogit-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let harness = root.join("harness");
        create_dir_all(&harness).unwrap();
        write(harness.join("specs.yaml"), "objectives: []\n").unwrap();

        let err = verify_git_integrity(&harness, &root.join(".git"), "penpen").unwrap_err();
        assert!(
            err.to_string().contains(".git"),
            "expected .git error, got: {err}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_git_integrity_fails_on_wrong_branch() {
        // Étape 48 : branche courante != branche attendue -> erreur explicite.
        let root = env::temp_dir().join(format!(
            "penpen-gi-branch-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let git_dir = root.join(".git");
        create_dir_all(&git_dir).unwrap();
        let harness = root.join("harness");
        create_dir_all(&harness).unwrap();
        write(harness.join("specs.yaml"), "objectives: []\n").unwrap();

        // Convention : branche attendue = penpen, courante = main -> erreur.
        let err = verify_git_integrity(&harness, &git_dir, "main").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("main") && msg.contains(PENPEN_BRANCH),
            "expected branch mismatch error, got: {msg}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_git_integrity_ok_on_matching_branch() {
        // Étape 48 : cas nominal -> Ok.
        let root = env::temp_dir().join(format!(
            "penpen-gi-ok-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let git_dir = root.join(".git");
        create_dir_all(&git_dir).unwrap();
        let harness = root.join("harness");
        create_dir_all(&harness).unwrap();
        write(harness.join("specs.yaml"), "objectives: []\n").unwrap();

        verify_git_integrity(&harness, &git_dir, PENPEN_BRANCH).unwrap();

        // Pas de specs.yaml : seule la présence de .git compte.
        let _ = std::fs::remove_file(harness.join("specs.yaml"));
        verify_git_integrity(&harness, &git_dir, "main").unwrap();

        let _ = std::fs::remove_dir_all(&root);
    }

    /// `is_git_dirty()` dans un dépôt donné (via `git -C`), sans changer de cwd.
    fn is_git_dirty_in(repo: &Path) -> bool {
        let (ok, stdout, _) = run_command_with_output(
            "git",
            &["-C", &repo.to_string_lossy(), "status", "--porcelain"],
            None,
        )
        .unwrap();
        ok && !stdout.trim().is_empty()
    }
}
