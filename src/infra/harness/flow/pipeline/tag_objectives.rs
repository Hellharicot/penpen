//! The objectives that PenTag classifies tests against.
use crate::infra::harness::board::backlog::Deliverable;
use crate::infra::harness::board::increments::planned_specs;
use crate::infra::harness::runtime::actor;

use std::path::Path;

/// Those of the deliverable, and the others of its increment: one of these may ask to keep what
/// the deliverable is near.
#[derive(Debug, Default)]
pub(super) struct TagObjectives {
    pub(super) covered: Vec<(String, String)>,
    pub(super) others: Vec<(String, String)>,
}

pub(super) fn deliverable_objectives(dir: &Path, deliverable: &Deliverable) -> TagObjectives {
    let Ok(specs) = planned_specs(&actor::capture(), dir) else {
        return TagObjectives::default();
    };
    let mut found = TagObjectives::default();
    for obj in specs.objectives {
        let is_covered = deliverable.covers.contains(&obj.id);
        let examples = match obj.examples.is_empty() {
            true => String::new(),
            false => format!("; examples: {}", obj.examples.join(" | ")),
        };
        let summary = format!(
            "{} (given: {}; when: {}; then: {}{examples})",
            obj.title, obj.given, obj.when, obj.then
        );
        match is_covered {
            true => found.covered.push((obj.id, summary)),
            false => found.others.push((obj.id, summary)),
        }
    }
    found
}
