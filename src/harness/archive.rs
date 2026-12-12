//! Past sessions of a project, kept in `<project>/archive/<timestamp>/`.
use crate::config::paths;
use crate::harness::specs::{SPECS_FILE, load_specs_yaml};

use anyhow::{Context, Result, bail};

use std::fs;
use std::path::{Path, PathBuf};

const ARCHIVE_DIR: &str = "archive";
/// Where older versions moved the sessions whose repository had changed, as
/// `<project>-<timestamp>`.
const SHARED_ARCHIVES_DIR: &str = "archives";

#[derive(Debug)]
pub struct Archive {
    /// Its timestamp.
    pub name: String,
    pub path: PathBuf,
}

impl Archive {
    /// What the session was about.
    pub fn description(&self) -> String {
        let specs = load_specs_yaml(&self.path).unwrap_or_default();
        let titles: Vec<&str> = specs.objectives.iter().map(|v| v.title.as_str()).collect();
        match titles.is_empty() {
            true => "(no objective)".to_string(),
            false => titles.join(" · "),
        }
    }
}

/// The archives of the current project, the newest first.
pub fn list_archives() -> Result<Vec<Archive>> {
    let project = crate::harness::current_project_name()?;
    Ok(list_archives_in(&paths::harness_dir(), &project))
}

fn list_archives_in(harness_dir: &Path, project: &str) -> Vec<Archive> {
    let mut archives = subfolders(&harness_dir.join(project).join(ARCHIVE_DIR));
    for mut archive in subfolders(&harness_dir.join(SHARED_ARCHIVES_DIR)) {
        // `demo-app-<timestamp>` is not an archive of `demo`.
        let name = archive.name.strip_prefix(&format!("{project}-"));
        if let Some(name) = name.filter(|v| is_timestamp(v)) {
            archive.name = name.to_string();
            // They were moved with the older archives of the project.
            archives.extend(subfolders(&archive.path.join(ARCHIVE_DIR)));
            archives.push(archive);
        }
    }
    archives.retain(|v| v.path.join(SPECS_FILE).exists());
    archives.sort_by(|a, b| b.name.cmp(&a.name));
    archives.dedup_by(|a, b| a.name == b.name);
    archives
}

fn subfolders(dir: &Path) -> Vec<Archive> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|v| v.path().is_dir())
        .map(|v| Archive {
            name: v.file_name().to_string_lossy().into_owned(),
            path: v.path(),
        })
        .collect()
}

/// As made by `timestamp()`: `2026-12-07T18-25-29`.
fn is_timestamp(value: &str) -> bool {
    value.len() == 19
        && value.bytes().enumerate().all(|(i, c)| match i {
            4 | 7 | 13 | 16 => c == b'-',
            10 => c == b'T',
            _ => c.is_ascii_digit(),
        })
}

/// Moves the whole session of `project_dir` to its archives.
pub fn archive_session(project_dir: &Path, timestamp: &str) -> Result<PathBuf> {
    if !project_dir.join(SPECS_FILE).exists() {
        bail!(
            "No session to archive: `{SPECS_FILE}` is missing in `{}`",
            project_dir.display()
        );
    }
    set_aside(project_dir, timestamp)
}

/// Moves what is there, even if it is not a complete session.
pub fn set_aside(project_dir: &Path, timestamp: &str) -> Result<PathBuf> {
    let archive = project_dir.join(ARCHIVE_DIR).join(timestamp);
    let paths = session_entries(project_dir)?;
    if paths.is_empty() {
        return Ok(archive);
    }
    fs::create_dir_all(&archive)
        .with_context(|| format!("Unable to create `{}`", archive.display()))?;
    for path in paths {
        let target = archive.join(path.file_name().unwrap_or_default());
        fs::rename(&path, target)
            .with_context(|| format!("Unable to archive `{}`", path.display()))?;
    }
    Ok(archive)
}

/// Deletes the session of `project_dir`, but not its archives.
pub fn delete_session(project_dir: &Path) -> Result<()> {
    for path in session_entries(project_dir)? {
        let result = match path.is_dir() {
            true => fs::remove_dir_all(&path),
            false => fs::remove_file(&path),
        };
        result.with_context(|| format!("Unable to delete `{}`", path.display()))?;
    }
    Ok(())
}

/// Copies an archive to `project_dir`, which must have no session.
pub fn restore_session(archive: &Path, project_dir: &Path) -> Result<()> {
    for path in session_entries(archive)? {
        copy(
            &path,
            &project_dir.join(path.file_name().unwrap_or_default()),
        )?;
    }
    Ok(())
}

fn session_entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries =
        fs::read_dir(dir).with_context(|| format!("Unable to read `{}`", dir.display()))?;
    let paths: std::io::Result<Vec<PathBuf>> = entries.map(|v| Ok(v?.path())).collect();
    let mut paths = paths?;
    paths.retain(|v| !v.ends_with(ARCHIVE_DIR));
    Ok(paths)
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to).with_context(|| format!("Unable to create `{}`", to.display()))?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        fs::copy(from, to).with_context(|| format!("Unable to copy `{}`", from.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{archive_session, delete_session, list_archives_in, restore_session};

    use std::fs;
    use std::path::{Path, PathBuf};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("penpen-archive-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn a_session_comes_back_whole_and_archives_are_kept() {
        let dir = temp_dir("round-trip");
        write(&dir.join("specs.yaml"), "objectives: []\n");
        write(&dir.join("pilot_sessions/exec/dev.yaml"), "messages");
        write(&dir.join("archive/older/specs.yaml"), "older");

        let archive = archive_session(&dir, "2026-01-01T00-00-00").unwrap();
        assert!(!dir.join("specs.yaml").exists());
        assert!(!dir.join("pilot_sessions").exists());
        assert!(!archive.join("archive").exists());
        assert!(archive_session(&dir, "2026-01-01T00-00-01").is_err());

        restore_session(&archive, &dir).unwrap();
        let session = fs::read_to_string(dir.join("pilot_sessions/exec/dev.yaml")).unwrap();
        assert_eq!(session, "messages");
        assert!(archive.join("specs.yaml").exists());

        delete_session(&dir).unwrap();
        assert!(!dir.join("specs.yaml").exists());
        assert!(dir.join("archive/older/specs.yaml").exists());
        assert!(archive.join("specs.yaml").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archives_are_found_wherever_they_were_put() {
        let root = temp_dir("list");
        for path in [
            "demo/archive/2026-01-03T00-00-00",
            "archives/demo-2026-01-02T00-00-00",
            "archives/demo-2026-01-02T00-00-00/archive/2026-01-01T00-00-00",
            // Of other projects.
            "other/archive/2026-01-04T00-00-00",
            "archives/demo-app-2026-01-05T00-00-00",
        ] {
            let specs = "objectives:\n- {id: OBJ-1, title: A title, given: g, when: w, then: t}\n";
            write(&root.join(path).join("specs.yaml"), specs);
        }
        write(
            &root.join("demo/archive/2026-01-06T00-00-00/audit.md"),
            "no specs",
        );
        let archives = list_archives_in(&root, "demo");
        let names: Vec<&str> = archives.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "2026-01-03T00-00-00",
                "2026-01-02T00-00-00",
                "2026-01-01T00-00-00"
            ]
        );
        assert_eq!(archives[0].description(), "A title");
        assert!(list_archives_in(&root, "unknown").is_empty());
        let _ = fs::remove_dir_all(&root);
    }
}
