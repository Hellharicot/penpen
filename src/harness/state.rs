//! `state.yaml`: the locks of the blackboard, and the phase deduced from them.
//!
//! Only the harness writes it. The blackboard's Markdown files hold no state, so
//! writing one never changes a lock. Old projects kept the state at the top of those files:
//! it is moved to `state.yaml` on load.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{create_dir_all, read_to_string, write};
use std::path::Path;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gate {
    #[serde(rename = "PENDING")]
    Pending,
    #[serde(rename = "APPROVED")]
    Approved,
    /// The user went on without an audit.
    #[serde(rename = "SKIPPED")]
    Skipped,
}

impl Gate {
    pub fn is_passed(self) -> bool {
        self != Gate::Pending
    }

    pub fn parse(v: &str) -> Result<Gate> {
        match v {
            "PENDING" => Ok(Gate::Pending),
            "APPROVED" => Ok(Gate::Approved),
            "SKIPPED" => Ok(Gate::Skipped),
            other => {
                bail!("Invalid `gate` value `{other}` (expected PENDING | APPROVED | SKIPPED)")
            }
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Gate::Pending => "PENDING",
            Gate::Approved => "APPROVED",
            Gate::Skipped => "SKIPPED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpecState {
    pub status: Option<Status>,
    pub base_branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AuditState {
    pub verdict: Option<Verdict>,
    pub gate: Option<Gate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SimpleState {
    pub status: Option<Status>,
    pub verdict: Option<Verdict>,
}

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
    /// Approved by the lead, as the architecture is by the planner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<SimpleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksums: Option<HashMap<String, String>>,
    /// As of the pilot's last run: if nothing changed since, it is not run again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_pilot_checksums: Option<HashMap<String, String>>,
    /// Last phase started by a command. Only moves the deduced phase forward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_phase: Option<String>,
    /// The harness saw `%tester%` run tests in this review. Its conversation is not kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tester_ran_tests: bool,
    /// See `current_repo_fingerprint`. Missing from sessions of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_fingerprint: Option<String>,
}

/// Without a saved fingerprint nothing can be verified, so it counts as changed.
pub fn repo_changed(saved: Option<&str>, current: &str) -> bool {
    match saved {
        Some(s) => s != current,
        None => true,
    }
}

#[cfg(test)]
pub const BLACKBOARD_FILES: [&str; 6] = [
    "specs.yaml",
    "audit.md",
    "review.md",
    "fix.md",
    "architecture.md",
    "execution.md",
];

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

pub fn set_tester_ran_tests(dir: &Path, has_run: bool) -> Result<()> {
    let mut state = load_state(dir)?;
    if state.tester_ran_tests == has_run {
        return Ok(());
    }
    state.tester_ran_tests = has_run;
    save_state(dir, &state)
}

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

pub fn state_key(file: &str) -> Option<&'static str> {
    match file {
        "specs.yaml" => Some("specs"),
        "audit.md" => Some("audit"),
        "review.md" => Some("review"),
        "fix.md" => Some("fix"),
        "architecture.md" => Some("architecture"),
        "backlog.yaml" => Some("backlog"),
        "execution.md" => Some("execution"),
        _ => None,
    }
}

/// `None` for `specs.yaml`, whose state depends on the base branch.
pub fn default_state(file: &str) -> Option<&'static str> {
    match file {
        "audit.md" => Some("verdict: PENDING\ngate: PENDING"),
        "review.md" => Some("verdict: PENDING"),
        "fix.md" => Some("status: DRAFT"),
        "architecture.md" => Some("status: DRAFT"),
        "backlog.yaml" => Some("status: DRAFT"),
        "execution.md" => Some("status: DRAFT"),
        _ => None,
    }
}

pub fn blackboard_file_phase(file: &str) -> Option<&'static str> {
    match file {
        "specs.yaml" => Some("Phase 1 (Spec)"),
        "audit.md" => Some("Phase 2 (Audit)"),
        "backlog.yaml" => Some("Phase 3 (Plan)"),
        "architecture.md" => Some("Phase 3 (Plan)"),
        "fix.md" => Some("Phase 4 (Exec)"),
        "execution.md" => Some("Phase 4 (Exec)"),
        "review.md" => Some("Phase 5 (Review)"),
        _ => None,
    }
}

pub fn state_path(dir: &Path) -> std::path::PathBuf {
    dir.join("state.yaml")
}

pub fn load_state(dir: &Path) -> Result<BlackboardState> {
    let path = state_path(dir);
    if !path.exists() {
        return Ok(BlackboardState::default());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    serde_yaml_ng::from_str(&text).with_context(|| format!("Malformed `{}`", path.display()))
}

pub fn save_state(dir: &Path, state: &BlackboardState) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = serde_yaml_ng::to_string(state).context("Unable to serialize `state.yaml`")?;
    write(state_path(dir), text)
        .with_context(|| format!("Unable to write `{}`", state_path(dir).display()))?;
    Ok(())
}

pub fn set_active_phase(dir: &Path, phase: &str) -> Result<()> {
    let mut state = load_state(dir)?;
    state.active_phase = Some(phase.to_string());
    save_state(dir, &state)
}

pub fn set_repo_fingerprint(dir: &Path, fingerprint: &str) -> Result<()> {
    let mut state = load_state(dir)?;
    state.repo_fingerprint = Some(fingerprint.to_string());
    save_state(dir, &state)
}

pub fn repo_fingerprint(dir: &Path) -> Option<String> {
    load_state(dir).ok()?.repo_fingerprint
}

pub fn spec_state(dir: &Path) -> Result<SpecState> {
    let state = load_state(dir)?;
    Ok(state.specs.unwrap_or_default())
}

pub fn audit_state(dir: &Path) -> Result<AuditState> {
    let state = load_state(dir)?;
    Ok(state.audit.unwrap_or_default())
}

pub fn simple_state(dir: &Path, file: &str) -> Result<SimpleState> {
    let state = load_state(dir)?;
    let s = match state_key(file) {
        Some("review") => state.review,
        Some("fix") => state.fix,
        Some("architecture") => state.architecture,
        Some("backlog") => state.backlog,
        Some("execution") => state.execution,
        _ => bail!("Not a blackboard file: {file}"),
    };
    Ok(s.unwrap_or_default())
}

fn default_simple(file: &str) -> SimpleState {
    match file {
        "fix.md" | "architecture.md" | "execution.md" => SimpleState {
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
                "execution" => &state.execution,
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
                "execution" => &mut state.execution,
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

/// Reads `state.yaml` directly: `load_state` would run the migration, and strip a
/// leading `---` block that belongs to the body.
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

pub fn write_body(dir: &Path, file: &str, body: &str) -> Result<()> {
    crate::harness::seen::write_document(dir, file, body.trim_start_matches('\n'))?;
    record_checksum(dir, file)
}

#[cfg(test)]
pub fn write_blackboard_file(dir: &Path, file: &str, header: &str, body: &str) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecSnapshot {
    pub status: Status,
    pub base_branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditSnapshot {
    pub verdict: Verdict,
    pub gate: Gate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSnapshot {
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewSnapshot {
    pub verdict: Verdict,
}

/// `backlog: APPROVED` is enough for Phase 4: only `finish_backlog` sets it, after
/// checking every other lock.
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
            Gate::Approved | Gate::Skipped => match plan.status {
                Status::Draft => Phase::Phase3Plan,
                Status::Approved => match review.verdict {
                    Verdict::Pending => Phase::Phase4Exec,
                    // Also when it asks for changes: the user decides what to do with it.
                    _ => Phase::Phase5Review,
                },
                Status::Locked => Phase::Phase3Plan,
            },
        },
        Status::Approved => Phase::Phase1Spec,
    }
}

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
    // `:phase review` moves on although the review is still pending.
    if deduced == Phase::Phase4Exec && state.active_phase.as_deref() == Some("review") {
        return Ok(Phase::Phase5Review);
    }
    // An approved backlog does not start Phase 4: the user does, with `:next` or `:phase exec`.
    if deduced == Phase::Phase4Exec && state.active_phase.as_deref() != Some("exec") {
        return Ok(Phase::Phase3Plan);
    }
    Ok(deduced)
}

/// `None` for `%dev%`, which has no phase of its own.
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

/// A pilot of an earlier phase holds the phase back to its own.
pub fn current_phase_with_pilot(dir: &Path, dev_pilot: Option<&str>) -> Result<Phase> {
    let phase = current_phase(dir)?;
    // Otherwise the closing menu would never be offered.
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

/// Files changed outside the harness since it last wrote them.
pub fn changed_files(dir: &Path) -> Result<Vec<String>> {
    let checksums = load_state(dir)?.checksums.unwrap_or_default();
    let mut changed = Vec::new();
    for (file, expected) in &checksums {
        let path = dir.join(file);
        if !path.exists() {
            continue;
        }
        let content = read_to_string(&path)
            .with_context(|| format!("Unable to read `{}`", path.display()))?;
        if crate::utils::sha256(&content) != *expected {
            changed.push(file.clone());
        }
    }
    changed.sort();
    Ok(changed)
}

/// A file whose change is not approved has to be validated again.
pub fn unlock_file(dir: &Path, file: &str) -> Result<()> {
    let reset: &[(&str, &str)] = match state_key(file) {
        Some("specs") => &[("status", "DRAFT")],
        Some("audit") => &[("verdict", "PENDING"), ("gate", "PENDING")],
        Some(_) => &[("status", "DRAFT"), ("verdict", "PENDING")],
        None => &[],
    };
    if !reset.is_empty() {
        update_state_typed(dir, file, reset)?;
    }
    record_checksum(dir, file)
}

#[cfg(test)]
mod tests {
    use super::{
        AuditSnapshot, AuditState, BlackboardState, Gate, Phase, PlanSnapshot, ReviewSnapshot,
        SpecSnapshot, SpecState, Status, Verdict, changed_files, create_dir_all, current_phase,
        current_phase_with_pilot, deduce_phase, load_state, save_state, spec_state, unlock_file,
        write_blackboard_file,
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
            Phase::Phase5Review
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
    fn current_phase_with_pilot_prefers_earlier_pilot_phase() {
        let dir = tmp_dir("pilot");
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
        assert_eq!(
            current_phase_with_pilot(&dir, Some("%specifier%")).unwrap(),
            Phase::Phase1Spec
        );
        assert_eq!(
            current_phase_with_pilot(&dir, Some("%planner%")).unwrap(),
            Phase::Phase3Plan
        );
        assert_eq!(
            current_phase_with_pilot(&dir, None).unwrap(),
            Phase::Phase3Plan
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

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
        let state = load_state(&dir).unwrap();
        assert!(state.checksums.as_ref().unwrap().contains_key("specs.yaml"));
        assert!(changed_files(&dir).unwrap().is_empty());
        std::fs::write(dir.join("specs.yaml"), "objectives: []\n# modified\n").unwrap();
        let tampered = changed_files(&dir).unwrap();
        unlock_file(&dir, "specs.yaml").unwrap();
        assert_eq!(tampered, vec!["specs.yaml".to_string()]);
        let s = spec_state(&dir).unwrap();
        assert_eq!(s.status, Some(Status::Draft));
        assert!(changed_files(&dir).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
