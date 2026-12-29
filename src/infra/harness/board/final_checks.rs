//! What the final checks last said, kept with the feature: the closing menu can come without
//! the build, and after a restart.
use crate::infra::harness::board::lock::write_whole;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use std::path::Path;

const FINAL_CHECKS_FILE: &str = "final_checks.yaml";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FinalChecks {
    /// The commit they ran on.
    pub head: String,
    /// The ones that were configured then.
    pub commands: Vec<String>,
    /// Each that did not pass, with why.
    pub failed: Vec<String>,
    /// Corrective deliverables since they last passed.
    pub rounds: usize,
}

impl FinalChecks {
    /// Unreadable is as never run: they then run again, and the menu says so.
    pub fn load(dir: &Path) -> Self {
        let text = std::fs::read_to_string(dir.join(FINAL_CHECKS_FILE)).unwrap_or_default();
        serde_yaml_ng::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        write_whole(
            &dir.join(FINAL_CHECKS_FILE),
            &serde_yaml_ng::to_string(self)?,
        )
    }

    /// What keeps `head` from being known good, if anything. `is_dirty` is for changes that
    /// are not committed.
    pub fn problem(&self, commands: &[String], head: &str, is_dirty: bool) -> Option<String> {
        if commands.is_empty() {
            return None;
        }
        if self.head.is_empty() || self.head != head || self.commands != commands || is_dirty {
            return Some(
                "The final checks did not run on what would be merged (`:resume build` runs them)"
                    .to_string(),
            );
        }
        (!self.failed.is_empty())
            .then(|| format!("The final checks fail: {}", self.failed.join("; ")))
    }
}

/// Back to the specs: what is built next has its own rounds of corrections.
pub fn forget_rounds(dir: &Path) -> Result<()> {
    let mut checks = FinalChecks::load(dir);
    if checks.rounds == 0 {
        return Ok(());
    }
    checks.rounds = 0;
    checks.save(dir)
}

#[cfg(test)]
mod tests {
    use super::FinalChecks;

    #[test]
    fn only_a_pass_of_the_same_commands_on_the_same_commit_counts() {
        let commands = vec!["cargo test".to_string()];
        let passed = FinalChecks {
            head: "abc".into(),
            commands: commands.clone(),
            ..Default::default()
        };
        assert_eq!(passed.problem(&commands, "abc", false), None);
        let more = vec!["cargo test".to_string(), "cargo clippy".to_string()];
        for (commands, head, is_dirty) in [
            (&commands, "def", false),
            (&commands, "abc", true),
            (&more, "abc", false),
        ] {
            let problem = passed.problem(commands, head, is_dirty).unwrap();
            assert!(problem.contains("did not run"), "{problem}");
        }
        let never = FinalChecks::default();
        assert!(
            never.problem(&commands, "", false).is_some(),
            "no commit is not a pass"
        );
        assert_eq!(never.problem(&[], "abc", true), None, "none configured");
        let failed = FinalChecks {
            failed: vec!["`cargo test` exits 101".into()],
            ..passed
        };
        let problem = failed.problem(&commands, "abc", false).unwrap();
        assert!(problem.contains("exits 101"), "{problem}");
    }
}
