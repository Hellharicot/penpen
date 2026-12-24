use super::server::git_files;
use crate::domain::client::FunctionDeclaration;
use crate::domain::config::settings::HarnessSettings;
use crate::infra::tools::dotfiles;

use std::collections::BTreeSet;
use std::path::Path;

pub const CODE_TOOLS: [&str; 5] = [
    "outline_file",
    "find_symbol",
    "find_references",
    "trace_calls",
    "rename_symbol",
];

pub fn is_code_tool(name: &str) -> bool {
    CODE_TOOLS.contains(&name)
}

/// Whether any language server is configured for a file extension present in `root`.
pub fn has_configured_language_servers(settings: &HarnessSettings, root: &Path) -> bool {
    !matching_language_extensions(settings, root).is_empty()
}

/// Configured language-server extensions that actually exist in `root` (ignoring dotfiles).
pub fn matching_language_extensions(settings: &HarnessSettings, root: &Path) -> Vec<String> {
    let configured: BTreeSet<String> = settings
        .language_servers
        .iter()
        .flat_map(|v| v.languages.keys())
        .filter(|v| !v.is_empty())
        .cloned()
        .collect();
    if configured.is_empty() || !root.is_dir() {
        return vec![];
    }
    let mut matched = BTreeSet::new();
    let mut record = |path: &Path| {
        if dotfiles::is_blacklisted(root, path) {
            return false;
        }
        if let Some(ext) = path.extension().and_then(|v| v.to_str())
            && configured.contains(ext)
        {
            matched.insert(ext.to_string());
        }
        matched.len() == configured.len()
    };
    if root.join(".git").exists()
        && let Ok(files) = git_files(
            root,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )
    {
        for file in files {
            if record(&file) {
                break;
            }
        }
        return matched.into_iter().collect();
    }
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    const MAX_WALK_ENTRIES: usize = 20_000;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_WALK_ENTRIES {
                return matched.into_iter().collect();
            }
            let path = entry.path();
            if dotfiles::is_blacklisted(root, &path) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir()
                && !matches!(
                    entry.file_name().to_str(),
                    Some("target" | "node_modules" | "__pycache__" | "dist" | "build")
                )
            {
                stack.push(path);
            } else if kind.is_file() && record(&path) {
                return matched.into_iter().collect();
            }
        }
    }
    matched.into_iter().collect()
}

/// Only offers the tools that can work in `root`, and puts the allowed extensions first.
pub fn describe_code_tools(
    functions: &mut Vec<FunctionDeclaration>,
    settings: &HarnessSettings,
    root: &Path,
) {
    let matched = matching_language_extensions(settings, root);
    if matched.is_empty() {
        functions.retain(|v| !is_code_tool(&v.name));
        return;
    }
    let extensions: Vec<String> = matched.iter().map(|v| format!(".{v}")).collect();
    let extensions = extensions.join(", ");
    let finds_symbols = functions.iter().any(|v| v.name == "find_symbol");
    for function in functions {
        match function.name.as_str() {
            "run_read" if finds_symbols => {
                function.description = format!(
                    "{} In {extensions} files, use `find_symbol`, `find_references` and \
                     `outline_file` first to know what to read, then read only those lines.",
                    function.description.trim_end()
                );
            }
            name if is_code_tool(name) => {
                function.description = format!(
                    "For {extensions} files only. {}",
                    function.description.trim()
                );
            }
            _ => continue,
        };
    }
}
