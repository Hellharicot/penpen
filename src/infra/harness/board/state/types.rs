use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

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

    #[cfg(test)]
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

    #[cfg(test)]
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
    pub architecture: Option<SimpleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backlog: Option<SimpleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksums: Option<HashMap<String, String>>,
    /// As of the pilot's last run: if nothing changed since, it is not run again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_pilot_checksums: Option<HashMap<String, String>>,
    /// Last phase started by a command. Only moves the deduced phase forward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_phase: Option<String>,
    /// The harness saw `_tester` run tests in this review. Its conversation is not kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tester_ran_tests: bool,
    /// See `current_repo_fingerprint`. Missing from sessions of older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_fingerprint: Option<String>,
}

#[expect(
    clippy::enum_variant_names,
    reason = "variant names match persisted phase identifiers"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Phase1Spec,
    Phase2Audit,
    Phase3Plan,
    Phase4Build,
    Phase5Review,
    EndOfPipeline,
}

impl Phase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Phase::Phase1Spec => "Phase 1 (Spec)",
            Phase::Phase2Audit => "Phase 2 (Audit)",
            Phase::Phase3Plan => "Phase 3 (Plan)",
            Phase::Phase4Build => "Phase 4 (Build)",
            Phase::Phase5Review => "Phase 5 (Review)",
            Phase::EndOfPipeline => "End of pipeline",
        }
    }

    pub fn pilot(&self) -> &'static str {
        match self {
            Phase::Phase1Spec => "PenSpecs",
            Phase::Phase2Audit => "PenCheck",
            Phase::Phase3Plan => "PenPlan",
            Phase::Phase4Build => "PenBuild",
            Phase::Phase5Review => "PenCare",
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
