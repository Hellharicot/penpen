//! The files of the project at some point, kept by Git, to show what changed and to undo it. Without those that Git ignores.
use crate::base::temp_file;
use crate::infra::sys::{git_command, run_command_with_output};

use anyhow::{Context, Result, bail};

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Snapshot {
    repo: PathBuf,
    /// As Git names it.
    pub tree: String,
}

#[derive(Debug, PartialEq)]
pub struct FileCount {
    pub name: String,
    /// Added, then removed. `None` when it is not text.
    pub lines: Option<(usize, usize)>,
}

impl Snapshot {
    /// Committed or not. It goes through an index of its own: that of the user stays as it is.
    pub fn take(repo: &Path) -> Result<Self> {
        let index = temp_file("-index-", "");
        let current = git_in(repo, &["rev-parse", "--git-path", "index"], None)?;
        // Only to be faster, as it knows which files are unchanged.
        let _ = std::fs::copy(repo.join(current.trim()), &index);
        let tree = git_in(repo, &["add", "-A"], Some(&index))
            .and_then(|_| git_in(repo, &["write-tree"], Some(&index)));
        let _ = std::fs::remove_file(&index);
        Ok(Self {
            repo: repo.to_path_buf(),
            tree: tree?.trim().to_string(),
        })
    }

    pub fn of_commit(repo: &Path, commit: &str) -> Result<Self> {
        let name = format!("{commit}^{{tree}}");
        let tree = git_in(repo, &["rev-parse", "--verify", &name], None)?;
        Ok(Self {
            repo: repo.to_path_buf(),
            tree: tree.trim().to_string(),
        })
    }

    pub fn changed(&self, after: &Self) -> Result<Vec<String>> {
        let files = self.compare(after)?.into_iter().map(|(_, file)| file);
        Ok(files.collect())
    }

    /// Each file, and whether it is new.
    fn compare(&self, after: &Self) -> Result<Vec<(bool, String)>> {
        let args = ["diff-tree", "-r", "-z", "--name-status", "--no-renames"];
        let output = self.git(&[&args[..], &[&self.tree, &after.tree]].concat())?;
        let fields: Vec<_> = output.split('\0').collect();
        let (pairs, _) = fields.as_chunks::<2>();
        let files = pairs
            .iter()
            .map(|[status, file]| (*status == "A", file.to_string()));
        Ok(files.collect())
    }

    pub fn count_lines(&self, after: &Self) -> Result<Vec<FileCount>> {
        let args = ["diff-tree", "-r", "-z", "--numstat", "--no-renames"];
        let output = self.git(&[&args[..], &[&self.tree, &after.tree]].concat())?;
        let entries = output.split('\0').filter_map(|v| {
            let mut fields = v.splitn(3, '\t');
            let (added, removed, name) = (fields.next()?, fields.next()?, fields.next()?);
            let lines = added.parse().ok().zip(removed.parse().ok());
            let name = name.to_string();
            Some(FileCount { name, lines })
        });
        Ok(entries.collect())
    }

    pub fn diff(&self, after: &Self) -> Result<Vec<String>> {
        let output = git_command()
            .arg("-C")
            .arg(&self.repo)
            .args(["diff-tree", "-r", "-p", "--no-renames", "--no-color"])
            .args(["--no-ext-diff", "--no-textconv", &self.tree, &after.tree])
            .output()
            .context("Unable to run `git diff-tree`")?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            bail!("`git diff-tree` failed: {}", error.trim());
        }
        // Not all files are in UTF-8.
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(text.lines().map(|v| v.to_string()).collect())
    }

    /// Puts back those of these files that changed.
    pub fn restore(&self, after: &Self, files: &[String]) -> Result<()> {
        let changes = self.compare(after)?.into_iter();
        let (new, others): (Vec<_>, Vec<_>) = changes
            .filter(|(_, file)| files.contains(file))
            .partition(|(is_new, _)| *is_new);
        // First, as a link may have replaced a folder: Git would write where it leads.
        for (_, file) in new {
            let path = self.repo.join(file);
            match std::fs::remove_file(&path) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    return Err(err).with_context(|| format!("Unable to delete {path:?}"));
                }
                _ => {}
            }
            let folders = path.ancestors().skip(1).take_while(|v| *v != self.repo);
            for folder in folders {
                // Fails on those that still have something.
                if std::fs::remove_dir(folder).is_err() {
                    break;
                }
            }
        }
        let source = format!("--source={}", self.tree);
        let args = [
            "--literal-pathspecs",
            "restore",
            "--worktree",
            &source,
            "--",
        ];
        for group in others.chunks(500) {
            let files: Vec<_> = group.iter().map(|(_, file)| file.as_str()).collect();
            self.git(&[&args[..], &files].concat())?;
        }
        Ok(())
    }

    /// `None` when there is no such file.
    pub fn read(&self, file: &str) -> Result<Option<String>> {
        let args = ["--literal-pathspecs", "ls-tree", "--name-only", &self.tree];
        match self.git(&[&args[..], &["--", file]].concat())?.is_empty() {
            true => Ok(None),
            false => self
                .git(&["cat-file", "blob", &format!("{}:{file}", self.tree)])
                .map(Some),
        }
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        git_in(&self.repo, args, None)
    }
}

pub fn git_in(repo: &Path, args: &[&str], index: Option<&Path>) -> Result<String> {
    let repo = repo.to_string_lossy();
    let envs = index.map(|v| {
        let index = v.to_string_lossy().into_owned();
        HashMap::from([("GIT_INDEX_FILE".to_string(), index)])
    });
    let args = [&["-C", &*repo], args].concat();
    let (ok, stdout, stderr) = run_command_with_output("git", &args, envs)?;
    if !ok {
        bail!("`git {}` failed: {}", args[2..].join(" "), stderr.trim());
    }
    Ok(stdout)
}

#[cfg(all(test, unix))]
mod tests {
    use super::{FileCount, Snapshot, git_in};

    use std::fs;

    #[test]
    fn all_that_changed_is_shown_and_put_back() {
        let dir = std::env::temp_dir().join(format!("penpen-snapshot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let outside = dir.with_extension("outside");
        fs::create_dir_all(dir.join("folder")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        git_in(&dir, &["init", "-q"], None).unwrap();
        for file in ["a.txt", "b.txt", "folder/c.txt"] {
            fs::write(dir.join(file), "before\n").unwrap();
        }
        let before = Snapshot::take(&dir).unwrap();
        fs::write(dir.join("a.txt"), b"after \xff\n").unwrap();
        fs::remove_file(dir.join("b.txt")).unwrap();
        fs::create_dir(dir.join("b.txt")).unwrap();
        fs::write(dir.join("b.txt/d.txt"), "new\n").unwrap();
        fs::remove_dir_all(dir.join("folder")).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("folder")).unwrap();

        let after = Snapshot::take(&dir).unwrap();
        let files = before.changed(&after).unwrap();
        let expected = ["a.txt", "b.txt", "b.txt/d.txt", "folder", "folder/c.txt"];
        assert_eq!(files, expected);
        let counts = before.count_lines(&after).unwrap();
        let added = FileCount {
            name: "b.txt/d.txt".into(),
            lines: Some((1, 0)),
        };
        assert_eq!(counts.len(), 5);
        assert!(counts.contains(&added), "{counts:?}");
        let diff = before.diff(&after).unwrap();
        for line in ["-before", "+new", "+after \u{fffd}"] {
            assert!(diff.iter().any(|v| v == line), "{line}: {diff:#?}");
        }
        before.restore(&after, &files).unwrap();
        for file in ["a.txt", "b.txt", "folder/c.txt"] {
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), "before\n");
        }
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        let now = Snapshot::take(&dir).unwrap();
        assert_eq!(now.tree, before.tree);
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }
}
