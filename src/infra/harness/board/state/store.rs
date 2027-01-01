use super::types::{AuditState, BlackboardState, Gate, SimpleState, SpecState, Status, Verdict};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::fs::{create_dir_all, read_to_string};
use std::path::Path;

/// Without a saved fingerprint nothing can be verified, so it counts as changed.
pub fn repo_changed(saved: Option<&str>, current: &str) -> bool {
    match saved {
        Some(s) => s != current,
        None => true,
    }
}

pub fn pilot_files(phase: &str) -> &'static [&'static str] {
    match phase {
        "specs" => &["specs.toml", "stories.toml"],
        "audit" => &["audit.md"],
        "plan" => &["backlog.toml", "architecture.md", "specs.toml"],
        "review" => &["review.md"],
        _ => &[],
    }
}

pub fn set_tester_ran_tests(dir: &Path, has_run: bool) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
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
            out.insert(f.to_string(), crate::base::sha256(&content));
        }
    }
    out
}

pub fn state_key(file: &str) -> Option<&'static str> {
    match file {
        "specs.toml" => Some("specs"),
        "audit.md" => Some("audit"),
        "review.md" => Some("review"),
        "architecture.md" => Some("architecture"),
        "backlog.toml" => Some("backlog"),
        _ => None,
    }
}

/// `None` for `specs.toml`, whose state depends on the base branch.
pub fn default_state(file: &str) -> Option<&'static str> {
    match file {
        "audit.md" => Some("verdict: PENDING\ngate: PENDING"),
        "review.md" => Some("verdict: PENDING"),
        "architecture.md" | "backlog.toml" => Some("status: DRAFT"),
        _ => None,
    }
}

pub fn blackboard_file_phase(file: &str) -> Option<&'static str> {
    match file {
        "specs.toml" => Some("Phase 1 (Spec)"),
        "audit.md" => Some("Phase 2 (Audit)"),
        "backlog.toml" | "architecture.md" => Some("Phase 3 (Plan)"),
        "review.md" => Some("Phase 5 (Review)"),
        _ => None,
    }
}

pub fn state_path(dir: &Path) -> std::path::PathBuf {
    dir.join("state.json")
}

pub fn load_state(dir: &Path) -> Result<BlackboardState> {
    let path = state_path(dir);
    if !path.exists() {
        return Ok(BlackboardState::default());
    }
    let text =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("Malformed `{}`", path.display()))
}

pub fn save_state(dir: &Path, state: &BlackboardState) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = serde_json::to_string_pretty(state).context("Unable to serialize `state.json`")?;
    crate::infra::harness::board::lock::write_whole(&state_path(dir), &text)
}

pub fn set_active_phase(dir: &Path, phase: &str) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
    let mut state = load_state(dir)?;
    state.active_phase = Some(phase.to_string());
    save_state(dir, &state)
}

pub fn set_repo_fingerprint(dir: &Path, fingerprint: &str) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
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
        Some("architecture") => state.architecture,
        Some("backlog") => state.backlog,
        _ => bail!("Not a blackboard file: {file}"),
    };
    Ok(s.unwrap_or_default())
}

pub(super) fn default_simple(file: &str) -> SimpleState {
    match file {
        "architecture.md" => SimpleState {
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

#[cfg(test)]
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

/// Changes the states of `file` and nothing else. A change that locks or approves a document
/// goes through `transitions::update_state_typed`, so that the increment follows.
pub(in crate::infra::harness) fn set_state(
    dir: &Path,
    file: &str,
    updates: &[(&str, &str)],
) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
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
    save_state(dir, &state)?;
    Ok(())
}

/// Reads `state.json` directly: `load_state` would run the migration, and strip a
/// leading `---` block that belongs to the body.
pub fn record_checksum(dir: &Path, file: &str) -> Result<()> {
    let _lock =
        crate::infra::harness::board::lock::hold(&crate::infra::harness::board::lock::STATE);
    let path = dir.join(file);
    let content =
        read_to_string(&path).with_context(|| format!("Unable to read `{}`", path.display()))?;
    let sum = crate::base::sha256(&content);
    let state_path = state_path(dir);
    let mut state: BlackboardState = if state_path.exists() {
        let text = read_to_string(&state_path)
            .with_context(|| format!("Unable to read `{}`", state_path.display()))?;
        serde_json::from_str(&text)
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
    crate::infra::harness::board::copies::write_document(dir, file, body.trim_start_matches('\n'))?;
    record_checksum(dir, file)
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
        if crate::base::sha256(&content) != *expected {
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
        set_state(dir, file, reset)?;
    }
    record_checksum(dir, file)
}
