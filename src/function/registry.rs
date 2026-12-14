//! The tools of the user and the built-in ones, and which toolkits are loaded.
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
    /// Loads a toolkit and returns its tools, or `None` if it does not exist.
    pub fn activate_toolkit(&mut self, name: &str) -> Option<Vec<String>> {
        let tools = self.toolkits.get(name)?.tools.clone();
        self.active_toolkits.insert(name.to_string());
        Some(tools)
    }

    /// `use_tools` names tools, given as they are, and toolkits, whose tools the model gets
    /// once it has loaded them. Those of a single tool are given at once: saying that they can
    /// be loaded would take as much room.
    pub fn select(&self, use_tools: &str) -> Vec<FunctionDeclaration> {
        let names: Vec<&str> = match use_tools.trim() {
            "all" => {
                let declared = self
                    .functions
                    .declarations()
                    .iter()
                    .map(|v| v.name.as_str());
                let alone = declared.filter(|v| !self.toolkits.contains_tool(v));
                self.toolkits.names().chain(alone).collect()
            }
            names => names.split(',').map(|v| v.trim()).collect(),
        };
        let mut given: HashSet<&str> = HashSet::new();
        let mut loadable = vec![];
        for name in names {
            let Some(toolkit) = self.toolkits.get(name) else {
                given.insert(name);
                continue;
            };
            let tools = toolkit.tools.iter().map(|v| v.as_str());
            let tools: Vec<_> = tools.filter(|v| self.functions.contains(v)).collect();
            if tools.len() <= 1 || self.active_toolkits.contains(name) {
                given.extend(tools);
            } else {
                loadable.push((name, toolkit.description.as_str()));
            }
        }
        let declared = self.functions.declarations().iter();
        let mut functions: Vec<_> = declared
            .filter(|v| given.contains(v.name.as_str()))
            .cloned()
            .collect();
        functions.extend(loader_declaration(&loadable));
        functions
    }
}

#[derive(Debug, Clone, Default)]
pub struct Functions {
    declarations: Vec<FunctionDeclaration>,
    built_in: HashSet<String>,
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

        Ok(Self {
            declarations,
            built_in: Default::default(),
        })
    }

    /// Those of the user come first: one with the same name replaces it.
    pub fn add_built_in(&mut self, declaration: FunctionDeclaration) {
        if !self.contains(&declaration.name) {
            self.built_in.insert(declaration.name.clone());
            self.declarations.push(declaration);
        }
    }

    /// Whether it is a tool of the user.
    pub fn is_own(&self, name: &str) -> bool {
        self.contains(name) && !self.built_in.contains(name)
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

    /// Those of the user come first: one with the same name replaces it.
    pub fn add_built_in(&mut self, name: &str, toolkit: Toolkit) {
        self.map.entry(name.to_string()).or_insert(toolkit);
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.map.keys().map(|v| v.as_str())
    }

    pub fn get(&self, name: &str) -> Option<&Toolkit> {
        self.map.get(name)
    }

    pub fn contains_tool(&self, tool_name: &str) -> bool {
        self.map
            .values()
            .any(|tk| tk.tools.iter().any(|t| t == tool_name))
    }
}

fn loader_declaration(toolkits: &[(&str, &str)]) -> Option<FunctionDeclaration> {
    if toolkits.is_empty() {
        return None;
    }
    let lines = toolkits.iter().map(|(k, v)| format!("\n- {k}: {v}"));
    let names = toolkits.iter().map(|(k, _)| k.to_string()).collect();
    let name = JsonSchema {
        type_value: Some("string".to_string()),
        description: Some("Toolkit name to load".to_string()),
        enum_value: Some(names),
        ..Default::default()
    };
    Some(FunctionDeclaration {
        name: "load_toolkit".to_string(),
        description: format!(
            "Load a toolkit to unlock its tools for the current session.\nAvailable toolkits:{}",
            lines.collect::<String>()
        ),
        parameters: JsonSchema {
            type_value: Some("object".to_string()),
            properties: Some(IndexMap::from([("name".to_string(), name)])),
            required: Some(vec!["name".to_string()]),
            ..Default::default()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::{FunctionDeclaration, JsonSchema, ToolRegistry, Toolkit};

    fn tool(name: &str) -> FunctionDeclaration {
        FunctionDeclaration {
            name: name.to_string(),
            description: String::new(),
            parameters: JsonSchema::default(),
        }
    }

    fn registry() -> ToolRegistry {
        let mut tools = ToolRegistry::default();
        for name in ["read", "write", "search", "alone"] {
            tools.functions.add_built_in(tool(name));
        }
        for (name, list) in [
            ("files", vec!["read", "write"]),
            ("web", vec!["search", "not_installed"]),
        ] {
            let toolkit = Toolkit {
                description: String::new(),
                tools: list.into_iter().map(|v| v.to_string()).collect(),
            };
            tools.toolkits.add_built_in(name, toolkit);
        }
        tools
    }

    fn selected(tools: &ToolRegistry, use_tools: &str) -> Vec<String> {
        let functions = tools.select(use_tools);
        functions.into_iter().map(|v| v.name).collect()
    }

    #[test]
    fn tools_are_given_as_they_are_and_toolkits_have_to_be_loaded() {
        let mut tools = registry();
        assert_eq!(selected(&tools, "write, alone"), ["write", "alone"]);
        assert_eq!(selected(&tools, "files"), ["load_toolkit"]);
        assert_eq!(selected(&tools, "files,read"), ["read", "load_toolkit"]);
        assert_eq!(selected(&tools, "web"), ["search"]);
        assert_eq!(selected(&tools, "unknown"), [""; 0]);
        assert_eq!(selected(&tools, "all"), ["search", "alone", "load_toolkit"]);

        tools.activate_toolkit("files");
        assert_eq!(selected(&tools, "files"), ["read", "write"]);
        // Loaded, but not for this role.
        assert_eq!(selected(&tools, "alone"), ["alone"]);
    }

    #[test]
    fn tools_and_toolkits_of_the_user_replace_the_built_in_ones() {
        let mut tools = ToolRegistry::default();
        tools.functions.add_for_test(tool("mine"));
        tools.functions.add_built_in(tool("mine"));
        tools.functions.add_built_in(tool("other"));
        assert!(tools.functions.is_own("mine"));
        assert!(!tools.functions.is_own("other") && !tools.functions.is_own("missing"));
        assert_eq!(tools.functions.declarations().len(), 2);
    }
}
