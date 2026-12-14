//! The models that can be used, as the API of each client last listed them. Kept in the
//! cache, which only `--sync-models` writes.
use super::pipeline::fetch_models;
use crate::config::providers::{ModelData, ProviderEntry};
use crate::config::{ensure_parent_exists, paths};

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
    serde_yaml_ng::from_str(&content).with_context(error)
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
    let content = serde_yaml_ng::to_string(&cache)?;
    write(&path, content).with_context(|| format!("Failed to write to '{}'", path.display()))?;
    Ok(results)
}
