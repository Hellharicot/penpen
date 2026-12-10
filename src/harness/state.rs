//! État des verrous du Blackboard (`state.yaml`) & déduction de phase.
//!
//! - Un **seul fichier d'état YAML** à la racine du dossier harness du projet :
//!   `state.yaml`, une clé par fichier blackboard (`specs`, `audit`, `plan`,
//!   `review`, `exploration`, `fix`), reprenant la structure
//!   état historique (`status`, `base_branch`, `verdict`, `gate`) ;
//! - **Seul le harnais écrit ce fichier** : `update_state_typed`,
//!   `finish_*`, transitions auto et `init_blackboard` lisent/écrivent
//!   `state.yaml` ;
//! - Les fichiers blackboard (`specs.md`, …) sont du **Markdown pur**, sans
//!   aucun bloc `---` état : `write_body` écrit le corps tel quel
//!   (un éventuel bloc `---` liminaire fourni par un agent est conservé
//!   tel quel — les locks vivent dans `state.yaml`) ;
//! - **Migration au démarrage** : si un fichier blackboard existant contient
//!   encore un état, il est transféré dans `state.yaml` (si la clé est
//!   manquante) puis le `.md` est réécrit sans état (idempotent) ;
//! - Déduction de la phase courante (Phase 1..5 + fin de pipeline) à partir
//!   de `state.yaml` uniquement.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{create_dir_all, read_to_string, write};
use std::path::Path;

// --- Vocabulaire fermé ---

/// Valeurs possibles de `status` (specs.md, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    #[serde(rename = "DRAFT")]
    Draft,
    #[serde(rename = "LOCKED")]
    Locked,
    #[serde(rename = "APPROVED")]
    Approved,
}

impl Status {
    pub fn parse(v: &str) -> Result<Status> {
        match v {
            "DRAFT" => Ok(Status::Draft),
            "LOCKED" => Ok(Status::Locked),
            "APPROVED" => Ok(Status::Approved),
            other => bail!("Invalid `status` value `{other}` (expected DRAFT | LOCKED | APPROVED)"),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Draft => "DRAFT",
            Status::Locked => "LOCKED",
            Status::Approved => "APPROVED",
        }
    }
}

/// Valeurs possibles de `verdict` (audit.md, review.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    #[serde(rename = "PENDING")]
    Pending,
    #[serde(rename = "GO")]
    Go,
    #[serde(rename = "BLOCKED")]
    Blocked,
    #[serde(rename = "APPROVED")]
    Approved,
    #[serde(rename = "CHANGES_REQUESTED")]
    ChangesRequested,
}

impl Verdict {
    pub fn parse(v: &str) -> Result<Verdict> {
        match v {
            "PENDING" => Ok(Verdict::Pending),
            "GO" => Ok(Verdict::Go),
            "BLOCKED" => Ok(Verdict::Blocked),
            "APPROVED" => Ok(Verdict::Approved),
            "CHANGES_REQUESTED" => Ok(Verdict::ChangesRequested),
            other => bail!(
                "Invalid `verdict` value `{other}` (expected PENDING | GO | BLOCKED | APPROVED | CHANGES_REQUESTED)"
            ),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Pending => "PENDING",
            Verdict::Go => "GO",
            Verdict::Blocked => "BLOCKED",
            Verdict::Approved => "APPROVED",
            Verdict::ChangesRequested => "CHANGES_REQUESTED",
        }
    }
}

/// Valeurs possibles de `gate` (audit.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gate {
    #[serde(rename = "PENDING")]
    Pending,
    #[serde(rename = "APPROVED")]
    Approved,
}

impl Gate {
    pub fn parse(v: &str) -> Result<Gate> {
        match v {
            "PENDING" => Ok(Gate::Pending),
            "APPROVED" => Ok(Gate::Approved),
            other => bail!("Invalid `gate` value `{other}` (expected PENDING | APPROVED)"),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Gate::Pending => "PENDING",
            Gate::Approved => "APPROVED",
        }
    }
}

// --- Structures typées par fichier ---

/// État de `specs` dans `state.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpecState {
    pub status: Option<Status>,
    pub base_branch: Option<String>,
}

/// État de `audit` dans `state.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AuditState {
    pub verdict: Option<Verdict>,
    pub gate: Option<Gate>,
}

/// État de `plan` / `review` / `exploration` / `fix`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SimpleState {
    pub status: Option<Status>,
    pub verdict: Option<Verdict>,
}

/// État complet du blackboard, sérialisé dans `state.yaml` (une clé par
/// fichier, sans l'extension `.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BlackboardState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specs: Option<SpecState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit: Option<AuditState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<SimpleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exploration: Option<SimpleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<SimpleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<SimpleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backlog: Option<SimpleState>,
    /// Checksums SHA-256 des fichiers blackboard (intégrité, point 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksums: Option<HashMap<String, String>>,
    /// Checksums des fichiers écrits par le pilote au dernier lancement de
    /// phase : si identiques au lancement suivant, on ne relance pas le
    /// pilote (fichiers inchangés).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_pilot_checksums: Option<HashMap<String, String>>,
    /// Dernière phase explicitement activée par une commande (`:specs`,
    /// `:audit`, `:plan`, `:exec`, `:review`, `:next`, reprise `:dev`).
    /// Surcharge la phase déduite uniquement pour avancer (ex. `"review"`
    /// quand la déduction reste en Phase 4). `None` = comportement historique.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_phase: Option<String>,
    /// Empreinte du dépôt Git (`git rev-parse HEAD` au bootstrap initial,
    /// commit de base du projet). Permet de détecter à la reprise que le
    /// dossier courant n'est plus le même dépôt que celui de la session.
    /// `None` = session legacy (build antérieure) : empreinte inconnue,
    /// la reprise est traitée comme orpheline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_fingerprint: Option<String>,
}

/// `true` si le dépôt courant ne correspond plus à celui enregistré dans la
/// session. `saved` absent = session legacy sans empreinte : l'état laissé
/// n'est pas vérifiable, la session est considérée orpheline.
pub fn repo_changed(saved: Option<&str>, current: &str) -> bool {
    match saved {
        Some(s) => s != current,
        None => true,
    }
}

/// Noms des fichiers du Blackboard (C79 : `exploration.md` remplacé par le
/// dossier `explorations/`, non listé ici).
pub const BLACKBOARD_FILES: [&str; 5] = [
    "specs.yaml",
    "audit.md",
    "review.md",
    "fix.md",
    "architecture.md",
];

/// Fichiers écrits par le pilote de chaque phase (correction : ne pas
/// relancer un pilote dont les fichiers n'ont pas changé).
pub fn pilot_files(phase: &str) -> &'static [&'static str] {
    match phase {
        "specs" => &["specs.yaml"],
        "audit" => &["audit.md"],
        "plan" => &["backlog.yaml", "architecture.md", "specs.yaml"],
        "exec" => &["fix.md"],
        "review" => &["review.md"],
        _ => &[],
    }
}

/// Checksums actuels des fichiers du pilote de `phase` (fichiers existants
/// uniquement). Utilisé pour comparer avec `last_pilot_checksums`.
pub fn current_pilot_checksums(dir: &Path, phase: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for f in pilot_files(phase) {
        let path = dir.join(f);
        if let Ok(content) = read_to_string(&path) {
            out.insert(f.to_string(), crate::utils::sha256(&content));
        }
    }
    out
}

/// Clé `state.yaml` d'un fichier blackboard (`specs.md` -> `specs`).
pub fn state_key(file: &str) -> Option<&'static str> {
    match file {
        "specs.md" | "specs.yaml" => Some("specs"),
        "audit.md" => Some("audit"),
        "review.md" => Some("review"),
        "fix.md" => Some("fix"),
        "architecture.md" => Some("architecture"),
        "backlog.yaml" => Some("backlog"),
        _ => None,
    }
}

/// Valeurs par défaut d'un fichier du Blackboard (correction C1 : création
/// par phase). `None` pour `specs.md` (créé à l'init avec la `base_branch`
/// courante) ou un nom inconnu.
pub fn default_state(file: &str) -> Option<&'static str> {
    match file {
        "audit.md" => Some("verdict: PENDING\ngate: PENDING"),
        "review.md" => Some("verdict: PENDING"),
        "fix.md" => Some("status: DRAFT"),
        "architecture.md" => Some("status: DRAFT"),
        "backlog.yaml" => Some("status: DRAFT"),
        _ => None,
    }
}

/// Phase d'entrée qui crée un fichier du Blackboard (correction C1).
pub fn blackboard_file_phase(file: &str) -> Option<&'static str> {
    match file {
        "specs.yaml" => Some("Phase 1 (Spec)"),
        "audit.md" => Some("Phase 2 (Audit)"),
        "backlog.yaml" => Some("Phase 3 (Plan)"),
        "architecture.md" => Some("Phase 3 (Plan)"),
        "fix.md" => Some("Phase 4 (Exec)"),
        "review.md" => Some("Phase 5 (Review)"),
        _ => None,
    }
}

// --- state.yaml : lecture / écriture ---

/// Chemin du fichier d'état `state.yaml` dans le dossier harness `dir`.
pub fn state_path(dir: &Path) -> std::path::PathBuf {
    dir.join("state.yaml")
}

/// Charge `state.yaml` ; si absent, tente la migration depuis les
/// états embarqués (idempotent), puis retourne l'état (éventuellement
/// avec les valeurs par défaut des fichiers non encore créés).
pub fn load_state(dir: &Path) -> Result<BlackboardState> {
    let path = state_path(dir);
    if path.exists() {
        let text = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        let mut state: BlackboardState = serde_yaml_ng::from_str(&text)
            .with_context(|| format!("Malformed `{}`", path.display()))?;
        migrate_legacy_header(dir, &mut state)?;
        migrate_legacy_plan(dir, &mut state)?;
        // C91 : migration one-shot specs.md -> specs.md.pre-refonte + specs.yaml,
        // AVANT migrate_legacy_header pour que l'état embarqué de specs.md soit
        // transféré dans state.yaml.
        crate::harness::specs::migrate_legacy_specs_md(dir)?;
        Ok(state)
    } else {
        let mut state = BlackboardState::default();
        // C91 : idem — migration specs.md d'abord (état embarqué -> state.yaml).
        let legacy_specs = dir.join("specs.md");
        if legacy_specs.exists()
            && let Ok(text) = read_to_string(&legacy_specs)
            && let Some((pairs, _)) = split_legacy_header(&text)
        {
            apply_legacy_pairs(&mut state, "specs.md", &pairs);
        }
        migrate_legacy_header(dir, &mut state)?;
        migrate_legacy_plan(dir, &mut state)?;
        crate::harness::specs::migrate_legacy_specs_md(dir)?;
        if state != BlackboardState::default() || dir.join("specs.yaml").exists() {
            save_state(dir, &state)?;
        }
        Ok(state)
    }
}

/// Écrit `state.yaml` (harnais seul).
pub fn save_state(dir: &Path, state: &BlackboardState) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = serde_yaml_ng::to_string(state).context("Unable to serialize `state.yaml`")?;
    write(state_path(dir), text)
        .with_context(|| format!("Unable to write `{}`", state_path(dir).display()))?;
    Ok(())
}

/// Mémorise la dernière phase explicitement activée (`"specs"`, `"audit"`,
/// `"plan"`, `"exec"`, `"review"`) dans `state.yaml`.
pub fn set_active_phase(dir: &Path, phase: &str) -> Result<()> {
    let mut state = load_state(dir)?;
    state.active_phase = Some(phase.to_string());
    save_state(dir, &state)
}

/// Dernière phase explicitement activée, ou `None` si jamais renseignée
/// (migration : comportement historique inchangé).
#[allow(dead_code)]
pub fn active_phase(dir: &Path) -> Option<String> {
    load_state(dir).ok()?.active_phase
}

/// Mémorise l'empreinte du dépôt Git (`git rev-parse HEAD` au bootstrap
/// initial) dans `state.yaml`.
pub fn set_repo_fingerprint(dir: &Path, fingerprint: &str) -> Result<()> {
    let mut state = load_state(dir)?;
    state.repo_fingerprint = Some(fingerprint.to_string());
    save_state(dir, &state)
}

/// Empreinte du dépôt enregistrée dans `state.yaml`, ou `None` (migration).
#[allow(dead_code)]
pub fn repo_fingerprint(dir: &Path) -> Option<String> {
    load_state(dir).ok()?.repo_fingerprint
}

// --- Migration : état embarqué -> state.yaml ---

/// Extrait le bloc d'état `---\n...\n---` en tête de `text` s'il est
/// bien formé ; retourne `(paires, corps)` ou `None` si absent.
fn split_legacy_header(text: &str) -> Option<(Vec<(String, String)>, String)> {
    let trimmed = text.trim_start_matches('\u{feff}');
    let rest = trimmed.strip_prefix("---")?;
    let rest = rest
        .strip_prefix('\n')
        .or_else(|| rest.strip_prefix("\r\n"))?;
    let end = rest.find("\n---")?;
    let head = &rest[..end];
    let body = rest[end + 4..].to_string();
    let mut pairs = Vec::new();
    for line in head.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let (k, v) = line.split_once(':')?;
        let key = k.trim();
        let value = v.split('#').next().unwrap_or("").trim();
        pairs.push((key.to_string(), value.to_string()));
    }
    Some((pairs, body))
}

/// Applique les paires `clé: valeur` d'un état legacy sur la clé
/// `state.yaml` correspondant au fichier `file`.
fn apply_legacy_pairs(state: &mut BlackboardState, file: &str, pairs: &[(String, String)]) {
    let key = match state_key(file) {
        Some(k) => k,
        None => return,
    };
    let get = |pairs: &[(String, String)], k: &str| {
        pairs.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone())
    };
    match key {
        "specs" => {
            let s = state.specs.get_or_insert_with(SpecState::default);
            if s.status.is_none()
                && let Some(v) = get(pairs, "status")
            {
                s.status = Status::parse(&v).ok();
            }
            if s.base_branch.is_none()
                && let Some(v) = get(pairs, "base_branch")
            {
                s.base_branch = Some(v);
            }
        }
        "audit" => {
            let a = state.audit.get_or_insert_with(AuditState::default);
            if a.verdict.is_none()
                && let Some(v) = get(pairs, "verdict")
            {
                a.verdict = Verdict::parse(&v).ok();
            }
            if a.gate.is_none()
                && let Some(v) = get(pairs, "gate")
            {
                a.gate = Gate::parse(&v).ok();
            }
        }
        _ => {
            let s = match key {
                "review" => state.review.get_or_insert_with(SimpleState::default),
                "exploration" => state.exploration.get_or_insert_with(SimpleState::default),
                "fix" => state.fix.get_or_insert_with(SimpleState::default),
                "architecture" => state.architecture.get_or_insert_with(SimpleState::default),
                _ => return,
            };
            if s.status.is_none()
                && let Some(v) = get(pairs, "status")
            {
                s.status = Status::parse(&v).ok();
            }
            if s.verdict.is_none()
                && let Some(v) = get(pairs, "verdict")
            {
                s.verdict = Verdict::parse(&v).ok();
            }
        }
    }
}

/// Migration au démarrage : pour chaque fichier blackboard existant
/// contenant encore un état, transférer ce état dans `state`
/// (si la clé est manquante) puis réécrire le `.md` sans état.
/// Idempotent. Si `state` a été modifié, `state.yaml` est réécrit.
pub fn migrate_legacy_header(dir: &Path, state: &mut BlackboardState) -> Result<()> {
    let mut changed = false;
    for file in BLACKBOARD_FILES {
        let path = dir.join(file);
        if !path.exists() {
            continue;
        }
        // C91 : specs.md legacy est archivé à part (migrate_legacy_specs_md),
        // pas traité comme un fichier blackboard actif avec état embarqué.
        if file == "specs.md" {
            continue;
        }
        let text = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        if let Some((pairs, body)) = split_legacy_header(&text) {
            let before = state.clone();
            apply_legacy_pairs(state, file, &pairs);
            if *state != before {
                changed = true;
            }
            let new_body = body.trim_start_matches('\n').to_string();
            if new_body != text {
                write(&path, new_body)
                    .with_context(|| format!("Unable to write `{}`", path.display()))?;
            }
        }
    }
    if changed {
        save_state(dir, state)?;
    }
    Ok(())
}

// --- C90 : migration blackboard existant (plan.md legacy) ---

/// Nom du fichier d'archive d'un ancien `plan.md` (C90).
pub const LEGACY_PLAN_ARCHIVE: &str = "plan.md.pre-refonte";

/// C90 : si un ancien `plan.md` existe dans le blackboard `dir`, l'archiver
/// en `plan.md.pre-refonte`, le supprimer du blackboard actif, purger la clé
/// `plan` de `state.yaml` et poser `backlog: PENDING`. Idempotent.
pub fn migrate_legacy_plan(dir: &Path, state: &mut BlackboardState) -> Result<()> {
    let plan_path = dir.join("plan.md");
    if !plan_path.exists() {
        return Ok(());
    }
    let archive = dir.join(LEGACY_PLAN_ARCHIVE);
    std::fs::rename(&plan_path, &archive).with_context(|| {
        format!(
            "Unable to archive `{}` -> `{}`",
            plan_path.display(),
            archive.display()
        )
    })?;
    // Purge la clé `plan` (structure sans champ dédié : rien à purger dans
    // BlackboardState, mais on s'assure qu'aucun résidu n'est conservé) et
    // pose `backlog: PENDING`.
    state.backlog = Some(SimpleState {
        status: None,
        verdict: Some(Verdict::Pending),
    });
    save_state(dir, state)?;
    Ok(())
}

// --- Accès typé par fichier ---

/// Lit l'état de `specs` (défaut `DRAFT` + `base_branch` vide si absent).
pub fn spec_state(dir: &Path) -> Result<SpecState> {
    let state = load_state(dir)?;
    Ok(state.specs.unwrap_or_default())
}

/// Lit l'état de `audit` (défaut PENDING/PENDING si absent).
pub fn audit_state(dir: &Path) -> Result<AuditState> {
    let state = load_state(dir)?;
    Ok(state.audit.unwrap_or_default())
}

/// Lit l'état `status`/`verdict` d'un fichier simple (backlog, review, …).
pub fn simple_state(dir: &Path, file: &str) -> Result<SimpleState> {
    let state = load_state(dir)?;
    let s = match state_key(file) {
        Some("review") => state.review,
        Some("fix") => state.fix,
        Some("architecture") => state.architecture,
        Some("backlog") => state.backlog,
        _ => bail!("Not a blackboard file: {file}"),
    };
    Ok(s.unwrap_or_default())
}

/// Valeurs par défaut d'un fichier simple absent de `state.yaml`.
fn default_simple(file: &str) -> SimpleState {
    match file {
        "fix.md" | "architecture.md" => SimpleState {
            status: Some(Status::Draft),
            verdict: None,
        },
        "review.md" => SimpleState {
            status: None,
            verdict: Some(Verdict::Pending),
        },
        _ => SimpleState::default(),
    }
}

/// État d'un fichier blackboard, avec valeurs par défaut si la clé est
/// manquante (correction C1 : fichiers créés par phase).
#[allow(dead_code)]
pub fn file_state_or_default(dir: &Path, file: &str) -> Result<BlackboardState> {
    let mut state = load_state(dir)?;
    if state_key(file).is_none() {
        bail!("Not a blackboard file: {file}");
    }
    if state.specs.is_none() && file == "specs.yaml" {
        state.specs = Some(SpecState::default());
    }
    if file == "audit.md" && state.audit.is_none() {
        state.audit = Some(AuditState::default());
    }
    for (f, slot) in [
        ("review.md", 0),
        ("fix.md", 1),
        ("architecture.md", 2),
        ("backlog.yaml", 3),
    ] {
        if file == f {
            let d = default_simple(f);
            match slot {
                0 => state.review.get_or_insert(d),
                1 => state.fix.get_or_insert(d),
                2 => state.architecture.get_or_insert(d),
                _ => state.backlog.get_or_insert(d),
            };
        }
    }
    Ok(state)
}

// --- Lecture legacy : paires clé/valeur d'un fichier depuis state.yaml ---

/// Lit les paires `clé: valeur` de l'état d'un fichier blackboard depuis
/// `state.yaml` (remplace l'ancienne lecture du état embarqué).
pub fn read_state_file(dir: &Path, file: &str) -> Result<Vec<(String, String)>> {
    let state = load_state(dir)?;
    let mut out = Vec::new();
    match state_key(file) {
        Some("specs") => {
            if let Some(s) = &state.specs {
                if let Some(st) = s.status {
                    out.push(("status".to_string(), st.as_str().to_string()));
                }
                if let Some(b) = &s.base_branch {
                    out.push(("base_branch".to_string(), b.clone()));
                }
            }
        }
        Some("audit") => {
            if let Some(a) = &state.audit {
                if let Some(v) = a.verdict {
                    out.push(("verdict".to_string(), v.as_str().to_string()));
                }
                if let Some(g) = a.gate {
                    out.push(("gate".to_string(), g.as_str().to_string()));
                }
            }
        }
        Some(k) => {
            let s = match k {
                "review" => &state.review,
                "exploration" => &state.exploration,
                "fix" => &state.fix,
                "architecture" => &state.architecture,
                "backlog" => &state.backlog,
                _ => &None,
            };
            if let Some(s) = s {
                if let Some(st) = s.status {
                    out.push(("status".to_string(), st.as_str().to_string()));
                }
                if let Some(v) = s.verdict {
                    out.push(("verdict".to_string(), v.as_str().to_string()));
                }
            }
        }
        None => bail!("Not a blackboard file: {file}"),
    }
    Ok(out)
}

// --- Écriture harnais seul : state.yaml ---

/// Met à jour des clés de l'état d'un fichier blackboard dans `state.yaml`
/// (écriture harnais seul). `file` est le nom du fichier (`specs.md`, …).
pub fn update_state_typed(dir: &Path, file: &str, updates: &[(&str, &str)]) -> Result<()> {
    let mut state = load_state(dir)?;
    let key = state_key(file).ok_or_else(|| anyhow::anyhow!("Not a blackboard file: {file}"))?;
    match key {
        "specs" => {
            let s = state.specs.get_or_insert_with(SpecState::default);
            for (k, v) in updates {
                match *k {
                    "status" => s.status = Some(Status::parse(v)?),
                    "base_branch" => s.base_branch = Some(v.to_string()),
                    other => bail!("Unknown state key `{other}` for specs"),
                }
            }
        }
        "audit" => {
            let a = state.audit.get_or_insert_with(AuditState::default);
            for (k, v) in updates {
                match *k {
                    "verdict" => a.verdict = Some(Verdict::parse(v)?),
                    "gate" => a.gate = Some(Gate::parse(v)?),
                    other => bail!("Unknown state key `{other}` for audit"),
                }
            }
        }
        _ => {
            let slot = match key {
                "review" => &mut state.review,
                "exploration" => &mut state.exploration,
                "fix" => &mut state.fix,
                "architecture" => &mut state.architecture,
                "backlog" => &mut state.backlog,
                _ => bail!("Not a blackboard file: {file}"),
            };
            let s = slot.get_or_insert_with(SimpleState::default);
            for (k, v) in updates {
                match *k {
                    "status" => s.status = Some(Status::parse(v)?),
                    "verdict" => s.verdict = Some(Verdict::parse(v)?),
                    other => bail!("Unknown state key `{other}` for {file}"),
                }
            }
        }
    }
    save_state(dir, &state)
}

// --- Corps Markdown pur ---

/// Enregistre le checksum SHA-256 du fichier `file` dans `state.yaml`.
///
/// Charge `state.yaml` directement (sans déclencher la migration legacy :
/// un bloc `---` liminaire conservé par `write_body` ne doit pas être
/// strippé au passage).
pub fn record_checksum(dir: &Path, file: &str) -> Result<()> {
    let path = dir.join(file);
    let content =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let sum = crate::utils::sha256(&content);
    let state_path = state_path(dir);
    let mut state: BlackboardState = if state_path.exists() {
        let text = read_to_string(&state_path)
            .with_context(|| format!("Unable to read `{}`", state_path.display()))?;
        serde_yaml_ng::from_str(&text)
            .with_context(|| format!("Malformed `{}`", state_path.display()))?
    } else {
        BlackboardState::default()
    };
    state
        .checksums
        .get_or_insert_with(HashMap::new)
        .insert(file.to_string(), sum);
    save_state(dir, &state)
}

/// **Écriture agent** : remplace le corps Markdown pur du fichier (le
/// état n'est plus jamais stocké dans le `.md` ; un éventuel bloc
/// `---` liminaire fourni par un agent est conservé tel quel).
pub fn write_body(dir: &Path, file: &str, body: &str) -> Result<()> {
    let path = dir.join(file);
    write(&path, body.trim_start_matches('\n'))
        .with_context(|| format!("Unable to write `{}`", path.display()))?;
    record_checksum(dir, file)?;
    Ok(())
}

/// Crée un fichier Blackboard : corps Markdown pur dans le `.md` + état par
/// défaut dans `state.yaml` (utilisé par l'initialisation et les tests).
#[allow(dead_code)]
pub fn write_blackboard_file(dir: &Path, file: &str, état: &str, body: &str) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    // Parse le bloc d'état fourni (format `clé: valeur`) et met à jour state.yaml.
    let pairs: Vec<(String, String)> = état
        .lines()
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    update_state_typed(dir, file, &refs)?;
    write_body(dir, file, body)?;
    record_checksum(dir, file)
}

// --- Déduction de phase ---

/// Les 5 phases du pipeline + fin de pipeline.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Phase1Spec,
    Phase2Audit,
    Phase3Plan,
    Phase4Exec,
    Phase5Review,
    EndOfPipeline,
}

impl Phase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Phase::Phase1Spec => "Phase 1 (Spec)",
            Phase::Phase2Audit => "Phase 2 (Audit)",
            Phase::Phase3Plan => "Phase 3 (Plan)",
            Phase::Phase4Exec => "Phase 4 (Exec)",
            Phase::Phase5Review => "Phase 5 (Review)",
            Phase::EndOfPipeline => "Fin de pipeline",
        }
    }

    /// Pilote actif de la phase (spec section 2).
    pub fn pilot(&self) -> &'static str {
        match self {
            Phase::Phase1Spec => "%specifier%",
            Phase::Phase2Audit => "%auditor%",
            Phase::Phase3Plan => "%planner%",
            Phase::Phase4Exec => "%lead%",
            Phase::Phase5Review => "%reviewer%",
            Phase::EndOfPipeline => "",
        }
    }
}

/// État typé de `specs` (pour la table de vérité).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecSnapshot {
    pub status: Status,
    pub base_branch: String,
}

/// État typé de `audit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditSnapshot {
    pub verdict: Verdict,
    pub gate: Gate,
}

/// État typé de `backlog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSnapshot {
    pub status: Status,
}

/// État typé de `review`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSnapshot {
    pub verdict: Verdict,
}

/// Déduit la phase courante uniquement des états des 4 fichiers
/// (table de vérité de la spec section 2).
///
/// C87 : la transition Phase 3 -> Phase 4 n'est déduite que quand
/// `backlog: APPROVED` — verrou posé exclusivement par `finish_backlog`,
/// qui exige déjà `specs: LOCKED` + `gate: APPROVED` (jamais
/// `audit: APPROVED`) + `architecture: APPROVED` + backlog non vide.
pub fn deduce_phase(
    spec: &SpecSnapshot,
    audit: &AuditSnapshot,
    plan: &PlanSnapshot,
    review: &ReviewSnapshot,
) -> Phase {
    if review.verdict == Verdict::Approved {
        return Phase::EndOfPipeline;
    }
    match spec.status {
        Status::Draft => Phase::Phase1Spec,
        Status::Locked => match audit.gate {
            Gate::Pending => Phase::Phase2Audit,
            Gate::Approved => match plan.status {
                Status::Draft => Phase::Phase3Plan,
                Status::Approved => match review.verdict {
                    // C56 : CHANGES_REQUESTED en Phase 5 -> retour Phase 1
                    // (specs DRAFT), la phase courante reflète ce choix.
                    Verdict::Pending => Phase::Phase4Exec,
                    Verdict::ChangesRequested => Phase::Phase1Spec,
                    _ => Phase::Phase5Review,
                },
                Status::Locked => Phase::Phase3Plan,
            },
        },
        Status::Approved => Phase::Phase1Spec,
    }
}

/// Déduit la phase courante depuis le dossier Blackboard `dir` (lecture de
/// `state.yaml`, avec valeurs par défaut pour les fichiers non créés — C1).
pub fn current_phase(dir: &Path) -> Result<Phase> {
    let state = load_state(dir)?;
    let spec = state.specs.clone().unwrap_or_default();
    let spec = SpecSnapshot {
        status: spec.status.unwrap_or(Status::Draft),
        base_branch: spec.base_branch.unwrap_or_default(),
    };
    let audit = state.audit.clone().unwrap_or_default();
    let audit = AuditSnapshot {
        verdict: audit.verdict.unwrap_or(Verdict::Pending),
        gate: audit.gate.unwrap_or(Gate::Pending),
    };
    let plan = state
        .backlog
        .clone()
        .unwrap_or_else(|| default_simple("backlog.yaml"));
    let plan = PlanSnapshot {
        status: plan.status.unwrap_or(Status::Draft),
    };
    let review = state
        .review
        .clone()
        .unwrap_or_else(|| default_simple("review.md"));
    let review = ReviewSnapshot {
        verdict: review.verdict.unwrap_or(Verdict::Pending),
    };
    let deduced = deduce_phase(&spec, &audit, &plan, &review);
    // Surcharge unidirectionnelle : une phase explicitement activée en
    // review fait avancer la déduction Phase 4 -> Phase 5 (ex. `:next` /
    // `:review` après épuisement du backlog, review encore PENDING).
    // Aucun retour arrière n'est jamais forcé.
    if deduced == Phase::Phase4Exec && state.active_phase.as_deref() == Some("review") {
        return Ok(Phase::Phase5Review);
    }
    // Phase 3 -> Phase 4 manuelle : `finish_backlog` pose `backlog: APPROVED`
    // (déduction Phase 4), mais la Phase 4 n'est réelle que quand elle a été
    // explicitement lancée (`:next` / `:exec` pose `active_phase: "exec"`).
    // Sinon on reste en Phase 3 (Plan) — la main n'est pas passée à Lead
    // automatiquement.
    if deduced == Phase::Phase4Exec && state.active_phase.as_deref() != Some("exec") {
        return Ok(Phase::Phase3Plan);
    }
    Ok(deduced)
}

/// Phase associée à un pilote de session (`%specifier%` -> Phase 1, …) ;
/// `None` pour `%dev%` (pas de phase propre).
pub fn pilot_phase(pilot: &str) -> Option<Phase> {
    match pilot {
        "%specifier%" => Some(Phase::Phase1Spec),
        "%auditor%" => Some(Phase::Phase2Audit),
        "%planner%" => Some(Phase::Phase3Plan),
        "%lead%" => Some(Phase::Phase4Exec),
        "%reviewer%" => Some(Phase::Phase5Review),
        _ => None,
    }
}

/// Phase courante réelle : si le pilote actif correspond à une phase
/// antérieure à la phase déduite de `state.yaml`, c'est celle du pilote.
pub fn current_phase_with_pilot(dir: &Path, dev_pilot: Option<&str>) -> Result<Phase> {
    let phase = current_phase(dir)?;
    // Fin de pipeline (Q6) : aucun pilote de phase antérieure ne rétrograde
    // la phase — `EndOfPipeline` reste la phase courante (menu de clôture).
    if phase == Phase::EndOfPipeline {
        return Ok(phase);
    }
    if let Some(p) = dev_pilot.and_then(pilot_phase)
        && (p as u8) < (phase as u8)
    {
        return Ok(p);
    }
    Ok(phase)
}

/// Vérifie l'intégrité des fichiers blackboard contre les checksums
/// enregistrés dans `state.yaml`. Retourne la liste des fichiers modifiés
/// hors harnais ; pour chacun, réinitialise les verrous (status/verdict
/// retombe à DRAFT/PENDING) via `update_state_typed` et recalcule le
/// checksum.
pub fn verify_blackboard_integrity(dir: &Path) -> Result<Vec<String>> {
    let state = load_state(dir)?;
    let Some(checksums) = state.checksums.clone() else {
        return Ok(Vec::new());
    };
    let mut tampered = Vec::new();
    for (file, expected) in &checksums {
        let path = dir.join(file);
        if !path.exists() {
            continue;
        }
        let content = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        if crate::utils::sha256(&content) != *expected {
            tampered.push(file.clone());
        }
    }
    for file in &tampered {
        // Reset des verrous du fichier modifié.
        if let Some(key) = state_key(file) {
            match key {
                "specs" => {
                    let _ = update_state_typed(dir, file, &[("status", "DRAFT")]);
                }
                "audit" => {
                    let _ = update_state_typed(
                        dir,
                        file,
                        &[("verdict", "PENDING"), ("gate", "PENDING")],
                    );
                }
                _ => {
                    let _ = update_state_typed(
                        dir,
                        file,
                        &[("status", "DRAFT"), ("verdict", "PENDING")],
                    );
                }
            }
        }
        // Recalcule le checksum sur le contenu actuel.
        let _ = record_checksum(dir, file);
    }
    Ok(tampered)
}

/// Phase courante du projet courant (dossier harness du cwd).
#[allow(dead_code)]
pub fn current_project_phase() -> Result<Phase> {
    let dir = crate::harness::project_harness_dir()?;
    current_phase(&dir)
}

#[cfg(test)]
mod tests {
    use super::{
        AuditSnapshot, AuditState, BlackboardState, Gate, LEGACY_PLAN_ARCHIVE, Phase, PlanSnapshot,
        ReviewSnapshot, SimpleState, SpecSnapshot, SpecState, Status, Verdict, active_phase,
        create_dir_all, current_phase, current_phase_with_pilot, current_pilot_checksums,
        deduce_phase, load_state, pilot_phase, read_state_file, read_to_string, repo_changed,
        repo_fingerprint, save_state, set_active_phase, set_repo_fingerprint, spec_state,
        state_path, update_state_typed, verify_blackboard_integrity, write, write_blackboard_file,
        write_body,
    };
    use std::env;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!(
            "penpen-state-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        create_dir_all(&d).unwrap();
        d
    }

    // --- state.yaml : sérialisation ---

    #[test]
    fn state_yaml_roundtrip() {
        let dir = tmp_dir("rt");
        let mut state = BlackboardState::default();
        state.specs = Some(SpecState {
            status: Some(Status::Locked),
            base_branch: Some("main".into()),
        });
        state.audit = Some(AuditState {
            verdict: Some(Verdict::Go),
            gate: Some(Gate::Approved),
        });
        state.backlog = Some(SimpleState {
            status: Some(Status::Approved),
            verdict: None,
        });
        save_state(&dir, &state).unwrap();
        let loaded = load_state(&dir).unwrap();
        assert_eq!(loaded, state);
        let text = read_to_string(state_path(&dir)).unwrap();
        assert!(text.contains("specs:"), "clé specs présente: {text}");
        assert!(text.contains("status: LOCKED"), "status sérialisé: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_phase_review_overrides_phase4_when_backlog_done() {
        let dir = tmp_dir("activephase");
        // Backlog APPROVED, toutes tâches done, review PENDING, specs LOCKED,
        // gate APPROVED : déduction seule -> Phase4Exec.
        let mut state = BlackboardState::default();
        state.specs = Some(SpecState {
            status: Some(Status::Locked),
            base_branch: Some("main".into()),
        });
        state.audit = Some(AuditState {
            verdict: Some(Verdict::Go),
            gate: Some(Gate::Approved),
        });
        state.backlog = Some(SimpleState {
            status: Some(Status::Approved),
            verdict: None,
        });
        state.review = Some(SimpleState {
            status: None,
            verdict: Some(Verdict::Pending),
        });
        save_state(&dir, &state).unwrap();
        // Sans active_phase=exec : la Phase 4 n'est pas lancée -> on reste en
        // Phase 3 (transition manuelle, pas de passage auto à Phase 4).
        assert_eq!(
            current_phase(&dir).unwrap(),
            Phase::Phase3Plan,
            "sans active_phase=exec: Phase3Plan"
        );
        // active_phase="exec" -> Phase4Exec (Phase 4 explicitement lancée).
        set_active_phase(&dir, "exec").unwrap();
        assert_eq!(
            current_phase(&dir).unwrap(),
            Phase::Phase4Exec,
            "avec active_phase=exec: Phase4Exec"
        );
        // active_phase="review" -> Phase5Review.
        set_active_phase(&dir, "review").unwrap();
        assert_eq!(active_phase(&dir).as_deref(), Some("review"));
        assert_eq!(
            current_phase(&dir).unwrap(),
            Phase::Phase5Review,
            "avec active_phase=review: Phase5Review"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_state_typed_writes_state_yaml_only() {
        let dir = tmp_dir("upd");
        write_blackboard_file(&dir, "review.md", "verdict: PENDING", "# review body").unwrap();
        update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")]).unwrap();
        let text = read_to_string(dir.join("review.md")).unwrap();
        assert_eq!(
            text, "# review body",
            "le .md reste du Markdown pur: {text}"
        );
        let pairs = read_state_file(&dir, "review.md").unwrap();
        assert_eq!(pairs, vec![("verdict".to_string(), "APPROVED".to_string())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- repo_fingerprint ---

    #[test]
    fn repo_fingerprint_set_get_roundtrip() {
        let dir = tmp_dir("fp");
        assert_eq!(
            repo_fingerprint(&dir),
            None,
            "absent par défaut (migration)"
        );
        set_repo_fingerprint(&dir, "abc123").unwrap();
        assert_eq!(repo_fingerprint(&dir).as_deref(), Some("abc123"));
        // Sérialisé dans state.yaml et absent quand None.
        let text = read_to_string(state_path(&dir)).unwrap();
        assert!(
            text.contains("repo_fingerprint: abc123"),
            "clé sérialisée: {text}"
        );
        let state = BlackboardState::default();
        save_state(&dir, &state).unwrap();
        let text = read_to_string(state_path(&dir)).unwrap();
        assert!(
            !text.contains("repo_fingerprint"),
            "skippé quand None: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repo_changed_comparison_logic() {
        assert!(
            repo_changed(None, "abc"),
            "session legacy sans empreinte = non vérifiable = orpheline"
        );
        assert!(
            !repo_changed(Some("abc"), "abc"),
            "identique = reprise normale"
        );
        assert!(
            repo_changed(Some("abc"), "def"),
            "différent = session orpheline"
        );
        assert!(repo_changed(Some(""), "abc"), "vide != courant");
    }

    // --- Migration legacy ---

    #[test]
    fn migration_moves_legacy_état_to_state_yaml() {
        let dir = tmp_dir("mig");
        write(
            dir.join("specs.md"),
            "---\nstatus: LOCKED\nbase_branch: main\n---\n\n# Spec\n\ncorps\n",
        )
        .unwrap();
        write(
            dir.join("audit.md"),
            "---\nverdict: GO\ngate: APPROVED\n---\n# Audit\n",
        )
        .unwrap();
        // Déclenche la migration via load_state (state.yaml absent).
        let state = load_state(&dir).unwrap();
        assert_eq!(state.specs.as_ref().unwrap().status, Some(Status::Locked));
        assert_eq!(
            state.specs.as_ref().unwrap().base_branch.as_deref(),
            Some("main")
        );
        assert_eq!(state.audit.as_ref().unwrap().verdict, Some(Verdict::Go));
        // C91 : specs.md legacy archivé en .pre-refonte, specs.yaml créé.
        assert!(!dir.join("specs.md").exists(), "specs.md archivé (C91)");
        assert!(
            dir.join(crate::harness::specs::LEGACY_SPECS_MD_ARCHIVE)
                .exists()
        );
        assert!(dir.join("specs.yaml").exists());
        // audit.md réécrit sans état.
        let audit = read_to_string(dir.join("audit.md")).unwrap();
        assert!(!audit.contains("---"), "état retiré de audit.md: {audit}");
        assert!(audit.contains("# Audit"));
        assert!(
            state_path(&dir).exists(),
            "state.yaml créé par la migration"
        );
        // Idempotent : second appel ne change rien.
        let state2 = load_state(&dir).unwrap();
        assert_eq!(state, state2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_does_not_overwrite_existing_state_keys() {
        let dir = tmp_dir("mig2");
        // state.yaml existe déjà avec specs LOCKED.
        let mut state = BlackboardState::default();
        state.specs = Some(SpecState {
            status: Some(Status::Locked),
            base_branch: Some("dev".into()),
        });
        save_state(&dir, &state).unwrap();
        // specs.md legacy dit DRAFT : la clé existante (LOCKED) prime.
        write(
            dir.join("specs.md"),
            "---\nstatus: DRAFT\nbase_branch: main\n---\n# Spec\n",
        )
        .unwrap();
        let loaded = load_state(&dir).unwrap();
        assert_eq!(loaded.specs.as_ref().unwrap().status, Some(Status::Locked));
        assert_eq!(
            loaded.specs.as_ref().unwrap().base_branch.as_deref(),
            Some("dev")
        );
        // C91 : specs.md archivé (specs.yaml absent -> migration one-shot).
        assert!(!dir.join("specs.md").exists());
        assert!(dir.join("specs.yaml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- C90 : migration plan.md legacy ---

    #[test]
    fn c90_migrates_legacy_plan_md() {
        let dir = tmp_dir("c90plan");
        // Blackboard legacy : plan.md APPROVED + tâches + backlog existant.
        write(
            dir.join("plan.md"),
            "---\nstatus: APPROVED\n---\n\n# Plan\n\n- [ ] T-1\n- [ ] T-2\n",
        )
        .unwrap();
        write(dir.join("backlog.yaml"), "tasks: []\n").unwrap();
        let mut state = BlackboardState::default();
        state.specs = Some(SpecState {
            status: Some(Status::Locked),
            base_branch: Some("main".into()),
        });
        state.audit = Some(AuditState {
            verdict: Some(Verdict::Go),
            gate: Some(Gate::Approved),
        });
        save_state(&dir, &state).unwrap();
        // Déclenche la migration via load_state.
        let loaded = load_state(&dir).unwrap();
        // plan.md archivé et supprimé du blackboard actif.
        assert!(
            !dir.join("plan.md").exists(),
            "plan.md supprimé du blackboard actif"
        );
        let archive = read_to_string(dir.join(LEGACY_PLAN_ARCHIVE)).unwrap();
        assert!(archive.contains("# Plan"), "contenu archivé: {archive}");
        // backlog posé à PENDING.
        assert_eq!(
            loaded.backlog.as_ref().unwrap().verdict,
            Some(Verdict::Pending),
            "backlog: PENDING posé"
        );
        // Phase déduite correcte : specs LOCKED + gate APPROVED + backlog PENDING -> Phase 3.
        assert_eq!(current_phase(&dir).unwrap(), Phase::Phase3Plan);
        // Idempotent.
        let loaded2 = load_state(&dir).unwrap();
        assert_eq!(loaded, loaded2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- write_body : Markdown pur ---

    #[test]
    fn write_body_writes_pure_markdown() {
        let dir = tmp_dir("body");
        write_blackboard_file(
            &dir,
            "audit.md",
            "verdict: PENDING\ngate: PENDING",
            "# old body",
        )
        .unwrap();
        write_body(&dir, "audit.md", "# Nouveau corps\n\ntexte agent\n").unwrap();
        let content = read_to_string(dir.join("audit.md")).unwrap();
        assert_eq!(
            content, "# Nouveau corps\n\ntexte agent\n",
            "Markdown pur: {content}"
        );
        // L'état est intact dans state.yaml.
        let pairs = read_state_file(&dir, "audit.md").unwrap();
        assert!(pairs.contains(&("verdict".to_string(), "PENDING".to_string())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_body_keeps_leading_delimiter_block_as_is() {
        // Depuis C36, les locks vivent dans state.yaml : un bloc `---`
        // liminaire fourni par un agent est conservé tel quel par write_body.
        // NB : toute lecture ultérieure via load_state déclenche la migration
        // legacy qui strippe le bloc du .md, donc on vérifie le contenu brut
        // du fichier juste après l'écriture.
        let dir = tmp_dir("dupfm");
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# ancien corps").unwrap();
        write_body(
            &dir,
            "architecture.md",
            "---\nstatus: APPROVED\n---\n# corps agent\n",
        )
        .unwrap();
        let content = read_to_string(dir.join("architecture.md")).unwrap();
        assert_eq!(
            content, "---\nstatus: APPROVED\n---\n# corps agent\n",
            "bloc `---` conservé: {content}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_body_accepts_unclosed_leading_delimiter() {
        // Plus de rejet : un `---` liminaire non fermé est écrit tel quel.
        let dir = tmp_dir("badfm");
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# ancien corps").unwrap();
        write_body(
            &dir,
            "architecture.md",
            "---\nstatus: APPROVED\n# corps sans fermeture",
        )
        .unwrap();
        let content = read_to_string(dir.join("architecture.md")).unwrap();
        assert_eq!(
            content, "---\nstatus: APPROVED\n# corps sans fermeture",
            "écrit tel quel: {content}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Table de vérité des phases ---

    fn spec(status: Status) -> SpecSnapshot {
        SpecSnapshot {
            status,
            base_branch: "main".into(),
        }
    }
    fn audit(verdict: Verdict, gate: Gate) -> AuditSnapshot {
        AuditSnapshot { verdict, gate }
    }
    fn plan(status: Status) -> PlanSnapshot {
        PlanSnapshot { status }
    }
    fn review(verdict: Verdict) -> ReviewSnapshot {
        ReviewSnapshot { verdict }
    }

    #[test]
    fn phase_truth_table() {
        assert_eq!(
            deduce_phase(
                &spec(Status::Draft),
                &audit(Verdict::Pending, Gate::Pending),
                &plan(Status::Draft),
                &review(Verdict::Pending)
            ),
            Phase::Phase1Spec
        );
        assert_eq!(
            deduce_phase(
                &spec(Status::Locked),
                &audit(Verdict::Pending, Gate::Pending),
                &plan(Status::Draft),
                &review(Verdict::Pending)
            ),
            Phase::Phase2Audit
        );
        assert_eq!(
            deduce_phase(
                &spec(Status::Locked),
                &audit(Verdict::Go, Gate::Approved),
                &plan(Status::Draft),
                &review(Verdict::Pending)
            ),
            Phase::Phase3Plan
        );
        assert_eq!(
            deduce_phase(
                &spec(Status::Locked),
                &audit(Verdict::Go, Gate::Approved),
                &plan(Status::Approved),
                &review(Verdict::Pending)
            ),
            Phase::Phase4Exec
        );
        assert_eq!(
            deduce_phase(
                &spec(Status::Locked),
                &audit(Verdict::Go, Gate::Approved),
                &plan(Status::Approved),
                &review(Verdict::ChangesRequested)
            ),
            // C56 : CHANGES_REQUESTED -> retour Phase 1 (specifier).
            Phase::Phase1Spec
        );
        assert_eq!(
            deduce_phase(
                &spec(Status::Locked),
                &audit(Verdict::Go, Gate::Approved),
                &plan(Status::Approved),
                &review(Verdict::Go)
            ),
            Phase::Phase5Review
        );
        assert_eq!(
            deduce_phase(
                &spec(Status::Draft),
                &audit(Verdict::Pending, Gate::Pending),
                &plan(Status::Draft),
                &review(Verdict::Approved)
            ),
            Phase::EndOfPipeline
        );
    }

    #[test]
    fn current_phase_reads_state_yaml() {
        let dir = tmp_dir("phase");
        write_blackboard_file(
            &dir,
            "specs.md",
            "status: DRAFT\nbase_branch: main",
            "# spec",
        )
        .unwrap();
        write_blackboard_file(
            &dir,
            "audit.md",
            "verdict: PENDING\ngate: PENDING",
            "# audit",
        )
        .unwrap();
        write_blackboard_file(&dir, "review.md", "verdict: PENDING", "# review").unwrap();
        assert_eq!(current_phase(&dir).unwrap(), Phase::Phase1Spec);
        update_state_typed(&dir, "specs.md", &[("status", "LOCKED")]).unwrap();
        assert_eq!(current_phase(&dir).unwrap(), Phase::Phase2Audit);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_labels_and_pilots() {
        assert_eq!(Phase::Phase1Spec.pilot(), "%specifier%");
        assert_eq!(Phase::Phase5Review.pilot(), "%reviewer%");
        assert!(!Phase::Phase4Exec.as_str().is_empty());
    }

    #[test]
    fn parse_all_verdict_and_status_values() {
        for v in ["PENDING", "GO", "BLOCKED", "APPROVED", "CHANGES_REQUESTED"] {
            assert!(Verdict::parse(v).is_ok(), "verdict {v}");
        }
        for v in ["DRAFT", "LOCKED", "APPROVED"] {
            assert!(Status::parse(v).is_ok(), "status {v}");
        }
        assert!(Status::parse("WIP").is_err());
        assert!(Verdict::parse("MAYBE").is_err());
        assert!(Gate::parse("MAYBE").is_err());
    }

    // --- Point 5 : phase courante réelle (pilote) ---

    #[test]
    fn pilot_phase_maps_each_pilot() {
        assert_eq!(pilot_phase("%specifier%"), Some(Phase::Phase1Spec));
        assert_eq!(pilot_phase("%auditor%"), Some(Phase::Phase2Audit));
        assert_eq!(pilot_phase("%planner%"), Some(Phase::Phase3Plan));
        assert_eq!(pilot_phase("%lead%"), Some(Phase::Phase4Exec));
        assert_eq!(pilot_phase("%reviewer%"), Some(Phase::Phase5Review));
        assert_eq!(pilot_phase("%dev%"), None);
    }

    #[test]
    fn current_phase_with_pilot_prefers_earlier_pilot_phase() {
        let dir = tmp_dir("pilot");
        // state.yaml : specs LOCKED + audit GO/APPROVED -> phase déduite P3.
        let mut state = BlackboardState::default();
        state.specs = Some(SpecState {
            status: Some(Status::Locked),
            base_branch: Some("main".into()),
        });
        state.audit = Some(AuditState {
            verdict: Some(Verdict::Go),
            gate: Some(Gate::Approved),
        });
        save_state(&dir, &state).unwrap();
        assert_eq!(current_phase(&dir).unwrap(), Phase::Phase3Plan);
        // Pilote %specifier% (P1) < P3 -> phase réelle = P1.
        assert_eq!(
            current_phase_with_pilot(&dir, Some("%specifier%")).unwrap(),
            Phase::Phase1Spec
        );
        // Pilote %planner% (P3) == P3 -> inchangé.
        assert_eq!(
            current_phase_with_pilot(&dir, Some("%planner%")).unwrap(),
            Phase::Phase3Plan
        );
        // Sans pilote -> phase déduite.
        assert_eq!(
            current_phase_with_pilot(&dir, None).unwrap(),
            Phase::Phase3Plan
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Point 3 : checksums blackboard ---

    #[test]
    fn write_body_records_checksum_and_verify_detects_tampering() {
        let dir = tmp_dir("cksum");
        write_blackboard_file(
            &dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        // Checksum enregistré.
        let state = load_state(&dir).unwrap();
        assert!(state.checksums.as_ref().unwrap().contains_key("specs.yaml"));
        // Aucun tampering -> liste vide.
        assert!(verify_blackboard_integrity(&dir).unwrap().is_empty());
        // Modification hors harnais.
        std::fs::write(dir.join("specs.yaml"), "objectives: []\n# modifié\n").unwrap();
        let tampered = verify_blackboard_integrity(&dir).unwrap();
        assert_eq!(tampered, vec!["specs.yaml".to_string()]);
        // Verrou réinitialisé.
        let s = spec_state(&dir).unwrap();
        assert_eq!(s.status, Some(Status::Draft));
        // Checksum recalculé -> plus de tampering.
        assert!(verify_blackboard_integrity(&dir).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pilot_checksums_detect_unchanged_files() {
        let dir = tmp_dir("pilotck");
        write_blackboard_file(
            &dir,
            "specs.yaml",
            "status: LOCKED\nbase_branch: main",
            "objectives: []\n",
        )
        .unwrap();
        let sums = current_pilot_checksums(&dir, "specs");
        assert!(sums.contains_key("specs.yaml"));
        // Fichier inchangé -> mêmes checksums.
        let sums2 = current_pilot_checksums(&dir, "specs");
        assert_eq!(sums, sums2);
        // Fichier modifié -> checksum différent.
        std::fs::write(dir.join("specs.yaml"), "objectives: []\n# modifié\n").unwrap();
        let sums3 = current_pilot_checksums(&dir, "specs");
        assert_ne!(sums, sums3);
        // last_pilot_checksums sérialisé dans state.yaml.
        let mut state = load_state(&dir).unwrap();
        state.last_pilot_checksums = Some(sums3.clone());
        save_state(&dir, &state).unwrap();
        let reloaded = load_state(&dir).unwrap();
        assert_eq!(reloaded.last_pilot_checksums, Some(sums3));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
