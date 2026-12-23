//! Where the working documents of Phase 4 are: each deliverable has its folder, with
//! `execution.md`, `fix.md` and the explorations of its tasks. Nothing is stacked: an agent
//! of the build reads only those of the deliverable that is building, and the others stay
//! for reference. Outside of a deliverable, the working documents are at the root.
use crate::infra::harness::board::run::{building_deliverable, reviewing_deliverable};
use crate::infra::harness::lane::Actor;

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

pub fn plan_explorations_dir(dir: &Path) -> PathBuf {
    dir.join("explorations").join("plan")
}

pub fn pinned_explorations_dir(dir: &Path) -> PathBuf {
    dir.join("explorations").join("pinned")
}

pub fn explorations_dir(actor: &Actor, dir: &Path) -> PathBuf {
    if actor.lane == crate::infra::harness::lane::Lane::Plan {
        return plan_explorations_dir(dir);
    }
    dir.join(working_file(dir, "explorations"))
}

/// Called whenever the phase or the active task changes. Preserves `pinned/` (durable
/// explorations) and `plan/` (managed by the Plan lane) inside the root `explorations/` folder.
pub fn clear_explorations(actor: &Actor, dir: &Path) {
    let explorations = explorations_dir(actor, dir);
    let preserve: &[&str] = if explorations == dir.join("explorations") {
        &["pinned", "plan"]
    } else {
        &["pinned"]
    };
    clear_dir_contents_except(&explorations, preserve);
}

/// Clears only the Plan lane's explorations (`explorations/plan/`) without touching Design
/// or Build explorations.
pub fn clear_plan_explorations(dir: &Path) {
    clear_dir_contents_except(&plan_explorations_dir(dir), &[]);
}

fn clear_dir_contents_except(dir: &Path, preserve: &[&str]) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| preserve.contains(&n))
        {
            continue;
        }
        let _ = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::{execution_file, explorations_dir, fix_file, pinned_explorations_dir};
    use crate::infra::harness::board::run::start_deliverable;

    #[test]
    fn the_working_documents_go_with_the_deliverable_that_is_building() {
        let dir = std::env::temp_dir().join(format!("penpen-folders-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(fix_file(&dir), "fix.md");
        assert_eq!(
            explorations_dir(&crate::infra::harness::runtime::actor::capture(), &dir),
            dir.join("explorations")
        );
        assert_eq!(
            pinned_explorations_dir(&dir),
            dir.join("explorations/pinned")
        );
        start_deliverable(&dir, "D-2", "base").unwrap();
        assert_eq!(fix_file(&dir), "deliverables/D-2/fix.md");
        assert_eq!(
            explorations_dir(&crate::infra::harness::runtime::actor::capture(), &dir),
            dir.join("deliverables/D-2/explorations")
        );
        assert_eq!(
            pinned_explorations_dir(&dir),
            dir.join("explorations/pinned")
        );
        assert_eq!(execution_file("D-2"), "deliverables/D-2/execution.md");
        // Plan lane uses its own explorations folder even while a deliverable is building.
        let dir_for_plan = dir.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = crate::infra::harness::runtime::lanes::spawn_plan(
            &crate::infra::chat::AppContext::default(),
            move |_| async move {
                tx.send(explorations_dir(
                    &crate::infra::harness::runtime::actor::capture(),
                    &dir_for_plan,
                ))
                .unwrap();
            },
        )
        .unwrap();
        handle.join().unwrap();
        assert_eq!(rx.recv().unwrap(), dir.join("explorations/plan"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
