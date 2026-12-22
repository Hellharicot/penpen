//! Where CODE mode keeps the work on a project: `.penpen/harness/`, at the root of the project.
//!
//! The folder ignores itself with its own `.gitignore`: an entry in that of the project would
//! be missing on the branches made before it, where `git add -A` would then commit the folder.
use crate::utils::git_in_folder;

use anyhow::{Context, Result, bail};

use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const PRIVATE_FOLDER: &str = ".penpen";
const HARNESS_FOLDER: &str = "harness";
const IGNORE_ALL: &str = "# Made by PenPen, for Git to ignore this folder.\n*\n";

/// The closest folder with a `.git`, as Git does. Without one, the current folder: it is where
/// CODE mode makes the repository.
pub fn project_root() -> Result<PathBuf> {
    let cwd = env::current_dir().context("Unable to read current directory")?;
    // Like the config: tests never reach the session of who works on PenPen, with `cargo test`.
    #[cfg(test)]
    if cwd.starts_with(env!("CARGO_MANIFEST_DIR")) {
        return Ok(env::temp_dir().join(format!("penpen-test-project-{}", std::process::id())));
    }
    let root = cwd.ancestors().find(|v| v.join(".git").exists());
    Ok(root.unwrap_or(&cwd).to_path_buf())
}

pub fn project_harness_dir() -> Result<PathBuf> {
    Ok(project_root()?.join(PRIVATE_FOLDER).join(HARNESS_FOLDER))
}

/// The tools of the agents work from the current folder, so it must be the root.
pub fn check_at_root() -> Result<()> {
    let root = project_root()?;
    if env::current_dir()? != root {
        bail!(
            "CODE mode works from the root of the repository: start PenPen in `{}`",
            root.display()
        );
    }
    Ok(())
}

/// What a repository brings could hold approvals, and messages for the agents: only the folder
/// that PenPen made is trusted.
pub fn check_private_folder(root: &Path) -> Result<()> {
    let folder = root.join(PRIVATE_FOLDER);
    if folder.is_symlink() {
        bail!(
            "`{}` is a link: CODE mode needs a folder of its own there",
            folder.display()
        );
    }
    // Fails outside of a repository, where nothing can be tracked.
    if let Ok((true, tracked)) = git_in_folder(root, &["ls-files", "--", PRIVATE_FOLDER])
        && !tracked.trim().is_empty()
    {
        bail!(
            "Git tracks `{PRIVATE_FOLDER}`, which is only for this machine, so it is not trusted. \
             Look at what it holds, then `git rm -r {PRIVATE_FOLDER}` and commit"
        );
    }
    Ok(())
}

/// Makes the folder if needed, and Git ignore it. To call before anything is committed.
pub fn keep_out_of_git(root: &Path) -> Result<()> {
    check_private_folder(root)?;
    let folder = root.join(PRIVATE_FOLDER);
    // It holds the conversations of CODE mode: only its owner reads them.
    crate::config::paths::make_private(&folder)?;
    let ignore = folder.join(".gitignore");
    if fs::read_to_string(&ignore).is_ok_and(|v| v == IGNORE_ALL) {
        return Ok(());
    }
    fs::create_dir_all(&folder)
        .with_context(|| format!("Unable to create `{}`", folder.display()))?;
    fs::write(&ignore, IGNORE_ALL)
        .with_context(|| format!("Unable to write `{}`", ignore.display()))
}

/// The root of the project of this harness folder, if it is one.
pub fn root_of(harness_dir: &Path) -> Option<&Path> {
    let folder = harness_dir.parent()?;
    folder.ends_with(PRIVATE_FOLDER).then(|| folder.parent())?
}

/// Whether the path, from the root of a project, is in such a folder.
pub fn is_private(path: &Path) -> bool {
    path.components().any(|v| match v {
        Component::Normal(name) => name.eq_ignore_ascii_case(PRIVATE_FOLDER),
        _ => false,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::{is_private, keep_out_of_git, project_harness_dir, root_of};
    use crate::utils::git_in_folder;

    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn repo(tag: &str, name: &str) -> PathBuf {
        let dir = env::temp_dir()
            .join(format!("penpen-project-{tag}-{}", std::process::id()))
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        assert!(git_in_folder(&dir, &["init", "-q"]).unwrap().0);
        dir.canonicalize().unwrap()
    }

    #[test]
    fn projects_with_the_same_name_have_their_own_folder() {
        let _lock = crate::harness::test_support::CWD_TEST_LOCK
            .lock()
            .unwrap_or_else(|v| v.into_inner());
        let (work, perso) = (repo("work", "api"), repo("perso", "api"));
        let back = env::current_dir().unwrap();
        let dir_from = |folder: &Path| {
            env::set_current_dir(folder).unwrap();
            project_harness_dir().unwrap()
        };
        let found = [
            dir_from(&work),
            dir_from(&perso),
            dir_from(&work.join("src")),
        ];
        env::set_current_dir(back).unwrap();

        assert_eq!(found[0], work.join(".penpen/harness"));
        assert_eq!(found[1], perso.join(".penpen/harness"));
        assert_eq!(found[2], found[0]);
        assert_eq!(root_of(&found[0]), Some(work.as_path()));
        assert_eq!(root_of(Path::new("/tmp/blackboard")), None);
    }

    #[test]
    fn tests_never_reach_the_session_of_this_repository() {
        let _lock = crate::harness::test_support::CWD_TEST_LOCK
            .lock()
            .unwrap_or_else(|v| v.into_inner());
        let dir = project_harness_dir().unwrap();
        assert!(!dir.starts_with(env!("CARGO_MANIFEST_DIR")), "{dir:?}");
    }

    #[test]
    fn git_never_sees_the_folder() {
        let root = repo("ignored", "api");
        keep_out_of_git(&root).unwrap();
        fs::create_dir_all(root.join(".penpen/harness")).unwrap();
        fs::write(root.join(".penpen/harness/state.yaml"), "x").unwrap();
        let git = |args: &[&str]| git_in_folder(&root, args).unwrap().1;
        git(&["add", "-A"]);
        assert_eq!(git(&["status", "--porcelain"]), "");
        assert!(
            !root.join(".gitignore").exists(),
            "that of the user is not changed"
        );
    }

    #[test]
    fn a_folder_from_the_repository_is_not_trusted() {
        let root = repo("tracked", "api");
        fs::create_dir_all(root.join(".penpen/harness")).unwrap();
        fs::write(root.join(".penpen/harness/state.yaml"), "x").unwrap();
        git_in_folder(&root, &["add", "-A"]).unwrap();
        let error = keep_out_of_git(&root).unwrap_err().to_string();
        assert!(error.contains("not trusted"), "{error}");

        let linked = repo("linked", "api");
        std::os::unix::fs::symlink(&root, linked.join(".penpen")).unwrap();
        let error = keep_out_of_git(&linked).unwrap_err().to_string();
        assert!(error.contains("is a link"), "{error}");
    }

    #[test]
    fn the_folder_is_known_in_paths() {
        for path in [".penpen", ".penpen/harness/state.yaml", "sub/.PenPen/x"] {
            assert!(is_private(Path::new(path)), "{path}");
        }
        for path in ["penpen", ".penpenrc", "src/.penpen.rs"] {
            assert!(!is_private(Path::new(path)), "{path}");
        }
    }
}
