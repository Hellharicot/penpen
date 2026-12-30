//! Cumulative CODE usage, kept without the optional debug activity log.
//!
//! `usage.json` contains only aggregate tokens, cost and request counts. It is archived and
//! deleted with the rest of the harness session.
use crate::domain::conversation::usage::TokenUsage;

use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

pub const USAGE_FILE: &str = "usage.json";

/// The saved total, or `None` when the file does not exist. Legacy `logs.csv` is the fallback.
/// Read and parse errors are returned so a damaged total is never silently overwritten.
pub fn load(dir: &Path) -> Result<Option<TokenUsage>> {
    let path = dir.join(USAGE_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("Unable to read `{}`", path.display()));
        }
    };
    serde_json::from_str(&text)
        .map(Some)
        .with_context(|| format!("Malformed `{}`", path.display()))
}

/// Atomically replaces the saved total. The caller holds the in-memory usage lock so concurrent
/// lanes cannot save an older snapshot over a newer one.
pub fn save(dir: &Path, usage: &TokenUsage) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    let text = serde_json::to_string_pretty(usage).context("Unable to serialize CODE usage")?;
    crate::infra::harness::board::lock::write_whole(&dir.join(USAGE_FILE), &text)
}

pub fn clear(dir: &Path) -> Result<()> {
    let path = dir.join(USAGE_FILE);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("Unable to remove `{}`", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::{USAGE_FILE, clear, load, save};
    use crate::domain::conversation::usage::TokenUsage;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "penpen-usage-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_aggregate_round_trips_without_an_activity_log() {
        let dir = temp_dir("round-trip");
        let expected = TokenUsage {
            input_tokens: 100,
            output_tokens: 20,
            cached_tokens: 40,
            cost_usd: 0.125,
            requests: 2,
            has_unknown_cost: true,
        };
        save(&dir, &expected).unwrap();
        assert_eq!(load(&dir).unwrap(), Some(expected));
        assert!(!dir.join("logs.csv").exists());
        clear(&dir).unwrap();
        assert!(!dir.join(USAGE_FILE).exists());
        clear(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_has_no_total_and_a_malformed_one_is_an_error() {
        let dir = temp_dir("malformed");
        assert_eq!(load(&dir).unwrap(), None);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(USAGE_FILE), r#"{"requests": "nope"}"#).unwrap();
        assert!(load(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
