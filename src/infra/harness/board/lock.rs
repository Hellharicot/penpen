//! One writer at a time on each file of the blackboard, as the design and the build can run
//! side by side in one process. Each change of a file is read, changed and written under
//! its lock, and written whole, so that a reader never sees half of it.
//!
//! The locks are taken in one order, so that two of them never wait for each other:
//! worktree, then backlog, specs, state, increments, run, inbox, explorations. A function may take a later one while it
//! holds an earlier one, never the other way round. The same thread may take a lock it
//! holds again.
use anyhow::{Context, Result};
use parking_lot::{ReentrantMutex, ReentrantMutexGuard};

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub type Guard = ReentrantMutexGuard<'static, ()>;

pub static BACKLOG: ReentrantMutex<()> = ReentrantMutex::new(());
pub static SPECS: ReentrantMutex<()> = ReentrantMutex::new(());
pub static STATE: ReentrantMutex<()> = ReentrantMutex::new(());
pub static INCREMENTS: ReentrantMutex<()> = ReentrantMutex::new(());
pub static RUN: ReentrantMutex<()> = ReentrantMutex::new(());
pub static INBOX: ReentrantMutex<()> = ReentrantMutex::new(());
pub static EXPLORATIONS: ReentrantMutex<()> = ReentrantMutex::new(());

/// The process has one worktree: checkouts and merges wait for tools reading or writing it,
/// while pure read-only tools may hold the read lock concurrently.
/// Async so a lane can hold it across an awaited tool without blocking its runtime thread.
pub static WORKTREE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// Monotonic write log tracking worktree mutations globally and per normalized relative path.
/// Speculative traces compare their start generation against only the files they snapshotted
/// (plus unattributed global writes such as `run_write` or Git operations), so disjoint edits
/// do not discard unrelated speculative outlines.
#[derive(Default)]
struct WorktreeWrites {
    seq: u64,
    global_seq: u64,
    file_seqs: std::collections::HashMap<String, u64>,
}

static WORKTREE_WRITES: std::sync::LazyLock<parking_lot::Mutex<WorktreeWrites>> =
    std::sync::LazyLock::new(Default::default);

fn normalize_worktree_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    replaced
        .strip_prefix("./")
        .unwrap_or(&replaced)
        .trim_start_matches('/')
        .to_string()
}

pub fn worktree_gen() -> u64 {
    WORKTREE_WRITES.lock().seq
}

/// Records an unattributed worktree write (e.g. `run_write` or Git operations).
pub fn note_worktree_write() {
    let mut state = WORKTREE_WRITES.lock();
    state.seq += 1;
    state.global_seq = state.seq;
}

/// Records writes scoped to the given project-relative paths.
pub fn note_worktree_file_writes<'a>(paths: impl IntoIterator<Item = &'a str>) {
    let mut state = WORKTREE_WRITES.lock();
    state.seq += 1;
    let seq = state.seq;
    for path in paths {
        let key = normalize_worktree_path(path);
        if !key.is_empty() {
            state.file_seqs.insert(key, seq);
        }
    }
}

/// Returns a description of any global write or write to `paths` that occurred after
/// `gen_before`, or `None` if all `paths` remained untouched.
pub fn worktree_conflict_since<'a>(
    gen_before: u64,
    paths: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let state = WORKTREE_WRITES.lock();
    if state.global_seq > gen_before {
        return Some("global".to_string());
    }
    let overlapped: Vec<String> = paths
        .into_iter()
        .filter_map(|path| {
            let key = normalize_worktree_path(path);
            state
                .file_seqs
                .get(&key)
                .is_some_and(|&s| s > gen_before)
                .then_some(key)
        })
        .collect();
    (!overlapped.is_empty()).then(|| overlapped.join(", "))
}

/// Returns whether a global write or a write to any path in `paths` occurred after `gen_before`.
#[cfg(test)]
pub fn worktree_changed_since<'a>(
    gen_before: u64,
    paths: impl IntoIterator<Item = &'a str>,
) -> bool {
    worktree_conflict_since(gen_before, paths).is_some()
}

pub fn hold(lock: &'static ReentrantMutex<()>) -> Guard {
    lock.lock()
}

/// Writes `text` to a file next to `path`, then puts it in its place: a reader sees the
/// file as it was, or as it is now.
pub fn write_whole(path: &Path, text: &str) -> Result<()> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_file_name(format!(".{name}.{}-{count}.tmp", std::process::id()));
    std::fs::write(&temporary, text)
        .with_context(|| format!("Unable to write `{}`", temporary.display()))?;
    std::fs::rename(&temporary, path)
        .with_context(|| format!("Unable to write `{}`", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{RUN, hold, write_whole};

    #[test]
    fn a_file_is_written_whole_and_a_lock_taken_again() {
        let dir = std::env::temp_dir().join(format!("penpen-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("run.yaml");
        write_whole(&path, "one").unwrap();
        write_whole(&path, "two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "two");
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "no file left behind"
        );
        let _first = hold(&RUN);
        let _again = hold(&RUN);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn record_many(dir: &std::path::Path, task: &str) {
        use crate::infra::harness::board::run::record;
        for i in 0..50 {
            record(dir, task, &format!("event {i}")).unwrap();
        }
    }

    #[test]
    fn two_lanes_writing_at_once_lose_nothing() {
        use crate::infra::harness::board::run::load_runs;
        let dir = std::env::temp_dir().join(format!("penpen-lanes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lanes: Vec<_> = ["T-1", "T-2"]
            .into_iter()
            .map(|task| {
                let dir = dir.clone();
                std::thread::spawn(move || record_many(&dir, task))
            })
            .collect();
        for lane in lanes {
            lane.join().unwrap();
        }
        let runs = load_runs(&dir).unwrap();
        assert_eq!(runs["T-1"].history.len(), 50);
        assert_eq!(runs["T-2"].history.len(), 50);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worktree_invalidation_tracks_files_and_global_writes() {
        let start = super::worktree_gen();
        super::note_worktree_file_writes(["./src/disjoint_a.rs"]);
        assert!(!super::worktree_changed_since(start, ["src/other_b.rs"]));
        assert_eq!(
            super::worktree_conflict_since(start, ["src/disjoint_a.rs"]).as_deref(),
            Some("src/disjoint_a.rs")
        );
        assert!(super::worktree_changed_since(start, ["src\\disjoint_a.rs"]));

        let after_file = super::worktree_gen();
        assert!(!super::worktree_changed_since(
            after_file,
            ["src/disjoint_a.rs"]
        ));

        super::note_worktree_write();
        assert_eq!(
            super::worktree_conflict_since(after_file, ["src/untouched.rs"]).as_deref(),
            Some("global")
        );
    }
}
