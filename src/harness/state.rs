//! Blackboard lock state (`state.yaml`) & phase deduction.
//!
//! - A **single YAML state file** at the root of the project's harness
//!   directory: `state.yaml`, one key per blackboard file (`specs`, `audit`,
//!   `review`, `exploration`, `fix`, `architecture`, `backlog`), holding the
//!   lock fields (`status`, `base_branch`, `verdict`, `gate`);
//! - **Only the harness writes this file**: `update_state_typed`,
//!   `finish_*`, automatic transitions and `init_blackboard` read/write
//!   `state.yaml`;
//! - Blackboard files (`audit.md`, …) are **pure Markdown**, without any
//!   `---` state block: `write_body` writes the body as is (a leading `---`
//!   block provided by an agent is kept untouched — locks live in
//!   `state.yaml`);
//! - **Startup migration**: if an existing blackboard file still contains an
//!   embedded state, it is moved into `state.yaml` (if the key is missing) and
//!   the `.md` is rewritten without it (idempotent);
//! - The current phase (Phase 1..5 + end of pipeline) is deduced from
//!   `state.yaml` only.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{create_dir_all, read_to_string, write};
use std::path::Path;

// --- Closed vocabulary ---

/// Possible values of `status` (specs.yaml, …).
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

/// Possible values of `verdict` (audit.md, review.md).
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

/// Possible values of `gate` (audit.md).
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

// --- Typed structures per file ---

/// State of `specs` in `state.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpecState {
    pub status: Option<Status>,
    pub base_branch: Option<String>,
}

/// State of `audit` in `state.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AuditState {
    pub verdict: Option<Verdict>,
    pub gate: Option<Gate>,
}

/// State of `backlog` / `review` / `exploration` / `fix` / `architecture`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SimpleState {
    pub status: Option<Status>,
    pub verdict: Option<Verdict>,
}

/// Full blackboard state, serialized in `state.yaml` (one key per file,
/// without the extension).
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
    /// SHA-256 checksums of the blackboard files (integrity).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksums: Option<HashMap<String, String>>,
    /// Checksums of the files written by the pilot at the last phase launch:
    /// if identical at the next launch, the pilot is not restarted (files
    /// unchanged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_pilot_checksums: Option<HashMap<String, String>>,
    /// Last phase explicitly activated by a command (`:specs`, `:audit`,
    /// `:plan`, `:exec`, `:review`, `:next`, `:dev` resume). Overrides the
    /// deduced phase only to move forward (e.g. `"review"` when the deduction
    /// stays in Phase 4). `None` = no override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_phase: Option<String>,
    /// Git repository fingerprint (`git rev-parse HEAD` at initial bootstrap,
    /// the project's base commit). Lets a resume detect that the current
    /// directory is no longer the same repository as the session's.
    /// `None` = legacy session (older build): unknown fingerprint, the resume
    /// is treated as orphaned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_fingerprint: Option<String>,
}

/// `true` if the current repository no longer matches the one recorded in the
/// session. Missing `saved` = legacy session without a fingerprint: the state
/// left behind cannot be verified, the session is considered orphaned.
pub fn repo_changed(saved: Option<&str>, current: &str) -> bool {
    match saved {
        Some(s) => s != current,
        None => true,
    }
}

/// Names of the Blackboard files (the `explorations/` directory is not listed
/// here).
pub const BLACKBOARD_FILES: [&str; 5] = [
    "specs.yaml",
    "audit.md",
    "review.md",
    "fix.md",
    "architecture.md",
];

/// Files written by each phase's pilot (a pilot whose files have not changed
/// is not restarted).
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

/// Current checksums of the files of `phase`'s pilot (existing files only).
/// Compared with `last_pilot_checksums`.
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

/// `state.yaml` key of a blackboard file (`specs.yaml` -> `specs`).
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

/// Default values of a Blackboard file (files are created per phase). `None`
/// for `specs.yaml` (created at init with the current `base_branch`) or an
/// unknown name.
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

/// Phase whose entry creates a Blackboard file.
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

// --- state.yaml: read / write ---

/// Path of the `state.yaml` state file in the harness directory `dir`.
pub fn state_path(dir: &Path) -> std::path::PathBuf {
    dir.join("state.yaml")
}

/// Loads `state.yaml`; if missing, attempts the migration from embedded
/// states (idempotent), then returns the state (possibly with default values
/// for files not created yet).
pub fn load_state(dir: &Path) -> Result<BlackboardState> {
    let path = state_path(dir);
    if path.exists() {
        let text = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        let mut state: BlackboardState = serde_yaml_ng::from_str(&text)
            .with_context(|| format!("Malformed `{}`", path.display()))?;
        migrate_legacy_header(dir, &mut state)?;
        migrate_legacy_plan(dir, &mut state)?;
        // One-shot migration specs.md -> specs.md.pre-migration + specs.yaml.
        crate::harness::specs::migrate_legacy_specs_md(dir)?;
        Ok(state)
    } else {
        let mut state = BlackboardState::default();
        // Legacy specs.md first: its embedded state moves to state.yaml.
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

/// Writes `state.yaml` (harness only).
pub fn save_state(dir: &Path, state: &BlackboardState) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = serde_yaml_ng::to_string(state).context("Unable to serialize `state.yaml`")?;
    write(state_path(dir), text)
        .with_context(|| format!("Unable to write `{}`", state_path(dir).display()))?;
    Ok(())
}

/// Stores the last explicitly activated phase (`"specs"`, `"audit"`,
/// `"plan"`, `"exec"`, `"review"`) in `state.yaml`.
pub fn set_active_phase(dir: &Path, phase: &str) -> Result<()> {
    let mut state = load_state(dir)?;
    state.active_phase = Some(phase.to_string());
    save_state(dir, &state)
}

/// Last explicitly activated phase, or `None` if never set.
#[allow(dead_code)]
pub fn active_phase(dir: &Path) -> Option<String> {
    load_state(dir).ok()?.active_phase
}

/// Stores the Git repository fingerprint (`git rev-parse HEAD` at initial
/// bootstrap) in `state.yaml`.
pub fn set_repo_fingerprint(dir: &Path, fingerprint: &str) -> Result<()> {
    let mut state = load_state(dir)?;
    state.repo_fingerprint = Some(fingerprint.to_string());
    save_state(dir, &state)
}

/// Repository fingerprint recorded in `state.yaml`, or `None` (legacy session).
#[allow(dead_code)]
pub fn repo_fingerprint(dir: &Path) -> Option<String> {
    load_state(dir).ok()?.repo_fingerprint
}

// --- Migration: embedded state -> state.yaml ---

/// Extracts the leading `---\n...\n---` state block of `text` if it is
/// well-formed; returns `(pairs, body)` or `None` if missing.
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

/// Applies the `key: value` pairs of a legacy state to the `state.yaml` key
/// matching the file `file`.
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

/// Startup migration: for each existing blackboard file that still contains
/// an embedded state, move that state into `state` (if the key is missing)
/// then rewrite the `.md` without it.
/// Idempotent. If `state` was modified, `state.yaml` is rewritten.
pub fn migrate_legacy_header(dir: &Path, state: &mut BlackboardState) -> Result<()> {
    let mut changed = false;
    for file in BLACKBOARD_FILES {
        let path = dir.join(file);
        if !path.exists() {
            continue;
        }
        // Legacy specs.md is archived separately (migrate_legacy_specs_md), not
        // handled as an active blackboard file with an embedded state.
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

// --- Migration of an existing blackboard (legacy plan.md) ---

/// Archive file name for a legacy `plan.md`.
pub const LEGACY_PLAN_ARCHIVE: &str = "plan.md.pre-migration";

/// If a legacy `plan.md` exists in the blackboard `dir`, archives it as
/// `plan.md.pre-migration`, removing it from the active blackboard, and sets
/// `backlog: PENDING`. Idempotent.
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
    // Set `backlog: PENDING`. The legacy `plan` key needs no purge: it has no
    // field in BlackboardState, so it is dropped on save.
    state.backlog = Some(SimpleState {
        status: None,
        verdict: Some(Verdict::Pending),
    });
    save_state(dir, state)?;
    Ok(())
}

// --- Typed access per file ---

/// Reads the state of `specs` (empty fields if missing).
pub fn spec_state(dir: &Path) -> Result<SpecState> {
    let state = load_state(dir)?;
    Ok(state.specs.unwrap_or_default())
}

/// Reads the state of `audit` (empty fields if missing).
pub fn audit_state(dir: &Path) -> Result<AuditState> {
    let state = load_state(dir)?;
    Ok(state.audit.unwrap_or_default())
}

/// Reads the `status`/`verdict` state of a simple file (backlog, review, …).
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

/// Default values of a simple file missing from `state.yaml`.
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

/// State of a blackboard file, with default values if the key is missing
/// (files are created per phase).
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

// --- Key/value pairs of a file from state.yaml ---

/// Reads the `key: value` pairs of a blackboard file's state from
/// `state.yaml`.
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

// --- Harness-only writes: state.yaml ---

/// Updates state keys of a blackboard file in `state.yaml` (harness-only
/// write). `file` is the file name (`specs.yaml`, …).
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

// --- Pure Markdown body ---

/// Records the SHA-256 checksum of the file `file` in `state.yaml`.
///
/// Loads `state.yaml` directly (without triggering the legacy migration: a
/// leading `---` block kept by `write_body` must not be stripped along the
/// way).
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

/// **Agent write**: replaces the pure Markdown body of the file (the state is
/// never stored in the `.md`; a leading `---` block provided by an agent is
/// kept as is).
pub fn write_body(dir: &Path, file: &str, body: &str) -> Result<()> {
    let path = dir.join(file);
    write(&path, body.trim_start_matches('\n'))
        .with_context(|| format!("Unable to write `{}`", path.display()))?;
    record_checksum(dir, file)?;
    Ok(())
}

/// Creates a Blackboard file: pure Markdown body in the `.md` + default state
/// in `state.yaml` (used by initialization and tests).
#[allow(dead_code)]
pub fn write_blackboard_file(dir: &Path, file: &str, header: &str, body: &str) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    // Parse the provided state block (`key: value` format) and update state.yaml.
    let pairs: Vec<(String, String)> = header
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

// --- Phase deduction ---

/// The 5 pipeline phases + end of pipeline.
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
            Phase::EndOfPipeline => "End of pipeline",
        }
    }

    /// Active pilot of the phase.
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

/// Typed state of `specs` (for the truth table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecSnapshot {
    pub status: Status,
    pub base_branch: String,
}

/// Typed state of `audit`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditSnapshot {
    pub verdict: Verdict,
    pub gate: Gate,
}

/// Typed state of `backlog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSnapshot {
    pub status: Status,
}

/// Typed state of `review`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSnapshot {
    pub verdict: Verdict,
}

/// Deduces the current phase solely from the states of the 4 files (truth
/// table).
///
/// The Phase 3 -> Phase 4 transition is only deduced when
/// `backlog: APPROVED` — a lock set exclusively by `finish_backlog`, which
/// already requires `specs: LOCKED` + `gate: APPROVED` (never
/// `audit: APPROVED`) + `architecture: APPROVED` + non-empty backlog.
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
                    // CHANGES_REQUESTED in Phase 5 -> back to Phase 1 (specs
                    // DRAFT), the current phase reflects that choice.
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

/// Deduces the current phase from the Blackboard directory `dir` (reads
/// `state.yaml`, with default values for files not created yet).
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
    // One-way override: a phase explicitly activated as review moves the
    // deduction forward from Phase 4 to Phase 5 (e.g. `:next` / `:review` once
    // the backlog is exhausted, review still PENDING).
    // Going backwards is never forced.
    if deduced == Phase::Phase4Exec && state.active_phase.as_deref() == Some("review") {
        return Ok(Phase::Phase5Review);
    }
    // Manual Phase 3 -> Phase 4: `finish_backlog` sets `backlog: APPROVED`
    // (Phase 4 deduced), but Phase 4 is only real once it has been explicitly
    // started (`:next` / `:exec` sets `active_phase: "exec"`).
    // Otherwise stay in Phase 3 (Plan) — control is not handed to Lead
    // automatically.
    if deduced == Phase::Phase4Exec && state.active_phase.as_deref() != Some("exec") {
        return Ok(Phase::Phase3Plan);
    }
    Ok(deduced)
}

/// Phase associated with a session pilot (`%specifier%` -> Phase 1, …);
/// `None` for `%dev%` (no phase of its own).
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

/// Actual current phase: if the active pilot belongs to a phase earlier than
/// the one deduced from `state.yaml`, the pilot's phase wins.
pub fn current_phase_with_pilot(dir: &Path, dev_pilot: Option<&str>) -> Result<Phase> {
    let phase = current_phase(dir)?;
    // End of pipeline: no pilot of an earlier phase downgrades the phase —
    // `EndOfPipeline` remains the current phase (close menu).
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

/// Verifies the integrity of the blackboard files against the checksums
/// recorded in `state.yaml`. Returns the list of files modified outside the
/// harness; for each one, resets the locks (status/verdict falls back to
/// DRAFT/PENDING) via `update_state_typed` and recomputes the checksum.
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
        // Reset the locks of the modified file.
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
        // Recompute the checksum on the current content.
        let _ = record_checksum(dir, file);
    }
    Ok(tampered)
}

/// Current phase of the current project (harness directory of the cwd).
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

    // --- state.yaml: serialization ---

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
        assert!(text.contains("specs:"), "specs key present: {text}");
        assert!(text.contains("status: LOCKED"), "status serialized: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_phase_review_overrides_phase4_when_backlog_done() {
        let dir = tmp_dir("activephase");
        // Backlog APPROVED, all tasks done, review PENDING, specs LOCKED,
        // gate APPROVED: deduction alone -> Phase4Exec.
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
        // Without active_phase=exec: Phase 4 is not started -> stay in Phase 3
        // (manual transition, no automatic move to Phase 4).
        assert_eq!(
            current_phase(&dir).unwrap(),
            Phase::Phase3Plan,
            "without active_phase=exec: Phase3Plan"
        );
        // active_phase="exec" -> Phase4Exec (Phase 4 explicitly started).
        set_active_phase(&dir, "exec").unwrap();
        assert_eq!(
            current_phase(&dir).unwrap(),
            Phase::Phase4Exec,
            "with active_phase=exec: Phase4Exec"
        );
        // active_phase="review" -> Phase5Review.
        set_active_phase(&dir, "review").unwrap();
        assert_eq!(active_phase(&dir).as_deref(), Some("review"));
        assert_eq!(
            current_phase(&dir).unwrap(),
            Phase::Phase5Review,
            "with active_phase=review: Phase5Review"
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
            "the .md stays pure Markdown: {text}"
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
            "missing by default (migration)"
        );
        set_repo_fingerprint(&dir, "abc123").unwrap();
        assert_eq!(repo_fingerprint(&dir).as_deref(), Some("abc123"));
        // Serialized in state.yaml and missing when None.
        let text = read_to_string(state_path(&dir)).unwrap();
        assert!(
            text.contains("repo_fingerprint: abc123"),
            "key serialized: {text}"
        );
        let state = BlackboardState::default();
        save_state(&dir, &state).unwrap();
        let text = read_to_string(state_path(&dir)).unwrap();
        assert!(
            !text.contains("repo_fingerprint"),
            "skipped when None: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repo_changed_comparison_logic() {
        assert!(
            repo_changed(None, "abc"),
            "legacy session without fingerprint = unverifiable = orphaned"
        );
        assert!(
            !repo_changed(Some("abc"), "abc"),
            "identical = normal resume"
        );
        assert!(
            repo_changed(Some("abc"), "def"),
            "different = orphaned session"
        );
        assert!(repo_changed(Some(""), "abc"), "empty != current");
    }

    // --- Legacy migration ---

    #[test]
    fn migration_moves_legacy_header_to_state_yaml() {
        let dir = tmp_dir("mig");
        write(
            dir.join("specs.md"),
            "---\nstatus: LOCKED\nbase_branch: main\n---\n\n# Spec\n\nbody\n",
        )
        .unwrap();
        write(
            dir.join("audit.md"),
            "---\nverdict: GO\ngate: APPROVED\n---\n# Audit\n",
        )
        .unwrap();
        // Trigger the migration via load_state (state.yaml missing).
        let state = load_state(&dir).unwrap();
        assert_eq!(state.specs.as_ref().unwrap().status, Some(Status::Locked));
        assert_eq!(
            state.specs.as_ref().unwrap().base_branch.as_deref(),
            Some("main")
        );
        assert_eq!(state.audit.as_ref().unwrap().verdict, Some(Verdict::Go));
        // Legacy specs.md archived as .pre-migration, specs.yaml created.
        assert!(!dir.join("specs.md").exists(), "specs.md archived");
        assert!(
            dir.join(crate::harness::specs::LEGACY_SPECS_MD_ARCHIVE)
                .exists()
        );
        assert!(dir.join("specs.yaml").exists());
        // audit.md rewritten without the state.
        let audit = read_to_string(dir.join("audit.md")).unwrap();
        assert!(!audit.contains("---"), "state removed from audit.md: {audit}");
        assert!(audit.contains("# Audit"));
        assert!(
            state_path(&dir).exists(),
            "state.yaml created by the migration"
        );
        // Idempotent: a second call changes nothing.
        let state2 = load_state(&dir).unwrap();
        assert_eq!(state, state2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_does_not_overwrite_existing_state_keys() {
        let dir = tmp_dir("mig2");
        // state.yaml already exists with specs LOCKED.
        let mut state = BlackboardState::default();
        state.specs = Some(SpecState {
            status: Some(Status::Locked),
            base_branch: Some("dev".into()),
        });
        save_state(&dir, &state).unwrap();
        // Legacy specs.md says DRAFT: the existing key (LOCKED) wins.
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
        // specs.md archived (specs.yaml missing -> one-shot migration).
        assert!(!dir.join("specs.md").exists());
        assert!(dir.join("specs.yaml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Legacy plan.md migration ---

    #[test]
    fn migrates_legacy_plan_md() {
        let dir = tmp_dir("plan");
        // Legacy blackboard: plan.md APPROVED + tasks + existing backlog.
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
        // Trigger the migration via load_state.
        let loaded = load_state(&dir).unwrap();
        // plan.md archived and removed from the active blackboard.
        assert!(
            !dir.join("plan.md").exists(),
            "plan.md removed from the active blackboard"
        );
        let archive = read_to_string(dir.join(LEGACY_PLAN_ARCHIVE)).unwrap();
        assert!(archive.contains("# Plan"), "archived content: {archive}");
        // backlog set to PENDING.
        assert_eq!(
            loaded.backlog.as_ref().unwrap().verdict,
            Some(Verdict::Pending),
            "backlog: PENDING set"
        );
        // Correct deduced phase: specs LOCKED + gate APPROVED + backlog PENDING -> Phase 3.
        assert_eq!(current_phase(&dir).unwrap(), Phase::Phase3Plan);
        // Idempotent.
        let loaded2 = load_state(&dir).unwrap();
        assert_eq!(loaded, loaded2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- write_body: pure Markdown ---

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
        write_body(&dir, "audit.md", "# New body\n\nagent text\n").unwrap();
        let content = read_to_string(dir.join("audit.md")).unwrap();
        assert_eq!(
            content, "# New body\n\nagent text\n",
            "Pure Markdown: {content}"
        );
        // The state is intact in state.yaml.
        let pairs = read_state_file(&dir, "audit.md").unwrap();
        assert!(pairs.contains(&("verdict".to_string(), "PENDING".to_string())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_body_keeps_leading_delimiter_block_as_is() {
        // Locks live in state.yaml: a leading `---` block provided by an agent
        // is kept as is by write_body.
        // NB: any later read via load_state triggers the legacy migration, which
        // strips the block from the .md, so check the raw file content right
        // after the write.
        let dir = tmp_dir("dupfm");
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# old body").unwrap();
        write_body(
            &dir,
            "architecture.md",
            "---\nstatus: APPROVED\n---\n# agent body\n",
        )
        .unwrap();
        let content = read_to_string(dir.join("architecture.md")).unwrap();
        assert_eq!(
            content, "---\nstatus: APPROVED\n---\n# agent body\n",
            "`---` block kept: {content}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_body_accepts_unclosed_leading_delimiter() {
        // An unclosed leading `---` is not rejected: it is written as is.
        let dir = tmp_dir("badfm");
        write_blackboard_file(&dir, "architecture.md", "status: DRAFT", "# old body").unwrap();
        write_body(
            &dir,
            "architecture.md",
            "---\nstatus: APPROVED\n# body without closing",
        )
        .unwrap();
        let content = read_to_string(dir.join("architecture.md")).unwrap();
        assert_eq!(
            content, "---\nstatus: APPROVED\n# body without closing",
            "written as is: {content}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Phase truth table ---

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
            // CHANGES_REQUESTED -> back to Phase 1 (specifier).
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

    // --- Actual current phase (pilot) ---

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
        // state.yaml: specs LOCKED + audit GO/APPROVED -> deduced Phase 3.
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
        // Pilot %specifier% (Phase 1) < Phase 3 -> actual phase = Phase 1.
        assert_eq!(
            current_phase_with_pilot(&dir, Some("%specifier%")).unwrap(),
            Phase::Phase1Spec
        );
        // Pilot %planner% (Phase 3) == Phase 3 -> unchanged.
        assert_eq!(
            current_phase_with_pilot(&dir, Some("%planner%")).unwrap(),
            Phase::Phase3Plan
        );
        // No pilot -> deduced phase.
        assert_eq!(
            current_phase_with_pilot(&dir, None).unwrap(),
            Phase::Phase3Plan
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Blackboard checksums ---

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
        // Checksum recorded.
        let state = load_state(&dir).unwrap();
        assert!(state.checksums.as_ref().unwrap().contains_key("specs.yaml"));
        // No tampering -> empty list.
        assert!(verify_blackboard_integrity(&dir).unwrap().is_empty());
        // Modification outside the harness.
        std::fs::write(dir.join("specs.yaml"), "objectives: []\n# modified\n").unwrap();
        let tampered = verify_blackboard_integrity(&dir).unwrap();
        assert_eq!(tampered, vec!["specs.yaml".to_string()]);
        // Lock reset.
        let s = spec_state(&dir).unwrap();
        assert_eq!(s.status, Some(Status::Draft));
        // Checksum recomputed -> no more tampering.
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
        // Unchanged file -> same checksums.
        let sums2 = current_pilot_checksums(&dir, "specs");
        assert_eq!(sums, sums2);
        // Modified file -> different checksum.
        std::fs::write(dir.join("specs.yaml"), "objectives: []\n# modified\n").unwrap();
        let sums3 = current_pilot_checksums(&dir, "specs");
        assert_ne!(sums, sums3);
        // last_pilot_checksums serialized in state.yaml.
        let mut state = load_state(&dir).unwrap();
        state.last_pilot_checksums = Some(sums3.clone());
        save_state(&dir, &state).unwrap();
        let reloaded = load_state(&dir).unwrap();
        assert_eq!(reloaded.last_pilot_checksums, Some(sums3));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
