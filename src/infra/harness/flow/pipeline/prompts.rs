//! What `_planner` is told first, and the questions about sending the specs to it.
use crate::base::icons::{ACCEPT, NEXT, PAUSED, READ};
use crate::domain::config::settings::AuditMode;
use crate::domain::ui_port::{choose, say};
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::DeliverableStatus;
use crate::infra::harness::flow::gate::{Answer, check_document, open_document, read_label};

use anyhow::Result;
use tokio::task::spawn_blocking;

use super::queue::WaitFor;
use std::path::Path;

/// The lock of an increment, once, with the deliverables it made stale.
fn stale_deliverables_notice(dir: &std::path::Path) -> Option<String> {
    let runs = run::load_deliverable_runs(dir).ok()?;
    let stale: Vec<&str> = runs
        .iter()
        .filter(|(_, v)| v.status == DeliverableStatus::Stale)
        .map(|(id, _)| id.as_str())
        .collect();
    if stale.is_empty() {
        return None;
    }
    Some(format!(
        "Priority: these deliverables are currently `stale` and must be handled first \
         (replan each with `update_deliverable` -> `dispatch_penscribe` -> \
         `release_deliverable`, or supersede it immediately with `remove_deliverable` \
         before adding any replacement): {}.",
        stale.join(", ")
    ))
}

pub(super) fn plan_kickoff_message(dir: &std::path::Path, resume: bool) -> String {
    let mut message = match resume {
        true => "Continue planning from where you were.".to_string(),
        false => crate::infra::harness::flow::phases::phase_kickoff("plan").to_string(),
    };
    if let Some(notice) = stale_deliverables_notice(dir) {
        message.push_str("\n\n");
        message.push_str(&notice);
    }
    message
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlanTiming {
    Now,
    WaitForPlan,
    WaitForExec,
    WaitForBoth,
}

fn plan_timing_options(plan_busy: bool, exec_busy: bool) -> Vec<(PlanTiming, String)> {
    let mut options = Vec::new();
    if !plan_busy {
        options.push((PlanTiming::Now, "Send to the Plan lane now".to_string()));
    }
    if plan_busy {
        options.push((
            PlanTiming::WaitForPlan,
            "Queue for the next Plan slot".to_string(),
        ));
    }
    if exec_busy && !plan_busy {
        options.push((
            PlanTiming::WaitForExec,
            "Wait until Build finishes, then send to the Plan lane".to_string(),
        ));
    }
    if plan_busy && exec_busy {
        options.push((
            PlanTiming::WaitForBoth,
            "Wait until Plan and Build finish, then send to the Plan lane".to_string(),
        ));
    }
    options
}

pub(super) async fn ask_plan_timing(
    plan_busy: bool,
    exec_busy: bool,
) -> Result<Option<PlanTiming>> {
    let options = plan_timing_options(plan_busy, exec_busy);
    let labels: Vec<String> = options.iter().map(|(_, label)| label.clone()).collect();
    let title = match (plan_busy, exec_busy) {
        (true, true) => {
            "Plan and Build are still working. When should the specs go to the Plan lane?"
        }
        (true, false) => {
            "The Plan lane is still working. When should the specs go to the Plan lane?"
        }
        (false, true) => {
            "Build is still working on the repository. When should the specs go to the Plan lane?"
        }
        (false, false) => "When should the specs go to the Plan lane?",
    }
    .to_string();
    let picked = spawn_blocking(move || choose(&title, &labels)).await?;
    Ok(picked.map(|index| options[index].0))
}

/// The single entry point for automatic phase prompts and explicit `:plan` commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlanGateChoice {
    OpenSpecs,
    OpenStories,
    Send(Answer, Option<WaitFor>),
    NotYet,
}

fn plan_gate_choices(
    plan_busy: bool,
    exec_busy: bool,
    audit: AuditMode,
) -> Vec<(PlanGateChoice, String)> {
    let mut out = vec![
        (
            PlanGateChoice::OpenSpecs,
            format!("{READ} {}", read_label("specs.toml")),
        ),
        (
            PlanGateChoice::OpenStories,
            format!("{READ} {}", read_label("stories.toml")),
        ),
    ];
    let push_audit =
        |out: &mut Vec<(PlanGateChoice, String)>, verb: &str, wait: Option<WaitFor>| match audit {
            AuditMode::Ask => {
                out.push((
                    PlanGateChoice::Send(Answer::GoOn, wait),
                    format!("{ACCEPT} {verb}, audit them"),
                ));
                out.push((
                    PlanGateChoice::Send(Answer::SkipAudit, wait),
                    format!("{NEXT} {verb}, skip audit"),
                ));
            }
            AuditMode::Always => {
                out.push((
                    PlanGateChoice::Send(Answer::GoOn, wait),
                    format!("{ACCEPT} {verb}, audit them"),
                ));
            }
            AuditMode::Never => {
                out.push((
                    PlanGateChoice::Send(Answer::SkipAudit, wait),
                    format!("{NEXT} {verb}, proceed to plan"),
                ));
            }
        };
    match (plan_busy, exec_busy) {
        (false, false) => match audit {
            AuditMode::Ask => {
                out.push((
                    PlanGateChoice::Send(Answer::GoOn, None),
                    format!("{ACCEPT} Yes, audit them"),
                ));
                out.push((
                    PlanGateChoice::Send(Answer::SkipAudit, None),
                    format!("{NEXT} Skip audit and proceed to plan"),
                ));
            }
            AuditMode::Always => {
                out.push((
                    PlanGateChoice::Send(Answer::GoOn, None),
                    format!("{ACCEPT} Yes, audit them"),
                ));
            }
            AuditMode::Never => {
                out.push((
                    PlanGateChoice::Send(Answer::SkipAudit, None),
                    format!("{NEXT} Yes, proceed to plan"),
                ));
            }
        },
        (true, false) => {
            push_audit(&mut out, "Queue behind Plan", Some(WaitFor::Plan));
        }
        (false, true) => {
            push_audit(&mut out, "Send to Plan now", None);
            push_audit(&mut out, "Wait until Build finishes", Some(WaitFor::Build));
        }
        (true, true) => {
            push_audit(&mut out, "Queue behind Plan", Some(WaitFor::Plan));
            push_audit(
                &mut out,
                "Wait until Plan & Build finish",
                Some(WaitFor::Both),
            );
        }
    }
    out.push((PlanGateChoice::NotYet, format!("{PAUSED} Not yet")));
    out
}

fn plan_gate_title(
    plan_busy: bool,
    exec_busy: bool,
    plan_increment: &str,
    story_limit: Option<(usize, usize)>,
) -> String {
    let on = if plan_increment.is_empty() {
        String::new()
    } else {
        format!(" ({plan_increment})")
    };
    let base = match (plan_busy, exec_busy) {
        (false, false) => {
            "The specs are finished. Lock them and send to the Plan lane?".to_string()
        }
        (true, false) => format!(
            "The specs are finished. Plan{on} is still working — queue for the next Plan slot?"
        ),
        (false, true) => {
            "The specs are finished. Build is running — send to Plan now or wait for Build?"
                .to_string()
        }
        (true, true) => format!(
            "The specs are finished. Plan{on} and Build are running — when should the specs go to Plan?"
        ),
    };
    match story_limit {
        Some((count, max)) => format!(
            "{count} user stories (> max_stories {max}) = {count} deliverables in Plan. {base}"
        ),
        None => base,
    }
}

pub(super) async fn ask_plan_gate(
    settings: &crate::domain::config::settings::Settings,
    dir: &Path,
    plan_busy: bool,
    exec_busy: bool,
) -> Result<(Answer, Option<WaitFor>)> {
    let audit = settings.harness.read().audit;
    let max_stories = settings.harness.read().limits.max_stories;
    let plan_inc = crate::infra::harness::runtime::plan::active_increment().unwrap_or_default();
    loop {
        let story_limit =
            crate::infra::harness::board::stories::story_limit_exceeded(dir, max_stories)
                .unwrap_or(None);
        let choices = plan_gate_choices(plan_busy, exec_busy, audit);
        let labels: Vec<String> = choices.iter().map(|(_, label)| label.clone()).collect();
        let title = plan_gate_title(plan_busy, exec_busy, &plan_inc, story_limit);
        let picked = spawn_blocking(move || choose(&title, &labels)).await?;
        let Some(index) = picked else {
            return Ok((Answer::NotYet, None));
        };
        match choices[index].0 {
            PlanGateChoice::OpenSpecs => {
                open_document(settings, dir, "specs.toml").await;
                if let Err(err) = check_document(dir, "specs.toml") {
                    say!(Warning, "{err:#}");
                }
            }
            PlanGateChoice::OpenStories => {
                open_document(settings, dir, "stories.toml").await;
                if let Err(err) = check_document(dir, "stories.toml") {
                    say!(Warning, "{err:#}");
                }
            }
            PlanGateChoice::Send(answer, wait) => {
                if let Err(err) =
                    crate::infra::harness::board::stories::validate_stories_cover_specs(dir)
                {
                    say!(Warning, "{err:#}");
                    continue;
                }
                return Ok((answer, wait));
            }
            PlanGateChoice::NotYet => return Ok((Answer::NotYet, None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_bb(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "penpen-repl-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn exec_menu_offers_immediate_or_deferred_plan() {
        let timing = plan_timing_options(false, true);
        assert_eq!(
            timing.iter().map(|(choice, _)| *choice).collect::<Vec<_>>(),
            [PlanTiming::Now, PlanTiming::WaitForExec]
        );
        assert_eq!(timing[0].1, "Send to the Plan lane now");
        assert_eq!(
            timing[1].1,
            "Wait until Build finishes, then send to the Plan lane"
        );

        let plan_only = plan_timing_options(true, false);
        assert_eq!(
            plan_only
                .iter()
                .map(|(choice, _)| *choice)
                .collect::<Vec<_>>(),
            [PlanTiming::WaitForPlan]
        );
        assert_eq!(plan_only[0].1, "Queue for the next Plan slot");

        let both = plan_timing_options(true, true);
        assert_eq!(
            both.iter().map(|(choice, _)| *choice).collect::<Vec<_>>(),
            [PlanTiming::WaitForPlan, PlanTiming::WaitForBoth]
        );
    }

    #[test]
    fn unified_plan_gate_merges_audit_and_queue_choices() {
        use crate::domain::config::settings::AuditMode;
        use crate::infra::harness::flow::gate::Answer;

        // Free -> single menu with audit / skip audit / not yet.
        let free = plan_gate_choices(false, false, AuditMode::Ask);
        assert_eq!(
            free.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::OpenStories,
                PlanGateChoice::Send(Answer::GoOn, None),
                PlanGateChoice::Send(Answer::SkipAudit, None),
                PlanGateChoice::NotYet,
            ]
        );

        // Plan busy alone -> queue behind Plan with audit / skip audit.
        let plan_busy = plan_gate_choices(true, false, AuditMode::Ask);
        assert_eq!(
            plan_busy.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::OpenStories,
                PlanGateChoice::Send(Answer::GoOn, Some(WaitFor::Plan)),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Plan)),
                PlanGateChoice::NotYet,
            ]
        );

        // Build busy alone -> now or wait for Build, with audit / skip audit variants.
        let exec_busy = plan_gate_choices(false, true, AuditMode::Ask);
        assert_eq!(
            exec_busy.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::OpenStories,
                PlanGateChoice::Send(Answer::GoOn, None),
                PlanGateChoice::Send(Answer::SkipAudit, None),
                PlanGateChoice::Send(Answer::GoOn, Some(WaitFor::Build)),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Build)),
                PlanGateChoice::NotYet,
            ]
        );

        // Both busy -> queue behind Plan or wait until Plan & Build finish.
        let both_busy = plan_gate_choices(true, true, AuditMode::Ask);
        assert_eq!(
            both_busy.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::OpenStories,
                PlanGateChoice::Send(Answer::GoOn, Some(WaitFor::Plan)),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Plan)),
                PlanGateChoice::Send(Answer::GoOn, Some(WaitFor::Both)),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Both)),
                PlanGateChoice::NotYet,
            ]
        );

        // AuditMode::Never omits audit choices.
        let never = plan_gate_choices(false, true, AuditMode::Never);
        assert_eq!(
            never.iter().map(|(c, _)| *c).collect::<Vec<_>>(),
            [
                PlanGateChoice::OpenSpecs,
                PlanGateChoice::OpenStories,
                PlanGateChoice::Send(Answer::SkipAudit, None),
                PlanGateChoice::Send(Answer::SkipAudit, Some(WaitFor::Build)),
                PlanGateChoice::NotYet,
            ]
        );

        let warned = plan_gate_title(false, false, "", Some((7, 5)));
        assert!(warned.contains("7 user stories") && warned.contains("max_stories 5"));
        assert!(warned.contains("7 deliverables"));
    }

    #[test]
    fn plan_kickoff_message_prioritizes_stale_deliverables() {
        let dir = tmp_bb("plan-kickoff-stale");
        let base = crate::infra::harness::flow::phases::phase_kickoff("plan");
        assert_eq!(super::plan_kickoff_message(&dir, false), base);
        assert_eq!(
            super::plan_kickoff_message(&dir, true),
            "Continue planning from where you were."
        );

        let d = crate::infra::harness::board::backlog::Deliverable {
            title: "d".into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        };
        let d_id = crate::infra::harness::board::backlog::add_deliverable(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            d,
        )
        .unwrap();
        // Drafting deliverables also transition to stale when marked.
        crate::infra::harness::board::run::mark_stale(&dir, &d_id).unwrap();

        let fresh = super::plan_kickoff_message(&dir, false);
        assert!(fresh.starts_with(base), "{fresh}");
        assert!(fresh.contains("Priority:"), "{fresh}");
        assert!(fresh.contains(&d_id), "{fresh}");

        let resumed = super::plan_kickoff_message(&dir, true);
        assert!(
            resumed.starts_with("Continue planning from where you were."),
            "{resumed}"
        );
        assert!(resumed.contains("Priority:"), "{resumed}");
        assert!(resumed.contains(&d_id), "{resumed}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
