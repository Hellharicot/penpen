use super::command::run_loader_command;
use super::request::DEFAULT_EXTENSION;
use crate::base::path::get_patch_extension;

use anyhow::{Result, anyhow};
use serde::Deserialize;

use std::collections::HashMap;

#[derive(Debug, Clone, Deserialize)]
pub struct LoadedDocument {
    pub path: String,
    pub contents: String,
}

/// The text of a file, through the loader of its extension if there is one.
pub async fn load_file(loaders: &HashMap<String, String>, path: &str) -> Result<String> {
    let extension = get_patch_extension(path).unwrap_or_else(|| DEFAULT_EXTENSION.into());
    match loaders.get(&extension) {
        Some(loader_command) => run_loader_command(path, &extension, loader_command),
        None => Ok(tokio::fs::read_to_string(path).await?),
    }
}

pub fn is_loader_protocol(loaders: &HashMap<String, String>, path: &str) -> bool {
    match path.split_once(':') {
        Some((protocol, _)) => loaders.contains_key(protocol),
        None => false,
    }
}

pub fn load_protocol_path(
    loaders: &HashMap<String, String>,
    path: &str,
) -> Result<Vec<LoadedDocument>> {
    let (protocol, loader_command, new_path) = path
        .split_once(':')
        .and_then(|(protocol, path)| {
            let loader_command = loaders.get(protocol)?;
            Some((protocol, loader_command, path))
        })
        .ok_or_else(|| anyhow!("No document loader for '{}'", path))?;
    let contents = run_loader_command(new_path, protocol, loader_command)?;
    let output = if let Ok(list) = serde_json::from_str::<Vec<LoadedDocument>>(&contents) {
        list.into_iter()
            .map(|mut v| {
                if v.path.starts_with(path) {
                } else if v.path.starts_with(new_path) {
                    v.path = format!("{}:{}", protocol, v.path);
                } else {
                    v.path = format!("{}/{}", path, v.path);
                }
                v
            })
            .collect()
    } else {
        vec![LoadedDocument {
            path: path.into(),
            contents,
        }]
    };
    Ok(output)
}
