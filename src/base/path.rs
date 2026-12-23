use anyhow::{Context, Result, anyhow, bail};
use ignore::WalkBuilder;

use std::fs::create_dir_all;
use std::path::{Component, Path};

pub fn ensure_parent_exists(path: &Path) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("Failed to write to '{}', No parent path", path.display()))?;
    if !parent.exists() {
        create_dir_all(parent).with_context(|| {
            format!(
                "Failed to write to '{}', Cannot create parent directory",
                path.display()
            )
        })?;
    }
    Ok(())
}

/// The folder PenPen keeps its own state in inside a project. Agents never read or write it.
pub const PRIVATE_FOLDER: &str = ".penpen";

/// Whether the path, from the root of a project, is inside [`PRIVATE_FOLDER`].
pub fn is_private(path: &Path) -> bool {
    path.components().any(|v| match v {
        Component::Normal(name) => name.eq_ignore_ascii_case(PRIVATE_FOLDER),
        _ => false,
    })
}

/// A file to send to the model.
pub struct InputFile {
    pub path: String,
    /// Named by the user, or matching the extension they asked for, instead of just
    /// being in a directory.
    pub is_chosen: bool,
}

/// The files `path` stands for: a file, a directory, or a pattern such as `src/**/*.rs`.
/// In directories, hidden files and those ignored by git are left out.
pub fn list_input_files(path: &str) -> Result<Vec<InputFile>> {
    let (base, suffixes, current_only) = parse_glob(path)?;
    let base = Path::new(&base);
    if !base.exists() {
        bail!("Not found '{}'", base.display());
    }
    // `.gitignore` files count even outside of a git repository.
    let entries = WalkBuilder::new(base)
        .require_git(false)
        .max_depth(current_only.then_some(1))
        .sort_by_file_path(|a, b| a.cmp(b))
        .build();
    let is_chosen = base.is_file() || suffixes.is_some();
    let mut files = vec![];
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && is_valid_extension(suffixes.as_ref(), path) {
            files.push(InputFile {
                path: path.display().to_string(),
                is_chosen,
            });
        }
    }
    if files.is_empty() {
        bail!("No file in '{path}', besides those that are hidden or ignored by git");
    }
    Ok(files)
}

pub fn list_file_names<T: AsRef<Path>>(dir: T, ext: &str) -> Vec<String> {
    match std::fs::read_dir(dir.as_ref()) {
        Ok(rd) => {
            let mut names = vec![];
            for entry in rd.flatten() {
                let name = entry.file_name();
                if let Some(name) = name.to_string_lossy().strip_suffix(ext) {
                    names.push(name.to_string());
                }
            }
            names.sort_unstable();
            names
        }
        Err(_) => vec![],
    }
}

pub fn get_patch_extension(path: &str) -> Option<String> {
    Path::new(&path)
        .extension()
        .map(|v| v.to_string_lossy().to_lowercase())
}

pub fn resolve_home_dir(path: &str) -> String {
    let mut path = path.to_string();
    if (path.starts_with("~/") || path.starts_with("~\\"))
        && let Some(home_dir) = dirs::home_dir()
    {
        path.replace_range(..1, &home_dir.display().to_string());
    }
    path
}

fn parse_glob(path_str: &str) -> Result<(String, Option<Vec<String>>, bool)> {
    let glob_result = if let Some(start) = [r"/**/*.", r"\**\*.", r"\**/*.", r"/**\*."]
        .iter()
        .find_map(|pattern| path_str.find(pattern))
    {
        Some((start, 6, false))
    } else if let Some(start) = path_str.find("**/*.").or_else(|| path_str.find(r"**\*.")) {
        if start == 0 {
            Some((start, 5, false))
        } else {
            None
        }
    } else if let Some(start) = path_str.find("/*.").or_else(|| path_str.find(r"\*.")) {
        Some((start, 3, true))
    } else if let Some(start) = path_str.find("*.") {
        if start == 0 {
            Some((start, 2, true))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((start, offset, current_only)) = glob_result {
        let mut base_path = path_str[..start].to_string();
        if base_path.is_empty() {
            base_path = if path_str
                .chars()
                .next()
                .map(|v| v == '/')
                .unwrap_or_default()
            {
                "/"
            } else {
                "."
            }
            .into();
        }

        let extensions = if let Some(curly_brace_end) = path_str[start..].find('}') {
            let end = start + curly_brace_end;
            let extensions_str = &path_str[start + offset..end + 1];
            if extensions_str.starts_with('{') && extensions_str.ends_with('}') {
                extensions_str[1..extensions_str.len() - 1]
                    .split(',')
                    .map(|s| s.to_string())
                    .collect::<Vec<String>>()
            } else {
                bail!("Invalid path '{path_str}'");
            }
        } else {
            let extensions_str = &path_str[start + offset..];
            vec![extensions_str.to_string()]
        };
        let extensions = if extensions.is_empty() {
            None
        } else {
            Some(extensions)
        };
        Ok((base_path, extensions, current_only))
    } else if path_str.ends_with("/**") || path_str.ends_with(r"\**") {
        Ok((path_str[0..path_str.len() - 3].to_string(), None, false))
    } else {
        Ok((path_str.to_string(), None, false))
    }
}

fn is_valid_extension(suffixes: Option<&Vec<String>>, path: &Path) -> bool {
    if let Some(suffixes) = suffixes
        && !suffixes.is_empty()
    {
        if let Some(extension) = path.extension().map(|v| v.to_string_lossy().to_string()) {
            return suffixes.contains(&extension);
        }
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::parse_glob;

    #[test]
    fn test_parse_glob() {
        assert_eq!(parse_glob("dir").unwrap(), ("dir".into(), None, false));
        assert_eq!(parse_glob("dir/**").unwrap(), ("dir".into(), None, false));
        assert_eq!(
            parse_glob("dir/file.md").unwrap(),
            ("dir/file.md".into(), None, false)
        );
        assert_eq!(
            parse_glob("**/*.md").unwrap(),
            (".".into(), Some(vec!["md".into()]), false)
        );
        assert_eq!(
            parse_glob("/**/*.md").unwrap(),
            ("/".into(), Some(vec!["md".into()]), false)
        );
        assert_eq!(
            parse_glob("dir/**/*.md").unwrap(),
            ("dir".into(), Some(vec!["md".into()]), false)
        );
        assert_eq!(
            parse_glob("dir/**/*.{md,txt}").unwrap(),
            ("dir".into(), Some(vec!["md".into(), "txt".into()]), false)
        );
        assert_eq!(
            parse_glob("C:\\dir\\**\\*.{md,txt}").unwrap(),
            (
                "C:\\dir".into(),
                Some(vec!["md".into(), "txt".into()]),
                false
            )
        );
        // A folder of Windows, then a pattern typed with `/`.
        assert_eq!(
            parse_glob("C:\\dir\\**/*.md").unwrap(),
            ("C:\\dir".into(), Some(vec!["md".into()]), false)
        );
        assert_eq!(
            parse_glob("*.md").unwrap(),
            (".".into(), Some(vec!["md".into()]), true)
        );
        assert_eq!(
            parse_glob("/*.md").unwrap(),
            ("/".into(), Some(vec!["md".into()]), true)
        );
        assert_eq!(
            parse_glob("dir/*.md").unwrap(),
            ("dir".into(), Some(vec!["md".into()]), true)
        );
        assert_eq!(
            parse_glob("dir/*.{md,txt}").unwrap(),
            ("dir".into(), Some(vec!["md".into(), "txt".into()]), true)
        );
        assert_eq!(
            parse_glob("C:\\dir\\*.{md,txt}").unwrap(),
            (
                "C:\\dir".into(),
                Some(vec!["md".into(), "txt".into()]),
                true
            )
        );
    }
}
