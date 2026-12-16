//! Where the working documents of Phase 4 are: each deliverable has its folder, with
//! `execution.md`, `fix.md` and the explorations of its tasks. Nothing is stacked: an agent
//! of the build reads only those of the deliverable that is building, and the others stay
//! for reference. Outside of a deliverable, the working documents are at the root.
use crate::harness::run::{building_deliverable, reviewing_deliverable};

use std::path::{Path, PathBuf};

pub const DELIVERABLES_DIR: &str = "deliverables";

/// Relative to the harness folder, as all the paths here.
pub fn deliverable_folder(id: &str) -> String {
    format!("{DELIVERABLES_DIR}/{id}")
}

/// What the lead wrote once the deliverable was built or accepted.
pub fn execution_file(id: &str) -> String {
    format!("{}/execution.md", deliverable_folder(id))
}

/// What the reviewer wrote on the deliverable, round after round.
pub fn review_file(id: &str) -> String {
    format!("{}/review.md", deliverable_folder(id))
}

/// `name` in the folder of the deliverable that is building or under review, or at the root.
pub fn working_file(dir: &Path, name: &str) -> String {
    let active = building_deliverable(dir).ok().flatten();
    let active = active.or_else(|| reviewing_deliverable(dir).ok().flatten());
    match active {
        Some(id) => format!("{}/{name}", deliverable_folder(&id)),
        None => name.to_string(),
    }
}

pub fn fix_file(dir: &Path) -> String {
    working_file(dir, "fix.md")
}

pub fn explorations_dir(dir: &Path) -> PathBuf {
    dir.join(working_file(dir, "explorations"))
}

#[cfg(test)]
mod tests {
    use super::{execution_file, explorations_dir, fix_file};
    use crate::harness::run::start_deliverable;

    #[test]
    fn the_working_documents_go_with_the_deliverable_that_is_building() {
        let dir = std::env::temp_dir().join(format!("penpen-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(fix_file(&dir), "fix.md");
        assert_eq!(explorations_dir(&dir), dir.join("explorations"));
        start_deliverable(&dir, "D-2", "base").unwrap();
        assert_eq!(fix_file(&dir), "deliverables/D-2/fix.md");
        assert_eq!(
            explorations_dir(&dir),
            dir.join("deliverables/D-2/explorations")
        );
        assert_eq!(execution_file("D-2"), "deliverables/D-2/execution.md");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
