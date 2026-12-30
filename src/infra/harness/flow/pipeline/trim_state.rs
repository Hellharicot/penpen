//! Where the last trim of the branch stopped. On disk, with the feature: `:resume` can come
//! after a restart, and the next feature starts from nothing.
use crate::infra::harness::board::lock::write_whole;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use std::path::Path;

const BRANCH_TRIM_FILE: &str = "branch_trim.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct BranchTrimState {
    pub(super) head: String,
    pub(super) pass: usize,
}

impl BranchTrimState {
    /// `None` when the branch was not trimmed yet: it is then trimmed as a whole.
    pub(super) fn load(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(BRANCH_TRIM_FILE)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub(super) fn save(&self, dir: &Path) -> Result<()> {
        write_whole(
            &dir.join(BRANCH_TRIM_FILE),
            &serde_json::to_string_pretty(self)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::BranchTrimState;

    #[test]
    fn the_last_trim_outlives_the_process_and_not_its_feature() {
        let dir = std::env::temp_dir().join(format!("penpen-trim-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(BranchTrimState::load(&dir), None);
        let state = BranchTrimState {
            head: "abc".into(),
            pass: 2,
        };
        state.save(&dir).unwrap();
        assert_eq!(BranchTrimState::load(&dir), Some(state));
        crate::infra::harness::workspace::archive::set_aside(&dir, "closed").unwrap();
        assert_eq!(BranchTrimState::load(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
