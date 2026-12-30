use super::store::{default_simple, load_state};
use super::types::{
    AuditSnapshot, Gate, Phase, PlanSnapshot, ReviewSnapshot, SpecSnapshot, Status, Verdict,
};
use anyhow::Result;
use std::path::Path;

/// `backlog: APPROVED` is enough for the build: only `finish_backlog` sets it, after
/// checking every other lock. The build then takes the plan, and the design goes back to
/// the specs.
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
        Status::Draft | Status::Approved => Phase::Phase1Spec,
        Status::Locked => match audit.gate {
            Gate::Pending => Phase::Phase2Audit,
            Gate::Approved | Gate::Skipped => match plan.status {
                Status::Draft | Status::Locked => Phase::Phase3Plan,
                Status::Approved => match review.verdict {
                    Verdict::Pending => Phase::Phase4Build,
                    // Also when it asks for changes: the user decides what to do with it.
                    _ => Phase::Phase5Review,
                },
            },
        },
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
        .unwrap_or_else(|| default_simple("backlog.toml"));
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
    // The final review runs in the build, whose conversation says `review`.
    if deduced == Phase::Phase4Build && state.active_phase.as_deref() == Some("review") {
        return Ok(Phase::Phase5Review);
    }
    // An approved backlog goes to the build, which runs in its own lane: the design stays
    // on the plan until `begin_build` sends it back to the specs.
    if deduced == Phase::Phase4Build && state.active_phase.as_deref() != Some("build") {
        return Ok(Phase::Phase3Plan);
    }
    Ok(deduced)
}

/// `None` for `_dev`, which has no phase of its own.
pub fn pilot_phase(pilot: &str) -> Option<Phase> {
    match pilot {
        "PenSpecs" => Some(Phase::Phase1Spec),
        "PenCheck" => Some(Phase::Phase2Audit),
        "PenPlan" => Some(Phase::Phase3Plan),
        "PenBuild" => Some(Phase::Phase4Build),
        "PenCare" => Some(Phase::Phase5Review),
        _ => None,
    }
}

/// Session key stored under `pilot_sessions/` for a pipeline phase.
pub fn phase_session_name(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::Phase1Spec => Some("specs"),
        Phase::Phase2Audit => Some("audit"),
        Phase::Phase3Plan => Some("plan"),
        Phase::Phase4Build => Some("build"),
        Phase::Phase5Review => Some("review"),
        Phase::EndOfPipeline => None,
    }
}

/// A pilot of an earlier phase holds the phase back to its own.
#[cfg(test)]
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
