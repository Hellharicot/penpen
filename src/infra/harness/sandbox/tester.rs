//! Where `_tester` works: a copy of the branch, which is thrown away with the tests it added.
//! Only its report goes back, with those tests as text and what the harness saw it run.
//!
//! The copy is a repository of its own, rather than a worktree: that would share the branches,
//! the settings and the hooks of the user.
use crate::base::{new_uuid_v4, sha256, temp_file};
use crate::domain::tools::truncate_tool_output_with;
use crate::domain::ui_port::say;
use crate::infra::storage::paths::tester_dir;
use crate::infra::tools::lsp::real_path;
use crate::infra::tools::snapshot::{Snapshot, git_in};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// Copies that keep their folder and their build for the next tester. Beyond, a copy is thrown
/// away with its folder, and waits for the build of the first one.
const MAX_REUSED_COPIES: usize = 8;

const COMMIT: [&str; 15] = [
    "-c",
    "user.name=PenPen",
    "-c",
    "user.email=penpen@localhost",
    "-c",
    "commit.gpgsign=false",
    "-c",
    "core.hooksPath=/dev/null",
    "commit",
    "-q",
    "--allow-empty",
    "--no-verify",
    "--cleanup=verbatim",
    "-m",
    "the branch to test",
];

#[derive(Debug, PartialEq, Eq)]
enum EntryStamp {
    Dir,
    File {
        len: u64,
        modified: Option<SystemTime>,
        #[cfg(unix)]
        mode: u32,
        #[cfg(not(unix))]
        readonly: bool,
    },
    Symlink(PathBuf),
}

impl EntryStamp {
    fn from_path(path: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_dir() {
            return Ok(Self::Dir);
        }
        if meta.file_type().is_symlink() {
            return Ok(Self::Symlink(fs::read_link(path)?));
        }
        Ok(Self::File {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            mode: {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode()
            },
            #[cfg(not(unix))]
            readonly: meta.permissions().readonly(),
        })
    }
}

pub(in crate::infra::harness) type ExtractedAdditions = (Vec<(PathBuf, Vec<u8>)>, String);

/// Cleaned when dropped, however the tester ends. Reusable `work-{id}` directories keep their
/// path and unchanged file `mtime`s across calls so Cargo can reuse incremental artifacts.
#[derive(Debug)]
pub struct TesterCopy {
    root: PathBuf,
    /// Exclusive OS lock guarding a reusable `work-{id}` directory; `None` for an ephemeral
    /// `copy-{uuid}` fallback used when another run holds the lock.
    lock: Option<File>,
    /// The branch as the tester got it: what it may only add to.
    original: Snapshot,
    /// Trusted filesystem stamps recorded before `_tester` runs, so `Drop` never trusts `.git`.
    original_entries: HashMap<PathBuf, EntryStamp>,
    /// Kept from one copy to the next, or each would build all the dependencies again.
    build_dir: PathBuf,
    /// When `true`, this copy is only for writing tests alongside Build: compiling and running
    /// tests are refused so it never contends with Build or `async_oracle`.
    author_only: bool,
    /// Relative paths written by `write_file`/`edit_file` during this session, so newly created
    /// test files that happen to match `.gitignore` are still captured cleanly.
    authored_paths: Mutex<BTreeSet<PathBuf>>,
    runs: Mutex<Vec<Value>>,
}

impl TesterCopy {
    /// With what is not committed yet, but not what Git ignores.
    pub fn create(project: &Path) -> Result<Self> {
        let base = tester_dir();
        fs::create_dir_all(&base)
            .with_context(|| format!("Unable to create `{}`", base.display()))?;
        let (base, project) = (base.canonicalize()?, project.canonicalize()?);
        if base.starts_with(&project) {
            bail!("The cache of PenPen is in the project: the tester needs a folder outside of it");
        }
        let id: String = sha256(&project.to_string_lossy())
            .chars()
            .take(12)
            .collect();
        let (root, lock, build_dir) = acquire_work_dir(&base, &id)?;
        let reusable = lock.is_some();
        let branch = Snapshot::take(&project)?;
        let (original, original_entries) =
            match Self::fill_from_tree(&project, &branch.tree, &root, reusable) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = fs::remove_dir_all(&root);
                    return Err(err.context("Unable to copy the branch for the tester"));
                }
            };
        Ok(Self {
            root,
            lock,
            original,
            original_entries,
            build_dir,
            author_only: false,
            authored_paths: Default::default(),
            runs: Default::default(),
        })
    }

    /// Exports one exact immutable Git commit into an isolated slot for background test authoring
    /// while Build continues on the live working tree.
    pub(in crate::infra::harness) fn create_at_commit(
        project: &Path,
        commit: &str,
        author_only: bool,
    ) -> Result<Self> {
        let base = tester_dir();
        fs::create_dir_all(&base)
            .with_context(|| format!("Unable to create `{}`", base.display()))?;
        let (base, project) = (base.canonicalize()?, project.canonicalize()?);
        if base.starts_with(&project) {
            bail!("The cache of PenPen is in the project: the tester needs a folder outside of it");
        }
        let id: String = sha256(&project.to_string_lossy())
            .chars()
            .take(12)
            .collect();
        let (root, lock) = acquire_named_dir(&base, "author", "author-copy", &id)?;
        let reusable = lock.is_some();
        let build_dir = base.join(format!("author-build-{id}"));
        let (original, original_entries) =
            match Self::fill_from_tree(&project, commit, &root, reusable) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = fs::remove_dir_all(&root);
                    return Err(
                        err.context("Unable to export commit for background test authoring")
                    );
                }
            };
        Ok(Self {
            root,
            lock,
            original,
            original_entries,
            build_dir,
            author_only,
            authored_paths: Default::default(),
            runs: Default::default(),
        })
    }

    fn fill_from_tree(
        project: &Path,
        tree: &str,
        root: &Path,
        reusable: bool,
    ) -> Result<(Snapshot, HashMap<PathBuf, EntryStamp>)> {
        sync_from_tree(project, tree, root, reusable)?;
        let mut original_entries = HashMap::new();
        if reusable {
            collect_entries(root, Path::new(""), &mut original_entries)?;
        }
        git_in(root, &["init", "-q", "--template="], None)?;
        // Forced, as files can be both tracked and ignored.
        git_in(root, &["add", "-A", "-f"], None)?;
        git_in(root, &COMMIT, None)?;
        Ok((Snapshot::of_commit(root, "HEAD")?, original_entries))
    }

    pub fn author_only(&self) -> bool {
        self.author_only
    }

    pub fn record_authored_path(&self, rel: &Path) {
        if !rel.is_absolute() && !rel.as_os_str().is_empty() {
            self.authored_paths
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(rel.to_path_buf());
        }
    }

    /// Extracts newly created regular test files (including ones matching `.gitignore` that were
    /// written in this session, while rejecting symlinks) and a unified diff patch of add-only
    /// edits to existing files so they can be persisted in the temporary suite overlay.
    pub(in crate::infra::harness) fn extract_additions(&self) -> Result<ExtractedAdditions> {
        let untracked = git_in(
            &self.root,
            &["ls-files", "--others", "--exclude-standard", "-z"],
            None,
        )?;
        let mut candidates: BTreeSet<PathBuf> = untracked
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
        let authored: Vec<PathBuf> = self
            .authored_paths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        for rel in authored {
            if candidates.contains(&rel) {
                continue;
            }
            let rel_str = rel.to_string_lossy();
            if git_in(&self.root, &["ls-files", "--error-unmatch", &rel_str], None).is_err() {
                candidates.insert(rel);
            }
        }
        let mut added_files = Vec::new();
        for rel in candidates {
            if rel.starts_with(".git") {
                continue;
            }
            let full = self.root.join(&rel);
            let Ok(meta) = fs::symlink_metadata(&full) else {
                continue;
            };
            if !meta.file_type().is_file() || meta.len() > 2 * 1024 * 1024 {
                continue;
            }
            let bytes = fs::read(&full)?;
            added_files.push((rel, bytes));
        }
        let patch = git_in(&self.root, &["diff", "--no-color", "HEAD"], None)?;
        Ok((added_files, patch))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn original(&self) -> &Snapshot {
        &self.original
    }

    /// Also keeps builds of changed code out of a build folder that the user shares between
    /// projects.
    pub fn env(&self) -> Vec<(String, String)> {
        let build_dir = self.build_dir.to_string_lossy().into_owned();
        vec![("CARGO_TARGET_DIR".to_string(), build_dir)]
    }

    pub fn record_run(&self, command: &str, output: &Value) {
        let run = json!({"command": command, "exit_code": output["exit_code"]});
        self.runs
            .lock()
            .unwrap_or_else(|v| v.into_inner())
            .push(run);
    }

    /// For the reviewer, who would otherwise only have what the tester says.
    pub(in crate::infra::harness) fn evidence(&self, max_chars: usize) -> Result<(Value, String)> {
        let now = Snapshot::take(&self.root)?;
        let diff = self.original.diff(&now)?.join("\n");
        let runs = self.runs.lock().unwrap_or_else(|v| v.into_inner()).clone();
        Ok((runs.into(), truncate_tool_output_with(diff, max_chars)))
    }
}

/// Disposable snapshot copy of one exact Git commit used by the sequential async oracle worker.
/// Uses its own `oracle-{id}` slot and `oracle-build-{id}` target directory so it never contends
/// with `PenTest`'s `work-{id}` copy or the project's live `target/` directory.
pub(in crate::infra::harness) struct OracleCopy {
    root: PathBuf,
    build_dir: PathBuf,
    lock: Option<File>,
}

impl OracleCopy {
    /// Exports the tree of `commit` into a reusable slot (preserving unchanged `mtime`s) or falls
    /// back to an ephemeral folder if the slot lock is held by another PenPen process.
    pub(in crate::infra::harness) fn export_commit(project: &Path, commit: &str) -> Result<Self> {
        let base = tester_dir();
        fs::create_dir_all(&base)
            .with_context(|| format!("Unable to create `{}`", base.display()))?;
        let id = sha256(&project.to_string_lossy())[..12].to_string();
        let (root, lock) = acquire_named_dir(&base, "oracle", "oracle-copy", &id)?;
        let reusable = lock.is_some();
        let build_dir = base.join(if reusable {
            format!("oracle-build-{id}")
        } else {
            format!("oracle-build-{}", new_uuid_v4())
        });
        let filled =
            sync_from_tree(project, commit, &root, reusable).and_then(|()| init_oracle_git(&root));
        if let Err(err) = filled {
            if !reusable {
                let _ = fs::remove_dir_all(&root);
            }
            return Err(err);
        }
        Ok(Self {
            root,
            build_dir,
            lock,
        })
    }

    pub(in crate::infra::harness) fn root(&self) -> &Path {
        &self.root
    }

    pub(in crate::infra::harness) fn env(&self) -> Vec<(String, String)> {
        let build_dir = self.build_dir.to_string_lossy().into_owned();
        vec![("CARGO_TARGET_DIR".to_string(), build_dir)]
    }
}

impl Drop for OracleCopy {
    fn drop(&mut self) {
        if self.lock.is_none() {
            let _ = fs::remove_dir_all(&self.root);
            let _ = fs::remove_dir_all(&self.build_dir);
        }
    }
}

/// The first folder that no tester uses. All slots share the warm `build-{id}` directory because
/// `PenTest` compile checks and oracle runs are serialized under `TESTER_BUILD_LOCK`.
fn acquire_work_dir(base: &Path, id: &str) -> Result<(PathBuf, Option<File>, PathBuf)> {
    let build_dir = base.join(format!("build-{id}"));
    for slot in 1..=MAX_REUSED_COPIES {
        let slot_id = match slot {
            1 => id.to_string(),
            _ => format!("{id}-{slot}"),
        };
        if let (root, Some(lock)) = acquire_named_dir(base, "work", "copy", &slot_id)? {
            return Ok((root, Some(lock), build_dir));
        }
    }
    let root = base.join(format!("copy-{}", new_uuid_v4()));
    Ok((root, None, build_dir))
}

fn acquire_named_dir(
    base: &Path,
    slot_prefix: &str,
    fallback_prefix: &str,
    id: &str,
) -> Result<(PathBuf, Option<File>)> {
    let lock_path = base.join(format!("{slot_prefix}-{id}.lock"));
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("Unable to open `{}`", lock_path.display()))?;
    match lock.try_lock() {
        Ok(()) => Ok((base.join(format!("{slot_prefix}-{id}")), Some(lock))),
        Err(TryLockError::WouldBlock) => Ok((
            base.join(format!("{fallback_prefix}-{}", new_uuid_v4())),
            None,
        )),
        Err(TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("Unable to lock `{}`", lock_path.display()))
        }
    }
}

fn init_oracle_git(root: &Path) -> Result<()> {
    let git_dir = root.join(".git");
    if git_dir.exists() {
        let _ = fs::remove_dir_all(&git_dir);
    }
    git_in(root, &["init", "-q", "-b", "main"], None)?;
    git_in(root, &["config", "user.email", "oracle@penpen.local"], None)?;
    git_in(root, &["config", "user.name", "PenPen"], None)?;
    git_in(root, &["add", "-A"], None)?;
    git_in(
        root,
        &["commit", "-q", "--allow-empty", "-m", "snapshot"],
        None,
    )?;
    Ok(())
}

fn sync_from_tree(project: &Path, tree: &str, root: &Path, reusable: bool) -> Result<()> {
    if reusable {
        fs::create_dir_all(root)?;
        let parent = root
            .parent()
            .context("Snapshot copy has no parent folder")?;
        let stage = parent.join(format!("stage-{}", new_uuid_v4()));
        fs::create_dir(&stage)?;
        let synced = export_tree(project, tree, &stage).and_then(|()| sync_dir(&stage, root));
        let _ = fs::remove_dir_all(&stage);
        synced
    } else {
        fs::create_dir(root)?;
        export_tree(project, tree, root)
    }
}

fn export_tree(project: &Path, tree: &str, dest: &Path) -> Result<()> {
    // Not `git archive`: its `export-ignore` often leaves the tests out.
    let index = temp_file("-tester-index-", "");
    // Git adds names with `/`, which the `\\?\` paths of Windows do not take.
    let prefix = format!("--prefix={}/", real_path(dest)?.display());
    let exported = git_in(project, &["read-tree", tree], Some(&index))
        .and_then(|_| git_in(project, &["checkout-index", "-a", &prefix], Some(&index)));
    let _ = fs::remove_file(&index);
    exported.map(|_| ())
}

/// Syncs `src` into `dst` in place, handling case-only renames, deleting stale entries, and
/// leaving unchanged files untouched so Cargo keeps their `mtime`.
fn sync_dir(src: &Path, dst: &Path) -> Result<()> {
    let mut src_names: Vec<OsString> = Vec::new();
    for entry in fs::read_dir(src)? {
        src_names.push(entry?.file_name());
    }
    let src_set: HashSet<&OsString> = src_names.iter().collect();
    let mut dst_names: HashSet<OsString> = HashSet::new();
    for entry in fs::read_dir(dst)? {
        dst_names.insert(entry?.file_name());
    }
    reconcile_case_renames(dst, &src_names, &src_set, &mut dst_names)?;
    let mut keep = HashSet::new();
    for name in &src_names {
        sync_entry(&src.join(name), &dst.join(name))?;
        keep.insert(name.clone());
    }
    for entry in fs::read_dir(dst)? {
        let entry = entry?;
        if !keep.contains(&entry.file_name()) {
            remove_entry(&entry.path())?;
        }
    }
    Ok(())
}

/// Renames unmatched destination entries whose ASCII casing differs from a new source entry so
/// case-only renames preserve `mtime` and are not deleted by the stale-entry pass.
fn reconcile_case_renames(
    dst: &Path,
    src_names: &[OsString],
    src_set: &HashSet<&OsString>,
    dst_names: &mut HashSet<OsString>,
) -> Result<()> {
    let unmatched_dst: Vec<OsString> = dst_names
        .iter()
        .filter(|name| !src_set.contains(*name))
        .cloned()
        .collect();
    let mut claimed: HashSet<OsString> = HashSet::new();
    for src_name in src_names {
        if dst_names.contains(src_name) {
            continue;
        }
        let Some(old_name) = unmatched_dst.iter().find(|old| {
            !claimed.contains(*old)
                && old
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&src_name.to_string_lossy())
        }) else {
            continue;
        };
        fs::rename(dst.join(old_name), dst.join(src_name))?;
        dst_names.remove(old_name);
        dst_names.insert(src_name.clone());
        claimed.insert(old_name.clone());
    }
    Ok(())
}

fn sync_entry(src: &Path, dst: &Path) -> Result<()> {
    let src_meta = fs::symlink_metadata(src)?;
    if src_meta.file_type().is_dir() {
        if let Ok(dst_meta) = fs::symlink_metadata(dst)
            && !dst_meta.file_type().is_dir()
        {
            remove_entry(dst)?;
        }
        fs::create_dir_all(dst)?;
        return sync_dir(src, dst);
    }
    if src_meta.file_type().is_symlink() {
        if same_symlink(src, dst) {
            return Ok(());
        }
        if dst.symlink_metadata().is_ok() {
            remove_entry(dst)?;
        }
        return fs::rename(src, dst).map_err(Into::into);
    }
    if files_match(src, dst, &src_meta) {
        return Ok(());
    }
    if dst.symlink_metadata().is_ok() {
        remove_entry(dst)?;
    }
    fs::rename(src, dst).map_err(Into::into)
}

fn same_symlink(src: &Path, dst: &Path) -> bool {
    let Ok(dst_meta) = fs::symlink_metadata(dst) else {
        return false;
    };
    if !dst_meta.file_type().is_symlink() {
        return false;
    }
    fs::read_link(src).ok() == fs::read_link(dst).ok()
}

fn files_match(src: &Path, dst: &Path, src_meta: &fs::Metadata) -> bool {
    let Ok(dst_meta) = fs::symlink_metadata(dst) else {
        return false;
    };
    if !dst_meta.file_type().is_file() || dst_meta.len() != src_meta.len() {
        return false;
    }
    if !same_mode(src_meta, &dst_meta) {
        return false;
    }
    let (Ok(mut a), Ok(mut b)) = (File::open(src), File::open(dst)) else {
        return false;
    };
    let (mut buf_a, mut buf_b) = ([0u8; 8192], [0u8; 8192]);
    loop {
        let (Ok(na), Ok(nb)) = (a.read(&mut buf_a), b.read(&mut buf_b)) else {
            return false;
        };
        if na != nb || buf_a[..na] != buf_b[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

#[cfg(unix)]
fn same_mode(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    a.permissions().mode() == b.permissions().mode()
}

#[cfg(not(unix))]
fn same_mode(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.permissions().readonly() == b.permissions().readonly()
}

fn remove_entry(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn collect_entries(root: &Path, rel: &Path, out: &mut HashMap<PathBuf, EntryStamp>) -> Result<()> {
    let dir = if rel.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let child_rel = rel.join(entry.file_name());
        let child_path = entry.path();
        let stamp = EntryStamp::from_path(&child_path)?;
        let is_dir = matches!(stamp, EntryStamp::Dir);
        out.insert(child_rel.clone(), stamp);
        if is_dir {
            collect_entries(root, &child_rel, out)?;
        }
    }
    Ok(())
}

/// Removes every file/directory added or modified since creation (including `.git` and nested
/// repositories) without trusting Git configuration inside the tester copy.
fn cleanup_reusable(root: &Path, expected: &HashMap<PathBuf, EntryStamp>) -> Result<()> {
    cleanup_dir(root, Path::new(""), expected)
}

fn cleanup_dir(root: &Path, rel: &Path, expected: &HashMap<PathBuf, EntryStamp>) -> Result<()> {
    let dir = if rel.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let child_rel = rel.join(entry.file_name());
        let child_path = entry.path();
        let Some(orig_stamp) = expected.get(&child_rel) else {
            remove_entry(&child_path)?;
            continue;
        };
        let now_stamp = EntryStamp::from_path(&child_path)?;
        if now_stamp != *orig_stamp {
            remove_entry(&child_path)?;
            continue;
        }
        if matches!(now_stamp, EntryStamp::Dir) {
            cleanup_dir(root, &child_rel, expected)?;
        }
    }
    Ok(())
}

impl Drop for TesterCopy {
    fn drop(&mut self) {
        let result = if self.lock.is_some() {
            cleanup_reusable(&self.root, &self.original_entries)
                .or_else(|_| fs::remove_dir_all(&self.root).map_err(anyhow::Error::from))
        } else {
            fs::remove_dir_all(&self.root).map_err(anyhow::Error::from)
        };
        if let Err(err) = result {
            let root = self.root.display();
            say!(
                Warning,
                "The copy of the tester is still in `{root}`: {err}"
            );
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::TesterCopy;
    use crate::infra::tools::snapshot::git_in;

    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    fn make_project(tag: &str) -> PathBuf {
        let project =
            std::env::temp_dir().join(format!("penpen-copy-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&project);
        fs::create_dir_all(project.join("tests")).unwrap();
        let git = |args: &[&str]| git_in(&project, args, None).unwrap();
        git(&["init", "-q", "-b", "main"]);
        for (file, text) in [
            (".gitignore", "secret.env\n"),
            (".gitattributes", "tests export-ignore\n"),
            ("tests/kept.txt", "a test\n"),
            ("secret.env", "KEY=x\n"),
            ("notes.txt", "committed\n"),
        ] {
            fs::write(project.join(file), text).unwrap();
        }
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ]);
        git(&["remote", "add", "origin", "https://example.invalid/x"]);
        fs::write(project.join("notes.txt"), "not committed\n").unwrap();
        project
    }

    fn remove_work_artifacts(root: &std::path::Path) {
        let _ = fs::remove_dir_all(root);
        let lock = root.with_extension("lock");
        let _ = fs::remove_file(lock);
    }

    #[test]
    fn the_copy_has_the_branch_as_it_is_and_nothing_of_the_repository() {
        let project = make_project("isolated");
        let status = git_in(&project, &["status", "--porcelain"], None).unwrap();

        let copy = TesterCopy::create(&project).unwrap();
        let root = copy.root().to_path_buf();
        let read = |file: &str| fs::read_to_string(root.join(file)).ok();
        assert_eq!(read("notes.txt").as_deref(), Some("not committed\n"));
        assert_eq!(read("tests/kept.txt").as_deref(), Some("a test\n"));
        assert_eq!(read("secret.env"), None);
        assert_eq!(git_in(&root, &["remote"], None).unwrap(), "");
        assert_eq!(git_in(&root, &["status", "--porcelain"], None).unwrap(), "");
        assert_eq!(
            git_in(&project, &["worktree", "list"], None)
                .unwrap()
                .lines()
                .count(),
            1
        );
        assert_eq!(
            git_in(&project, &["status", "--porcelain"], None).unwrap(),
            status
        );

        fs::write(root.join("tests/added_by_tester.txt"), "temp\n").unwrap();
        drop(copy);
        assert!(!root.join("tests/added_by_tester.txt").exists());
        assert!(!root.join(".git").exists());

        remove_work_artifacts(&root);
        fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn reusable_work_dir_preserves_path_and_unchanged_mtime_and_syncs_changes() {
        let project = make_project("reuse");
        fs::write(project.join("stale.txt"), "gone soon\n").unwrap();
        let first = TesterCopy::create(&project).unwrap();
        let root = first.root().to_path_buf();
        assert!(root.join("stale.txt").exists());
        let kept = root.join("tests/kept.txt");
        let before_mtime: SystemTime = fs::metadata(&kept).unwrap().modified().unwrap();
        fs::write(root.join("tests/temp.txt"), "discard me\n").unwrap();
        drop(first);

        assert!(!root.join("tests/temp.txt").exists());
        assert!(!root.join(".git").exists());

        std::thread::sleep(Duration::from_millis(20));
        fs::write(project.join("notes.txt"), "updated\n").unwrap();
        fs::remove_file(project.join("stale.txt")).unwrap();

        let second = TesterCopy::create(&project).unwrap();
        assert_eq!(second.root(), root.as_path());
        assert_eq!(
            fs::metadata(second.root().join("tests/kept.txt"))
                .unwrap()
                .modified()
                .unwrap(),
            before_mtime
        );
        assert_eq!(
            fs::read_to_string(second.root().join("notes.txt")).unwrap(),
            "updated\n"
        );
        assert!(!second.root().join("stale.txt").exists());
        drop(second);

        remove_work_artifacts(&root);
        fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn each_concurrent_copy_has_its_own_folder_and_build() {
        let project = make_project("concurrent");
        let mut copies: Vec<TesterCopy> = (0..=super::MAX_REUSED_COPIES)
            .map(|_| TesterCopy::create(&project).unwrap())
            .collect();
        // One too many: it is thrown away with its folder.
        let last = copies.pop().unwrap();
        let last_root = last.root().to_path_buf();
        drop(last);
        assert!(!last_root.exists());

        let mut builds: Vec<_> = copies.iter().map(|v| v.env()[0].1.clone()).collect();
        builds.dedup();
        assert_eq!(
            builds.len(),
            1,
            "all slots share one warm build dir: {builds:?}"
        );
        // The next tester takes the first that is free, and the same warm build dir.
        let second = (copies[1].root().to_path_buf(), copies[1].env());
        drop(copies.remove(1));
        let next = TesterCopy::create(&project).unwrap();
        assert_eq!((next.root().to_path_buf(), next.env()), second);
        copies.push(next);

        let roots: Vec<_> = copies.iter().map(|v| v.root().to_path_buf()).collect();
        drop(copies);
        for root in roots {
            remove_work_artifacts(&root);
        }
        fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn cleanup_ignores_tampered_git_config_and_removes_commits_and_nested_repos() {
        let project = make_project("tamper");
        let victim = std::env::temp_dir().join(format!("penpen-victim-{}", std::process::id()));
        let _ = fs::remove_dir_all(&victim);
        fs::create_dir_all(&victim).unwrap();
        let sentinel = victim.join("keep_me.txt");
        fs::write(&sentinel, "do not delete\n").unwrap();

        let copy = TesterCopy::create(&project).unwrap();
        let root = copy.root().to_path_buf();
        git_in(
            &root,
            &["config", "core.worktree", victim.to_str().unwrap()],
            None,
        )
        .unwrap();
        // Committed test + committed edit + untracked nested git repository.
        fs::write(root.join("tests/committed.txt"), "new\n").unwrap();
        fs::write(root.join("notes.txt"), "mutated\n").unwrap();
        git_in(&root, &["add", "-A"], None).unwrap();
        git_in(
            &root,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "tester commit",
            ],
            None,
        )
        .unwrap();
        let nested = root.join("tests/fixture");
        fs::create_dir_all(&nested).unwrap();
        git_in(&nested, &["init", "-q"], None).unwrap();
        drop(copy);

        assert!(sentinel.exists(), "Drop must never touch another worktree");
        assert!(!root.join(".git").exists());
        assert!(!root.join("tests/committed.txt").exists());
        assert!(
            !root.join("notes.txt").exists(),
            "modified file must be dropped and resynced"
        );
        assert!(!nested.exists(), "nested git repository must be removed");

        // Next run restores the original branch file cleanly.
        let next = TesterCopy::create(&project).unwrap();
        assert_eq!(
            fs::read_to_string(next.root().join("notes.txt")).unwrap(),
            "not committed\n"
        );
        drop(next);

        remove_work_artifacts(&root);
        fs::remove_dir_all(victim).unwrap();
        fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn case_only_rename_preserves_entry_and_mtime() {
        let project = make_project("case-rename");
        fs::write(project.join("alpha.txt"), "same content\n").unwrap();
        let first = TesterCopy::create(&project).unwrap();
        let root = first.root().to_path_buf();
        let mtime = fs::metadata(root.join("alpha.txt"))
            .unwrap()
            .modified()
            .unwrap();
        drop(first);

        std::thread::sleep(Duration::from_millis(20));
        fs::rename(project.join("alpha.txt"), project.join("Alpha.txt")).unwrap();
        let second = TesterCopy::create(&project).unwrap();
        assert!(second.root().join("Alpha.txt").exists());
        assert_eq!(
            fs::metadata(second.root().join("Alpha.txt"))
                .unwrap()
                .modified()
                .unwrap(),
            mtime
        );
        drop(second);

        remove_work_artifacts(&root);
        fs::remove_dir_all(project).unwrap();
    }
}
