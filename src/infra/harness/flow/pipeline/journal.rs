//! The rows the pipeline writes in `logs.csv`.
use crate::infra::chat::AppContext;
use crate::infra::harness::board::run;
use crate::infra::harness::board::run::DeliverableStatus;
use crate::infra::harness::workspace::project::project_harness_dir;

use anyhow::Result;

pub(super) fn log_new_increment(config: &AppContext) -> Result<()> {
    let dir = project_harness_dir()?;
    let Some(increment) = crate::infra::harness::board::increments::take_unlogged(
        &crate::infra::harness::runtime::actor::capture(),
        &dir,
    )?
    else {
        return Ok(());
    };
    let runs = run::load_deliverable_runs(&dir)?;
    let stale: Vec<&str> = runs
        .iter()
        .filter(|(_, v)| v.status == DeliverableStatus::Stale)
        .map(|(id, _)| id.as_str())
        .collect();
    let mut detail = increment.describe();
    if !stale.is_empty() {
        detail += &format!(" Stale: {}.", stale.join(", "));
    }
    note(config, "increment_locked", &detail);
    Ok(())
}

/// A step of the harness, in `logs.csv`, about the subject set last.
pub(super) fn note(config: &AppContext, event: &str, detail: &str) {
    crate::infra::harness::logs::activity::harness_event(&config.settings.harness, event, detail);
}

/// What the rows logged from now on are about, such as `D-2/T-5`.
pub(super) fn about(subject: &str) {
    crate::infra::harness::logs::activity::set_subject(subject);
}

/// The start of `text`, on one line, for the log.
pub(super) fn preview_text(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}
