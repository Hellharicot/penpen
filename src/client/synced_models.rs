//! The models each client can use, as its API last listed them: `--sync-models`.
use super::pipeline::fetch_models;
use crate::config::providers::ModelData;
use crate::config::settings::ProviderSettings;
use crate::config::{ensure_parent_exists, paths};

use anyhow::{Context, Result};
use futures_util::future::join_all;
use indexmap::IndexMap;

use std::fs::{read_to_string, write};
use std::path::PathBuf;
use std::sync::LazyLock;

/// By client name.
type SyncedModels = IndexMap<String, Vec<ModelData>>;

static SYNCED_MODELS: LazyLock<SyncedModels> = LazyLock::new(|| {
    read_synced_models().unwrap_or_else(|err| {
        log::warn!("{err:#}");
        Default::default()
    })
});

/// `None` until they are synced.
pub fn synced_models(client_name: &str) -> Option<&'static [ModelData]> {
    SYNCED_MODELS.get(client_name).map(|v| v.as_slice())
}

fn read_synced_models() -> Result<SyncedModels> {
    let path = paths::synced_models_file();
    if !path.exists() {
        return Ok(Default::default());
    }
    let error = || format!("Failed to load '{}'", path.display());
    let content = read_to_string(&path).with_context(error)?;
    serde_yaml_ng::from_str(&content).with_context(error)
}

/// How many models a client has now, or why they could not be listed.
pub type SyncResult = (String, Result<usize>);

/// Asks every client for its models. One that fails keeps those it had. Returns the
/// file written.
pub async fn sync_models(settings: &ProviderSettings) -> Result<(Vec<SyncResult>, PathBuf)> {
    let fetches = settings.clients.iter().map(|entry| async {
        let models = fetch_models(entry, settings.user_agent.as_deref()).await;
        (entry.name().to_string(), models)
    });
    let mut previous = read_synced_models().unwrap_or_default();
    let mut synced = SyncedModels::new();
    let mut results = vec![];
    for (name, models) in join_all(fetches).await {
        let result = models.map(|models| {
            let count = models.len();
            synced.insert(name.clone(), models);
            count
        });
        if result.is_err()
            && let Some(models) = previous.swap_remove(&name)
        {
            synced.insert(name.clone(), models);
        }
        results.push((name, result));
    }
    let path = save_synced_models(&synced)?;
    Ok((results, path))
}

pub fn save_synced_models(synced: &SyncedModels) -> Result<PathBuf> {
    let path = paths::synced_models_file();
    ensure_parent_exists(&path)?;
    let content = serde_yaml_ng::to_string(synced)?;
    write(&path, content).with_context(|| format!("Failed to write to '{}'", path.display()))?;
    Ok(path)
}
