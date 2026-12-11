//! Routage des messages, file d'attente & interruption globale en mode DEV
//! (backlog partie I, étapes 31-33 ; spec penpenspecs.md section « Règles de
//! routage, file d'attente & interruption »).
//!
//! - **Étape 31** : en mode DEV, tout message libre est routé vers le pilote
//!   de la phase courante ; en fin de pipeline (Phase 5 APPROVED), routage par
//!   défaut vers `:specs` (Phase 1, décision Q6) avec `review.md` disponible.
//! - **Étape 32** : les messages saisis pendant une exécution (sous-agent en
//!   cours) sont mis en file d'attente et injectés dans le contexte du pilote
//!   au retour du sous-agent.
//! - **Étape 33** : `CTRL+C` global en mode DEV annule appel LLM + outils +
//!   sous-agents via l'`AbortSignal` partagé, nettoie et rend la main au REPL.
//!
//! Aucune de ces fonctions ne fait d'appel LLM réel : le routage se contente
//! de déterminer le pilote cible et de pousser le message dans la session RAM
//! du pilote (ou dans la file d'attente).
use crate::chat::AppContext;
use crate::harness::dev_state::dev_state_mut;
use crate::harness::phases::BlockedCounter;
use crate::harness::state::{Phase, current_phase};
use crate::utils::AbortSignal;

use anyhow::{Result, bail};

use std::sync::{LazyLock, Mutex};

/// File d'attente globale des messages saisis pendant une exécution en cours
/// (étape 32). Les messages y sont stockés et vidés par
/// [`drain_pending_messages`] au retour du sous-agent.
static PENDING_MESSAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Compteur BLOCKED par tâche `T-x`, purement RAM (décision Q7, étape 36).
/// Détruit à chaque transition de phase et à `:reload` (étape 40).
static BLOCKED_COUNTER: LazyLock<Mutex<BlockedCounter>> =
    LazyLock::new(|| Mutex::new(BlockedCounter::new()));

/// Flag RAM « une exécution harnais est en cours » (étape 41) : quand il est
/// levé, le REPL alimente `enqueue_pending_message` au lieu d'interrompre.
static EXECUTION_IN_PROGRESS: Mutex<bool> = Mutex::new(false);

/// Flag RAM « le prompt Y/n de passage à la phase suivante a déjà été posé
/// pour l'état courant » (correction C41) : évite de re-demander après chaque
/// message tant que l'état n'a pas changé. Reset à chaque avancement.
static NEXT_PROMPTED: Mutex<bool> = Mutex::new(false);

/// Pilote appelant (saved_pilot) posé par `SubagentPilotGuard::new` pendant
/// l'exécution d'un sous-agent, restauré au Drop. Permet à `request_info` /
/// `escalate_user` de router la question vers le pilote au lieu de bloquer
/// sur l'utilisateur quand l'appel vient d'un sous-agent.
static CALLER_PILOT: Mutex<Option<String>> = Mutex::new(None);

/// Pilote appelant courant (`Some(p)` pendant un sous-agent, `None` sinon).
pub fn caller_pilot() -> Option<String> {
    CALLER_PILOT.lock().ok().and_then(|g| g.clone())
}

/// Positionne le pilote appelant (interne : utilisé par le guard RAII).
pub(crate) fn set_caller_pilot(pilot: Option<String>) {
    if let Ok(mut g) = CALLER_PILOT.lock() {
        *g = pilot;
    }
}

/// `true` si le prompt « Passer à la phase suivante ? » a déjà été posé pour
/// l'état courant du blackboard.
pub fn next_prompted() -> bool {
    NEXT_PROMPTED.lock().map(|b| *b).unwrap_or(false)
}

/// Positionne le flag « prompt de phase suivante posé ».
pub fn set_next_prompted(prompted: bool) {
    if let Ok(mut b) = NEXT_PROMPTED.lock() {
        *b = prompted;
    }
}

/// `true` si une exécution harnais (appel LLM / outil / sous-agent) est en
/// cours (étape 41) : le REPL met alors les messages saisis en file d'attente.
pub fn execution_in_progress() -> bool {
    EXECUTION_IN_PROGRESS.lock().map(|b| *b).unwrap_or(false)
}

/// Positionne le flag « exécution en cours » (étape 41).
pub fn set_execution_in_progress(running: bool) {
    if let Ok(mut b) = EXECUTION_IN_PROGRESS.lock() {
        *b = running;
    }
}

/// Pilote destinataire d'un message libre en mode DEV (étape 31).
///
/// - Phase 1..5 -> pilote de la phase (`%specifier%`, `%auditor%`,
///   `%planner%`, `%lead%`, `%reviewer%`) ;
/// - Fin de pipeline (Phase 5 APPROVED) -> retour à `:specs` (Phase 1,
///   décision Q6) : le pilote est `%specifier%` et `review.md` reste
///   disponible pour le compte-rendu.
pub fn route_target_pilot(phase: Phase) -> &'static str {
    match phase {
        Phase::EndOfPipeline => Phase::Phase1Spec.pilot(),
        other => other.pilot(),
    }
}

/// Enregistre un message saisi pendant qu'un sous-agent tourne (étape 32).
pub fn enqueue_pending_message(message: &str) {
    if let Ok(mut queue) = PENDING_MESSAGES.lock() {
        queue.push(message.to_string());
    }
}

/// Vide la file d'attente et retourne les messages en attente, dans l'ordre
/// de saisie. Ils seront injectés dans le contexte du pilote au retour du
/// sous-agent (étape 32).
pub fn drain_pending_messages() -> Vec<String> {
    match PENDING_MESSAGES.lock() {
        Ok(mut queue) => std::mem::take(&mut *queue),
        Err(_) => Vec::new(),
    }
}

/// Nombre de messages actuellement en attente (utile pour les tests et pour
/// l'affichage).
pub fn pending_count() -> usize {
    PENDING_MESSAGES.lock().map(|q| q.len()).unwrap_or(0)
}

/// Formate les messages en attente pour injection dans le contexte du pilote
/// au retour d'un sous-agent (étape 32) : un bloc par message, préfixé pour
/// que le pilote distingue l'apport de l'utilisateur du résultat du
/// sous-agent.
pub fn format_pending_for_pilot(messages: &[String]) -> String {
    let mut out = String::new();
    for m in messages {
        out.push_str("\n\n## Message de l'utilisateur (en attente pendant l'exécution)\n\n");
        out.push_str(m.trim());
    }
    out
}

/// Route un message libre de l'utilisateur en mode DEV (étape 31) :
/// détermine la phase courante depuis le Blackboard, choisit le pilote cible
/// (fin de pipeline -> `:specs`, Q6) et retourne le couple
/// `(pilote, message à injecter)`.
///
/// Ne fait aucun appel LLM. Erreur si le Blackboard n'est pas initialisé.
pub fn route_free_message(config: &AppContext, message: &str) -> Result<(String, String)> {
    if !config.conversation.read().working_mode.is_dev() {
        bail!("Le routage harnais ne s'applique qu'en mode DEV");
    }
    let dir = crate::harness::project_harness_dir()?;
    let phase = current_phase(&dir)?;
    let pilot = route_target_pilot(phase);
    if pilot.is_empty() {
        bail!("Aucun pilote actif pour la phase courante");
    }
    Ok((pilot.to_string(), message.to_string()))
}

/// Propage l'interruption globale (CTRL+C, étape 33) : positionne le flag
/// d'abort sur le signal partagé, qui est le même que celui passé aux appels
/// LLM, aux outils et aux sous-sessions déléguées. Retourne `true` si le
/// signal était précédemment non levé (i.e. l'abort a bien été déclenché).
pub fn trigger_global_abort(abort_signal: &AbortSignal) -> bool {
    let was_aborted = abort_signal.aborted_ctrlc();
    abort_signal.set_ctrlc();
    !was_aborted
}

/// `true` si une exécution harnais (appel LLM / outil / sous-agent) doit
/// s'interrompre (étape 33).
pub fn is_aborted(abort_signal: &AbortSignal) -> bool {
    abort_signal.aborted_ctrlc()
}

// --- Étape 40 : purge complète de la RAM ---

/// Enregistre un retour BLOCKED de `%dev%` sur `task_id` dans le compteur
/// global purement RAM (décision Q7) et retourne le nouveau compteur.
pub fn record_blocked(task_id: &str) -> u32 {
    match BLOCKED_COUNTER.lock() {
        Ok(mut c) => c.record_blocked(task_id),
        Err(_) => 0,
    }
}

/// Compteur BLOCKED actuel pour `task_id` (0 si jamais bloquée).
pub fn blocked_count(task_id: &str) -> u32 {
    match BLOCKED_COUNTER.lock() {
        Ok(c) => c.count(task_id),
        Err(_) => 0,
    }
}

/// Réinitialise le compteur BLOCKED de `task_id` (tâche DONE, étape 41).
pub fn reset_blocked(task_id: &str) {
    if let Ok(mut c) = BLOCKED_COUNTER.lock() {
        c.reset(task_id);
    }
}

/// Purge complète de la RAM du harnais (étape 40) : détruit l'historique de
/// la session pilote courante (100 % RAM, aucune écriture disque — Q12),
/// vide la file d'attente des messages en attente et réinitialise le
/// compteur BLOCKED. La reprise se fait alors uniquement depuis le
/// Blackboard (les 4 fichiers sur disque).
///
/// Appelée à chaque transition de phase et à `:reload`.
pub fn purge_ram(config: &AppContext) -> Result<()> {
    // 1. Destruction de la session pilote (RAM uniquement en mode DEV).
    config.conversation.write().exit_session()?;
    // 1b. Étape 5 : on détruit aussi la session persistante de la phase
    // courante (fichier `<phase>.yaml`), pour qu'un retour ultérieur sur la
    // phase démarre une session neuve (on perd la mémoire au changement de
    // phase). Phase inconnue (fin de pipeline) : rien à supprimer.
    if let Ok(dir) = crate::harness::project_harness_dir()
        && let Ok(phase) = current_phase(&dir)
        && let Some(name) = crate::harness::pilot_session::phase_session_name(phase)
    {
        let _ = crate::harness::pilot_session::delete_pilot_session(&dir, name);
        // Étape 9 : on détruit aussi les sessions persistantes des
        // sous-agents de la phase (sous-répertoire `<phase>/`).
        let _ = crate::harness::pilot_session::delete_subagent_sessions_for_phase(&dir, name);
    }
    dev_state_mut(&mut config.conversation.write()).pilot_session = None;
    dev_state_mut(&mut config.conversation.write())
        .subagent_sessions
        .clear();
    // 2. File d'attente des messages saisis pendant une exécution.
    let _ = drain_pending_messages();
    // 3. Compteur BLOCKED (purement RAM, Q7).
    if let Ok(mut c) = BLOCKED_COUNTER.lock() {
        c.clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Phase, blocked_count, caller_pilot, drain_pending_messages, enqueue_pending_message,
        format_pending_for_pilot, is_aborted, pending_count, purge_ram, record_blocked,
        route_target_pilot, set_caller_pilot, trigger_global_abort,
    };
    use crate::chat::AppContext;
    use crate::harness::dev_state::{dev_state, dev_state_mut};

    #[test]
    fn route_target_pilot_maps_each_phase() {
        assert_eq!(route_target_pilot(Phase::Phase1Spec), "%specifier%");
        assert_eq!(route_target_pilot(Phase::Phase2Audit), "%auditor%");
        assert_eq!(route_target_pilot(Phase::Phase3Plan), "%planner%");
        assert_eq!(route_target_pilot(Phase::Phase4Exec), "%lead%");
        assert_eq!(route_target_pilot(Phase::Phase5Review), "%reviewer%");
    }

    #[test]
    fn end_of_pipeline_routes_to_specs_phase1() {
        // Décision Q6 : Phase 5 APPROVED -> retour à :specs (Phase 1).
        assert_eq!(route_target_pilot(Phase::EndOfPipeline), "%specifier%");
    }

    #[test]
    fn pending_queue_enqueue_drain_order() {
        let before = pending_count();
        enqueue_pending_message("premier");
        enqueue_pending_message("second");
        assert_eq!(pending_count(), before + 2);
        let drained = drain_pending_messages();
        assert_eq!(drained, vec!["premier".to_string(), "second".to_string()]);
        assert_eq!(pending_count(), before);
    }

    #[test]
    fn format_pending_for_pilot_marks_user_messages() {
        let out = format_pending_for_pilot(&["hello".to_string(), "world".to_string()]);
        assert!(out.contains("Message de l'utilisateur"));
        assert!(out.contains("hello"));
        assert!(out.contains("world"));
    }

    #[test]
    fn purge_ram_clears_pending_queue_and_blocked_counter() {
        // Étape 40 : la purge vide la file d'attente et le compteur BLOCKED.
        enqueue_pending_message("en attente");
        record_blocked("T-1");
        assert!(pending_count() > 0);
        assert!(blocked_count("T-1") > 0);

        let config: crate::chat::AppContext = AppContext::default();
        purge_ram(&config).unwrap();

        assert_eq!(pending_count(), 0);
        assert_eq!(blocked_count("T-1"), 0);
        assert!(config.conversation.read().session.is_none());
        // Étape 5 : la purge remet aussi `pilot_session` à None.
        assert!(
            dev_state(&config.conversation.read())
                .pilot_session
                .is_none()
        );
    }

    #[test]
    fn purge_ram_deletes_pilot_session_file_of_current_phase() {
        // Étape 5 : purge_ram supprime `<harness>/pilot_sessions/<phase>.yaml`
        // de la phase courante (ici Phase 1 -> specs.yaml).
        let root = std::env::temp_dir().join(format!(
            "penpen-purge-pilot-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        // Le nom de projet est dérivé du cwd : on crée un dossier projet
        // `bb` sous le harness root et on s'y place pour que
        // `project_harness_dir()` pointe dessus.
        let dir = root.join("bb");
        crate::harness::init_blackboard(&dir, "main").unwrap();
        let session = crate::chat::session::Session::default();
        crate::harness::pilot_session::save_pilot_session(&dir, "specs", &session).unwrap();
        assert!(dir.join("pilot_sessions").join("specs.yaml").exists());
        // Étape 9 : sous-répertoire des sessions de sous-agents de la phase.
        crate::harness::pilot_session::save_subagent_session(&dir, "specs", "explorer", &session)
            .unwrap();
        assert!(
            dir.join("pilot_sessions")
                .join("specs")
                .join("explorer.yaml")
                .exists()
        );

        let prev = std::env::var("PENPEN_HARNESS_DIR").ok();
        unsafe { std::env::set_var("PENPEN_HARNESS_DIR", &root) };
        let config: crate::chat::AppContext = AppContext::default();
        dev_state_mut(&mut config.conversation.write()).pilot_session =
            Some(crate::chat::session::Session::default());
        dev_state_mut(&mut config.conversation.write())
            .subagent_sessions
            .insert(
                "explorer".to_string(),
                crate::chat::session::Session::default(),
            );
        // Le nom de projet est dérivé du cwd : on se place dans un sous-dossier
        // du harness root pour que `project_harness_dir()` pointe sur `dir`.
        let cwd = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let result = purge_ram(&config);
        std::env::set_current_dir(cwd).unwrap();
        result.unwrap();
        match prev {
            Some(v) => unsafe { std::env::set_var("PENPEN_HARNESS_DIR", v) },
            None => unsafe { std::env::remove_var("PENPEN_HARNESS_DIR") },
        }

        assert!(!dir.join("pilot_sessions").join("specs.yaml").exists());
        assert!(
            !dir.join("pilot_sessions").join("specs").exists(),
            "sous-répertoire <phase>/ des sous-agents supprimé (étape 9)"
        );
        assert!(
            dev_state(&config.conversation.read())
                .pilot_session
                .is_none()
        );
        assert!(
            dev_state(&config.conversation.read())
                .subagent_sessions
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn caller_pilot_set_and_cleared() {
        set_caller_pilot(Some("%lead%".to_string()));
        assert_eq!(caller_pilot(), Some("%lead%".to_string()));
        set_caller_pilot(None);
        assert_eq!(caller_pilot(), None);
    }

    #[test]
    fn global_abort_sets_ctrlc_flag() {
        let signal = crate::utils::create_abort_signal();
        assert!(!is_aborted(&signal));
        assert!(trigger_global_abort(&signal));
        assert!(is_aborted(&signal));
        // Un second déclenchement ne change rien (déjà levé).
        assert!(!trigger_global_abort(&signal));
    }
}
