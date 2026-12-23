//! Filesystem loading of tool declarations and toolkit definitions.
use crate::domain::client::FunctionDeclaration;
use crate::domain::function::registry::{Functions, Toolkit, Toolkits};

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;

use std::fs;
use std::path::{Path, PathBuf};

pub fn load_functions(tools_dir: &Path) -> Result<Functions> {
    let mut declarations: Vec<FunctionDeclaration> = vec![];
    if tools_dir.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(tools_dir)
            .with_context(|| format!("Failed to read tools dir {}", tools_dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir())
            .collect();
        entries.sort();
        for toolkit_dir in entries {
            let mut files: Vec<PathBuf> = fs::read_dir(&toolkit_dir)
                .with_context(|| format!("Failed to read toolkit dir {}", toolkit_dir.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|ext| ext == "yaml"))
                .collect();
            files.sort();
            for file in files {
                let ctx = || format!("Failed to load tool declaration {}", file.display());
                let content = fs::read_to_string(&file).with_context(ctx)?;
                let decl: FunctionDeclaration =
                    serde_yaml_ng::from_str(&content).with_context(ctx)?;
                if declarations.iter().any(|d| d.name == decl.name) {
                    bail!(
                        "Duplicate tool declaration '{}' at {}",
                        decl.name,
                        file.display()
                    );
                }
                declarations.push(decl);
            }
        }
    }

    Ok(Functions::from_declarations(declarations))
}

pub fn load_toolkits(path: &Path) -> Result<Toolkits> {
    let map: IndexMap<String, Toolkit> = if path.exists() {
        let ctx = || format!("Failed to load toolkits at {}", path.display());
        let content = fs::read_to_string(path).with_context(ctx)?;
        serde_yaml_ng::from_str(&content).with_context(ctx)?
    } else {
        IndexMap::new()
    };
    Ok(Toolkits::from_map(map))
}
