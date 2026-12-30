//! The models that can be used, as the API of each client last listed them. Kept in the
//! cache, which only `--sync-models` writes.
use super::pipeline::fetch_models;
use crate::base::ensure_parent_exists;
use crate::domain::config::providers::{ModelData, ProviderEntry};
use crate::infra::storage::paths;

use anyhow::{Context, Result};
use futures_util::future::join_all;
use indexmap::IndexMap;

use std::fs::{read_to_string, write};
use std::sync::LazyLock;

/// By client name.
type AvailableModels = IndexMap<String, Vec<ModelData>>;

static AVAILABLE_MODELS: LazyLock<AvailableModels> = LazyLock::new(|| {
    read_cache().unwrap_or_else(|err| {
        log::warn!("{err:#}");
        Default::default()
    })
});

/// `None` until they are synced.
pub fn available_models(client_name: &str) -> Option<&'static [ModelData]> {
    AVAILABLE_MODELS.get(client_name).map(|v| v.as_slice())
}

fn read_cache() -> Result<AvailableModels> {
    let path = paths::available_models_file();
    if !path.exists() {
        return Ok(Default::default());
    }
    let error = || format!("Failed to load '{}'", path.display());
    let content = read_to_string(&path).with_context(error)?;
    serde_json::from_str(&content).with_context(error)
}

/// Asks these clients for their models, and keeps them in the cache. The others, and those
/// that fail, keep what they had.
pub async fn sync_models(
    entries: &[ProviderEntry],
    user_agent: Option<&str>,
) -> Result<Vec<(String, Result<Vec<ModelData>>)>> {
    let fetches = entries.iter().map(|entry| async {
        let models = fetch_models(entry, user_agent).await;
        (entry.name().to_string(), models)
    });
    let results = join_all(fetches).await;
    let mut cache = read_cache().unwrap_or_default();
    for (name, result) in &results {
        if let Ok(models) = result {
            cache.insert(name.clone(), models.clone());
        }
    }
    let path = paths::available_models_file();
    ensure_parent_exists(&path)?;
    let content = serde_json::to_string_pretty(&cache)?;
    write(&path, content).with_context(|| format!("Failed to write to '{}'", path.display()))?;
    Ok(results)
}

/// What one client's API lists now, against the cache: the models that appeared, and those
/// that are gone, by name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ModelChanges {
    pub client: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// As `sync_models`, and also what changed against the cache as it was. A client that fails
/// keeps its old list and reports no change; a client the cache did not know yet has no
/// baseline, and reports none either.
pub async fn sync_models_report(
    entries: &[ProviderEntry],
    user_agent: Option<&str>,
) -> Result<(Vec<(String, Result<Vec<ModelData>>)>, Vec<ModelChanges>)> {
    let before = read_cache().unwrap_or_default();
    let results = sync_models(entries, user_agent).await?;
    let after = read_cache().unwrap_or_default();
    Ok((results, diff_models(&before, &after)))
}

fn diff_models(before: &AvailableModels, after: &AvailableModels) -> Vec<ModelChanges> {
    let mut changes = vec![];
    for (client, now) in after {
        let Some(then) = before.get(client) else {
            continue;
        };
        let added: Vec<_> = now
            .iter()
            .filter(|m| !then.iter().any(|t| t.name == m.name))
            .map(|m| m.name.clone())
            .collect();
        let removed: Vec<_> = then
            .iter()
            .filter(|t| !now.iter().any(|m| m.name == t.name))
            .map(|t| t.name.clone())
            .collect();
        if !added.is_empty() || !removed.is_empty() {
            changes.push(ModelChanges {
                client: client.clone(),
                added,
                removed,
            });
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::{AvailableModels, ModelData, diff_models};

    fn cache(pairs: &[(&str, &[&str])]) -> AvailableModels {
        pairs
            .iter()
            .map(|(client, names)| {
                (
                    client.to_string(),
                    names.iter().map(|n| ModelData::new(n)).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn diff_reports_what_appeared_and_what_is_gone() {
        let before = cache(&[("mistral", &["a", "b"]), ("openai", &["x"])]);
        let after = cache(&[("mistral", &["b", "c"]), ("openai", &["x"])]);
        let changes = diff_models(&before, &after);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].client, "mistral");
        assert_eq!(changes[0].added, ["c"]);
        assert_eq!(changes[0].removed, ["a"]);
    }

    #[test]
    fn diff_of_an_unchanged_or_unknown_client_is_empty() {
        let before = cache(&[("mistral", &["a"])]);
        assert!(diff_models(&before, &before).is_empty());
        // No baseline in the cache: nothing to compare against.
        let after = cache(&[("mistral", &["a"]), ("new", &["n"])]);
        assert!(diff_models(&before, &after).is_empty());
    }
}
