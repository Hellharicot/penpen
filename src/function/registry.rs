//! The tools installed on this machine, and which toolkits are unlocked.
use crate::client::{FunctionDeclaration, JsonSchema};

use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use serde::Deserialize;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct ToolRegistry {
    pub functions: Functions,
    pub toolkits: Toolkits,
    pub active_toolkits: HashSet<String>,
}

impl ToolRegistry {
    /// Unlocks a toolkit and returns its tools, or `None` if it does not exist.
    pub fn activate_toolkit(&mut self, name: &str) -> Option<Vec<String>> {
        let tools = self.toolkits.get(name)?.tools.clone();
        self.active_toolkits.insert(name.to_string());
        Some(tools)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Functions {
    declarations: Vec<FunctionDeclaration>,
}

impl Functions {
    pub fn init(tools_dir: &Path) -> Result<Self> {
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
                    .with_context(|| {
                        format!("Failed to read toolkit dir {}", toolkit_dir.display())
                    })?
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

        Ok(Self { declarations })
    }

    /// Those of the user come first: one with the same name replaces it.
    pub fn add_built_in(&mut self, declaration: FunctionDeclaration) {
        if !self.contains(&declaration.name) {
            self.declarations.push(declaration);
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.declarations.iter().any(|v| v.name == name)
    }

    pub fn declarations(&self) -> &[FunctionDeclaration] {
        &self.declarations
    }

    pub fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    #[cfg(test)]
    pub fn add_for_test(&mut self, decl: FunctionDeclaration) {
        self.declarations.push(decl);
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Toolkit {
    pub description: String,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Toolkits {
    map: IndexMap<String, Toolkit>,
}

impl Toolkits {
    pub fn init(path: &Path) -> Result<Self> {
        let map: IndexMap<String, Toolkit> = if path.exists() {
            let ctx = || format!("Failed to load toolkits at {}", path.display());
            let content = fs::read_to_string(path).with_context(ctx)?;
            serde_yaml_ng::from_str(&content).with_context(ctx)?
        } else {
            IndexMap::new()
        };
        Ok(Self { map })
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Toolkit> {
        self.map.get(name)
    }

    pub fn contains_tool(&self, tool_name: &str) -> bool {
        self.map
            .values()
            .any(|tk| tk.tools.iter().any(|t| t == tool_name))
    }

    pub fn is_tool_active(&self, tool_name: &str, active: &HashSet<String>) -> bool {
        active.iter().any(|tk_name| {
            self.map
                .get(tk_name)
                .is_some_and(|tk| tk.tools.iter().any(|t| t == tool_name))
        })
    }

    pub fn loader_declaration(
        &self,
        active: &HashSet<String>,
        allowed_tools: &HashSet<String>,
    ) -> Option<FunctionDeclaration> {
        let available: Vec<(&String, &Toolkit)> = self
            .map
            .iter()
            .filter(|(name, tk)| {
                !active.contains(*name) && tk.tools.iter().any(|t| allowed_tools.contains(t))
            })
            .collect();
        if available.is_empty() {
            return None;
        }
        let summary = available
            .iter()
            .map(|(k, v)| format!("- {k}: {}", v.description))
            .collect::<Vec<_>>()
            .join("\n");
        let enum_values = available.iter().map(|(k, _)| (*k).clone()).collect();

        let mut props = IndexMap::new();
        props.insert(
            "name".to_string(),
            JsonSchema {
                type_value: Some("string".to_string()),
                description: Some("Toolkit name to load".to_string()),
                properties: None,
                items: None,
                any_of: None,
                enum_value: Some(enum_values),
                default: None,
                required: None,
            },
        );

        Some(FunctionDeclaration {
            name: "load_toolkit".to_string(),
            description: format!(
                "Load a toolkit to unlock its tools for the current session.\nAvailable toolkits:\n{summary}"
            ),
            parameters: JsonSchema {
                type_value: Some("object".to_string()),
                description: None,
                properties: Some(props),
                items: None,
                any_of: None,
                enum_value: None,
                default: None,
                required: Some(vec!["name".to_string()]),
            },
        })
    }
}
