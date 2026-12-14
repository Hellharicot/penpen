//! Completing the path of a file as it is typed.
use super::{is_url, resolve_home_dir};

use std::fs::read_dir;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCompletion {
    /// What was typed, completed. Ends with a separator for a directory.
    pub path: String,
    /// The last part of it.
    pub name: String,
}

impl PathCompletion {
    pub fn is_dir(&self) -> bool {
        self.path.ends_with(is_separator)
    }
}

fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// The files that start with what is typed, directories first. Hidden ones only after a dot.
pub fn complete_path(typed: &str) -> Vec<PathCompletion> {
    if is_url(typed) || typed.starts_with('`') {
        return vec![];
    }
    let start = typed.rfind(is_separator).map_or(0, |v| v + 1);
    let (dir, start) = typed.split_at(start);
    if matches!(start, "~" | "..") && (dir.is_empty() || start == "..") {
        return vec![PathCompletion {
            path: format!("{typed}/"),
            name: format!("{start}/"),
        }];
    }
    let searched = match dir {
        "" => ".".to_string(),
        dir => resolve_home_dir(dir),
    };
    let Ok(entries) = read_dir(searched) else {
        return vec![];
    };
    let mut found: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let is_hidden = name.starts_with('.') && !start.starts_with('.');
            // Follows links.
            (!is_hidden).then(|| (!entry.path().is_dir(), name))
        })
        .collect();
    let matches_case = found.iter().any(|(_, name)| name.starts_with(start));
    let lower_start = start.to_lowercase();
    found.retain(|(_, name)| match matches_case {
        true => name.starts_with(start),
        false => name.to_lowercase().starts_with(&lower_start),
    });
    found.sort();
    let found = found.into_iter().map(|(is_file, name)| {
        let name = if is_file { name } else { format!("{name}/") };
        PathCompletion {
            path: format!("{dir}{name}"),
            name,
        }
    });
    found.collect()
}

/// What all of them start with.
pub fn common_start(texts: &[String]) -> Option<String> {
    let (first, others) = texts.split_first()?;
    let mut common = first.as_str();
    for text in others {
        let same = common.char_indices().zip(text.chars());
        let end = same.take_while(|((_, a), b)| a == b).last();
        common = &common[..end.map_or(0, |((i, c), _)| i + c.len_utf8())];
    }
    Some(common.to_string())
}

#[cfg(test)]
mod tests {
    use super::{common_start, complete_path};

    use std::fs;

    #[test]
    fn files_are_found_as_they_are_typed() {
        let dir = std::env::temp_dir().join(format!("penpen-complete-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src/deep")).unwrap();
        for name in [
            "setup.md",
            "Notes.md",
            ".hidden",
            "src/main.rs",
            "src/été.txt",
        ] {
            fs::write(dir.join(name), "").unwrap();
        }
        let root = dir.display().to_string();
        let names = |typed: &str| -> Vec<String> {
            let found = complete_path(&format!("{root}/{typed}"));
            assert!(found.iter().all(|v| v.path.starts_with(&root)));
            found.into_iter().map(|v| v.name).collect()
        };
        assert_eq!(names(""), ["src/", "Notes.md", "setup.md"]);
        assert_eq!(names("s"), ["src/", "setup.md"]);
        assert_eq!(names("note"), ["Notes.md"]);
        assert_eq!(names(".h"), [".hidden"]);
        assert_eq!(names("src/"), ["deep/", "main.rs", "été.txt"]);
        assert!(names("nope").is_empty() && names("nope/").is_empty());
        assert_eq!(names("src/.."), ["../"]);
        assert_eq!(complete_path("~")[0].path, "~/");
        assert!(complete_path("https://exa").is_empty());
        assert!(complete_path("`git").is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_is_common_is_found() {
        let common = |texts: &[&str]| {
            let texts: Vec<_> = texts.iter().map(|v| v.to_string()).collect();
            common_start(&texts)
        };
        assert_eq!(common(&["main.rs", "mainly"]).as_deref(), Some("main"));
        assert_eq!(common(&["été", "étai"]).as_deref(), Some("ét"));
        assert_eq!(common(&["a", "b"]).as_deref(), Some(""));
        assert_eq!(common(&[]), None);
    }
}
