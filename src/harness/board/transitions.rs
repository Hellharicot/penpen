//! Changes of the states of the blackboard, with what follows from them: the increment keeps
//! what gets locked or approved.
use crate::harness::board::increments;
use crate::harness::board::lock;
use crate::harness::board::state::set_state;
use crate::harness::lane::Actor;

use anyhow::Result;

use std::path::Path;

pub fn update_state_typed(
    actor: &Actor,
    dir: &Path,
    file: &str,
    updates: &[(&str, &str)],
) -> Result<()> {
    // Held over what follows, so that no one changes the states in between.
    let _lock = lock::hold(&lock::STATE);
    set_state(dir, file, updates)?;
    for (key, value) in updates {
        increments::on_lock(actor, dir, file, key, value)?;
    }
    Ok(())
}

#[cfg(test)]
pub fn write_blackboard_file(
    actor: &Actor,
    dir: &Path,
    file: &str,
    header: &str,
    body: &str,
) -> Result<()> {
    use anyhow::Context;

    std::fs::create_dir_all(dir)
        .with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let pairs: Vec<(String, String)> = header
        .lines()
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    let refs: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    update_state_typed(actor, dir, file, &refs)?;
    crate::harness::board::state::write_body(dir, file, body)?;
    crate::harness::board::state::record_checksum(dir, file)
}
