//! Persistent temporary test-suite overlay authored by `PenTest` while Build runs.
//!
//! Files live outside the project repository (`tester_dir()/suite-<project-id>/`) until the
//! feature is merged or discarded, so `PenTest` can author tests in parallel with Build without
//! touching the live tree, and `final_review` can compile, run, and refine the whole suite in
//! one grouped pass across review rounds.
use crate::base::sha256;
use crate::infra::storage::paths::tester_dir;
use crate::infra::tools::snapshot::git_in;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const MANIFEST_FILE: &str = "manifest.json";
const FILES_DIR: &str = "files";
const PATCHES_DIR: &str = "patches";
const REVIEW_EXTRA_KEY: &str = "review-extra";

static SUITE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(in crate::infra::harness) struct SuiteEntry {
    pub deliverable: String,
    pub commit: String,
    pub objectives: Vec<String>,
    /// Repository-relative paths stored under `files/<deliverable>/<rel>`.
    #[serde(default)]
    pub added_files: Vec<String>,
    /// Maps repository-relative file path -> patch filename under `patches/<deliverable>/`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub file_patches: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

/// Exact overlay state placed into a reviewer's `TesterCopy` before it runs, used to merge
/// only the changes that reviewer actually made without clobbering concurrent reviewers.
#[derive(Debug, Clone, Default)]
pub(in crate::infra::harness) struct SuiteBaseline {
    pub files: BTreeMap<String, Vec<u8>>,
    pub patches: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub(in crate::infra::harness) struct SuiteApplyReport {
    pub applied_files: Vec<String>,
    pub applied_patches: Vec<String>,
    pub conflicts: Vec<String>,
    pub entries: Vec<SuiteEntry>,
}

impl SuiteApplyReport {
    pub(in crate::infra::harness) fn is_empty(&self) -> bool {
        self.entries.is_empty()
            && self.applied_files.is_empty()
            && self.applied_patches.is_empty()
            && self.conflicts.is_empty()
    }

    /// Compact summary appended to `PenTest`'s kickoff during final branch review.
    pub(in crate::infra::harness) fn describe(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let mut lines = vec!["Pre-authored temporary tests already placed in your copy:".into()];
        for entry in &self.entries {
            let objs = if entry.objectives.is_empty() {
                "none".to_string()
            } else {
                entry.objectives.join(", ")
            };
            let mut artifacts = entry.added_files.clone();
            for repo_path in entry.file_patches.keys() {
                artifacts.push(format!("patch {repo_path}"));
            }
            let what = if artifacts.is_empty() {
                "no test file saved".to_string()
            } else {
                artifacts.join(", ")
            };
            lines.push(format!("- {} ({objs}): {what}", entry.deliverable));
        }
        if !self.conflicts.is_empty() {
            lines.push(String::new());
            lines.push("Apply conflicts to resolve before running:".into());
            for conflict in &self.conflicts {
                lines.push(format!("- {conflict}"));
            }
        }
        lines.push(
            "Adapt any pre-authored test broken by later changes, add tests for missing objectives, and run the whole suite together."
                .into(),
        );
        lines.join("\n")
    }
}

pub(in crate::infra::harness) fn suite_dir(project: &Path) -> PathBuf {
    let id = sha256(&project.to_string_lossy())[..12].to_string();
    tester_dir().join(format!("suite-{id}"))
}

fn validate_rel_path(path: &Path) -> Result<String> {
    if path.is_absolute() {
        bail!("suite path must be relative: `{}`", path.display());
    }
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s == ".git" {
                    bail!("suite path cannot enter `.git`: `{}`", path.display());
                }
                parts.push(s.into_owned());
            }
            Component::CurDir => {}
            _ => bail!("suite path escapes overlay: `{}`", path.display()),
        }
    }
    if parts.is_empty() {
        bail!("suite path cannot be empty");
    }
    Ok(parts.join("/"))
}

fn validate_key(key: &str) -> Result<String> {
    let trimmed = key.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        bail!("invalid suite entry key `{key}`");
    }
    Ok(trimmed.to_string())
}

fn entry_file_path(root: &Path, key: &str, rel: &str) -> PathBuf {
    root.join(FILES_DIR).join(key).join(rel)
}

fn entry_patch_path(root: &Path, key: &str, name: &str) -> PathBuf {
    root.join(PATCHES_DIR).join(key).join(name)
}

fn patch_filename(repo_path: &str) -> String {
    format!("{}.patch", &sha256(repo_path)[..16])
}

/// Splits a `git diff` output into per-file unified patches keyed by destination repo path.
pub(in crate::infra::harness) fn split_patch_by_file(patch: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut current_path: Option<String> = None;
    let mut current_buf = String::new();

    let flush =
        |out: &mut BTreeMap<String, String>, path: &mut Option<String>, buf: &mut String| {
            if let Some(p) = path.take()
                && !buf.trim().is_empty()
            {
                out.insert(p, std::mem::take(buf));
            } else {
                buf.clear();
            }
        };

    for line in patch.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut out, &mut current_path, &mut current_buf);
            let mut parts = rest.split_whitespace();
            let _a = parts.next();
            let b = parts.next().unwrap_or_default();
            let rel = b.strip_prefix("b/").unwrap_or(b).to_string();
            if !rel.is_empty() {
                current_path = Some(rel);
                current_buf.push_str(line);
            }
        } else if current_path.is_some() {
            current_buf.push_str(line);
        }
    }
    flush(&mut out, &mut current_path, &mut current_buf);
    out
}

fn load_manifest_unlocked(root: &Path) -> Result<Vec<SuiteEntry>> {
    let path = root.join(MANIFEST_FILE);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("Unable to read `{}`", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("Unable to parse `{}`", path.display()))
}

fn save_manifest_unlocked(root: &Path, entries: &[SuiteEntry]) -> Result<()> {
    fs::create_dir_all(root).with_context(|| format!("Unable to create `{}`", root.display()))?;
    let path = root.join(MANIFEST_FILE);
    let tmp = root.join(format!("{MANIFEST_FILE}.tmp"));
    let json = serde_json::to_string_pretty(entries)?;
    fs::write(&tmp, json).with_context(|| format!("Unable to write `{}`", tmp.display()))?;
    fs::rename(&tmp, &path).with_context(|| format!("Unable to replace `{}`", path.display()))
}

fn write_contained(base: &Path, key: &str, rel: &str, bytes: &[u8]) -> Result<()> {
    let root = base.join(key);
    let dest = root.join(rel);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Unable to create `{}`", parent.display()))?;
        let canonical_root = root
            .canonicalize()
            .with_context(|| format!("Unable to canonicalize `{}`", root.display()))?;
        let canonical_parent = parent
            .canonicalize()
            .with_context(|| format!("Unable to canonicalize `{}`", parent.display()))?;
        if !canonical_parent.starts_with(&canonical_root) {
            bail!("overlay destination escapes entry directory: `{rel}`");
        }
    }
    let tmp = dest.with_extension("penpen-tmp");
    fs::write(&tmp, bytes).with_context(|| format!("Unable to write `{}`", tmp.display()))?;
    fs::rename(&tmp, &dest).with_context(|| format!("Unable to replace `{}`", dest.display()))
}

fn remove_obsolete_artifacts(root: &Path, old: &SuiteEntry, new: Option<&SuiteEntry>) {
    let keep_files: BTreeSet<&str> = new
        .map(|e| e.added_files.iter().map(String::as_str).collect())
        .unwrap_or_default();
    for rel in &old.added_files {
        if !keep_files.contains(rel.as_str()) {
            let _ = fs::remove_file(entry_file_path(root, &old.deliverable, rel));
        }
    }
    let keep_patches: BTreeSet<&str> = new
        .map(|e| e.file_patches.values().map(String::as_str).collect())
        .unwrap_or_default();
    for name in old.file_patches.values() {
        if !keep_patches.contains(name.as_str()) {
            let _ = fs::remove_file(entry_patch_path(root, &old.deliverable, name));
        }
    }
}

/// Saves or replaces one deliverable's authored tests in the persistent temporary suite.
/// Validates every path and writes new artifacts before updating the manifest atomically,
/// removing obsolete artifacts from the previous entry only after commit succeeds.
pub(in crate::infra::harness) fn save_entry(
    project: &Path,
    deliverable: &str,
    commit: &str,
    objectives: &[String],
    added_files: Vec<(PathBuf, Vec<u8>)>,
    patch: &str,
    notes: &str,
) -> Result<SuiteEntry> {
    let key = validate_key(deliverable)?;
    let mut validated_files = BTreeMap::new();
    for (rel, bytes) in added_files {
        let normalized = validate_rel_path(&rel)?;
        validated_files.insert(normalized, bytes);
    }
    let mut validated_patches = BTreeMap::new();
    for (repo_path, hunk) in split_patch_by_file(patch) {
        let normalized = validate_rel_path(Path::new(&repo_path))?;
        validated_patches.insert(normalized, hunk);
    }

    let _guard = SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = suite_dir(project);
    let mut entries = load_manifest_unlocked(&root)?;

    let files_base = root.join(FILES_DIR);
    for (rel, bytes) in &validated_files {
        write_contained(&files_base, &key, rel, bytes)?;
    }

    let patches_base = root.join(PATCHES_DIR);
    let mut file_patches = BTreeMap::new();
    for (repo_path, hunk) in &validated_patches {
        let name = patch_filename(repo_path);
        write_contained(&patches_base, &key, &name, hunk.as_bytes())?;
        file_patches.insert(repo_path.clone(), name);
    }

    let entry = SuiteEntry {
        deliverable: key.clone(),
        commit: commit.to_string(),
        objectives: objectives.to_vec(),
        added_files: validated_files.into_keys().collect(),
        file_patches,
        notes: notes.chars().take(1_200).collect(),
    };
    let old = entries
        .iter()
        .position(|e| e.deliverable == key)
        .map(|pos| entries.remove(pos));
    entries.push(entry.clone());
    save_manifest_unlocked(&root, &entries)?;
    if let Some(old_entry) = old {
        remove_obsolete_artifacts(&root, &old_entry, Some(&entry));
    }
    Ok(entry)
}

fn ensure_extra_entry(entries: &mut Vec<SuiteEntry>) -> usize {
    if let Some(pos) = entries
        .iter()
        .position(|e| e.deliverable == REVIEW_EXTRA_KEY)
    {
        pos
    } else {
        entries.push(SuiteEntry {
            deliverable: REVIEW_EXTRA_KEY.into(),
            ..Default::default()
        });
        entries.len() - 1
    }
}

/// Persists only the changes this reviewer made relative to `baseline`:
/// - modified/new standalone files are written to their owning entry (or `review-extra`),
/// - deleted standalone files are removed from the overlay,
/// - modified/new/reverted per-file patches are updated or removed cleanly.
///
/// Untouched files are left alone so concurrent reviewers do not overwrite each other.
pub(in crate::infra::harness) fn save_review_updates(
    project: &Path,
    baseline: &SuiteBaseline,
    current_files: Vec<(PathBuf, Vec<u8>)>,
    current_patch: &str,
) -> Result<()> {
    let mut cur_files = BTreeMap::new();
    for (rel, bytes) in current_files {
        cur_files.insert(validate_rel_path(&rel)?, bytes);
    }
    let mut cur_patches = BTreeMap::new();
    for (repo_path, hunk) in split_patch_by_file(current_patch) {
        cur_patches.insert(validate_rel_path(Path::new(&repo_path))?, hunk);
    }

    let changed_files: Vec<(String, Option<Vec<u8>>)> = cur_files
        .iter()
        .filter(|(k, v)| baseline.files.get(*k) != Some(*v))
        .map(|(k, v)| (k.clone(), Some(v.clone())))
        .chain(
            baseline
                .files
                .keys()
                .filter(|k| !cur_files.contains_key(*k))
                .map(|k| (k.clone(), None)),
        )
        .collect();
    let changed_patches: Vec<(String, Option<String>)> = cur_patches
        .iter()
        .filter(|(k, v)| baseline.patches.get(*k) != Some(*v))
        .map(|(k, v)| (k.clone(), Some(v.clone())))
        .chain(
            baseline
                .patches
                .keys()
                .filter(|k| !cur_patches.contains_key(*k))
                .map(|k| (k.clone(), None)),
        )
        .collect();

    if changed_files.is_empty() && changed_patches.is_empty() {
        return Ok(());
    }

    let _guard = SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = suite_dir(project);
    let mut entries = load_manifest_unlocked(&root)?;
    let files_base = root.join(FILES_DIR);
    let patches_base = root.join(PATCHES_DIR);
    let mut obsolete_paths = Vec::new();

    for (rel, maybe_bytes) in changed_files {
        let owner_idx = entries
            .iter()
            .position(|e| e.added_files.iter().any(|f| f == &rel));
        match maybe_bytes {
            Some(bytes) => {
                let idx = owner_idx.unwrap_or_else(|| ensure_extra_entry(&mut entries));
                let key = entries[idx].deliverable.clone();
                write_contained(&files_base, &key, &rel, &bytes)?;
                if !entries[idx].added_files.iter().any(|f| f == &rel) {
                    entries[idx].added_files.push(rel);
                    entries[idx].added_files.sort();
                }
            }
            None => {
                if let Some(idx) = owner_idx {
                    let key = entries[idx].deliverable.clone();
                    entries[idx].added_files.retain(|f| f != &rel);
                    obsolete_paths.push(entry_file_path(&root, &key, &rel));
                }
            }
        }
    }

    for (repo_path, maybe_hunk) in changed_patches {
        let owner_idx = entries
            .iter()
            .position(|e| e.file_patches.contains_key(&repo_path));
        match maybe_hunk {
            Some(hunk) => {
                let idx = owner_idx.unwrap_or_else(|| ensure_extra_entry(&mut entries));
                let key = entries[idx].deliverable.clone();
                let name = patch_filename(&repo_path);
                write_contained(&patches_base, &key, &name, hunk.as_bytes())?;
                entries[idx].file_patches.insert(repo_path, name);
            }
            None => {
                if let Some(idx) = owner_idx
                    && let Some(name) = entries[idx].file_patches.remove(&repo_path)
                {
                    let key = &entries[idx].deliverable;
                    obsolete_paths.push(entry_patch_path(&root, key, &name));
                }
            }
        }
    }

    save_manifest_unlocked(&root, &entries)?;
    for path in obsolete_paths {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

pub(in crate::infra::harness) fn load_entries(project: &Path) -> Result<Vec<SuiteEntry>> {
    let _guard = SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_manifest_unlocked(&suite_dir(project))
}

pub(in crate::infra::harness) fn describe_suite(project: &Path) -> Result<Option<String>> {
    let entries = load_entries(project)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let mut lines = vec![
        "Background `PenTest` already authored temporary test files while Build ran (not yet compiled or executed):".into(),
    ];
    for entry in entries {
        let objs = if entry.objectives.is_empty() {
            "none".to_string()
        } else {
            entry.objectives.join(", ")
        };
        let mut files = entry.added_files;
        for repo_path in entry.file_patches.keys() {
            files.push(format!("patch {repo_path}"));
        }
        let what = if files.is_empty() {
            "no test file saved (see notes)".to_string()
        } else {
            files.join(", ")
        };
        lines.push(format!("- {} ({objs}): {what}", entry.deliverable));
    }
    lines.push(
        "They are all pre-loaded into `ask_pentest`'s copy automatically: make one single `ask_pentest` call covering all objectives to verify so they compile and run together once."
            .into(),
    );
    Ok(Some(lines.join("\n")))
}

/// Applies all saved temporary test files and per-file patches onto `copy_root`. Call AFTER
/// taking `TesterCopy`'s baseline snapshot so pre-authored files stay editable while branch
/// lines stay immutable.
pub(in crate::infra::harness) fn apply_to_copy(
    project: &Path,
    copy_root: &Path,
) -> Result<(SuiteApplyReport, SuiteBaseline)> {
    let _guard = SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = suite_dir(project);
    let entries = load_manifest_unlocked(&root)?;
    let mut report = SuiteApplyReport {
        entries: entries.clone(),
        ..Default::default()
    };
    let mut baseline = SuiteBaseline::default();
    let mut copied = BTreeSet::new();
    for entry in &entries {
        for rel in &entry.added_files {
            if !copied.insert(rel.clone()) {
                report.conflicts.push(format!(
                    "{rel} (from {}): path already provided by an earlier suite entry",
                    entry.deliverable
                ));
                continue;
            }
            let src = entry_file_path(&root, &entry.deliverable, rel);
            let dest = copy_root.join(rel);
            if dest.exists() {
                report.conflicts.push(format!(
                    "{rel} (from {}): path already exists on the branch",
                    entry.deliverable
                ));
                continue;
            }
            let Ok(bytes) = fs::read(&src) else {
                report.conflicts.push(format!(
                    "{rel} (from {}): missing from suite overlay",
                    entry.deliverable
                ));
                continue;
            };
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&dest, &bytes)?;
            baseline.files.insert(rel.clone(), bytes);
            report.applied_files.push(rel.clone());
        }
        for (repo_path, patch_name) in &entry.file_patches {
            let patch_path = entry_patch_path(&root, &entry.deliverable, patch_name);
            let Ok(patch_text) = fs::read_to_string(&patch_path) else {
                report.conflicts.push(format!(
                    "patch {repo_path} (from {}): missing from suite overlay",
                    entry.deliverable
                ));
                continue;
            };
            let patch_arg = patch_path.to_string_lossy().into_owned();
            // Check before applying so a multi-hunk conflict leaves the copy untouched.
            if let Err(err) = git_in(
                copy_root,
                &["apply", "--check", "--whitespace=nowarn", &patch_arg],
                None,
            ) {
                report.conflicts.push(format!(
                    "patch {repo_path} (from {}): failed to apply ({err})",
                    entry.deliverable
                ));
                continue;
            }
            match git_in(
                copy_root,
                &["apply", "--whitespace=nowarn", &patch_arg],
                None,
            ) {
                Ok(_) => {
                    baseline.patches.insert(repo_path.clone(), patch_text);
                    report.applied_patches.push(repo_path.clone());
                }
                Err(err) => report.conflicts.push(format!(
                    "patch {repo_path} (from {}): failed to apply ({err})",
                    entry.deliverable
                )),
            }
        }
    }
    Ok((report, baseline))
}

/// Removes the persistent temporary test suite for `project`.
pub(in crate::infra::harness) fn clear_suite(project: &Path) -> Result<()> {
    let _guard = SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = suite_dir(project);
    if root.exists() {
        fs::remove_dir_all(&root)
            .with_context(|| format!("Unable to remove temporary suite `{}`", root.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::new_uuid_v4;

    #[test]
    fn suite_saves_applies_merges_concurrent_updates_and_clears() {
        let root = std::env::temp_dir().join(format!("penpen-suite-test-{}", new_uuid_v4()));
        let project = root.join("project");
        let copy1 = root.join("copy1");
        let copy2 = root.join("copy2");
        fs::create_dir_all(&project).unwrap();
        for copy in [&copy1, &copy2] {
            fs::create_dir_all(copy).unwrap();
            git_in(copy, &["init", "-q"], None).unwrap();
        }

        clear_suite(&project).unwrap();
        save_entry(
            &project,
            "D-1",
            "abc123",
            &["OBJ-1".into()],
            vec![(
                PathBuf::from("tests/review_d1.rs"),
                b"#[test] fn a1() {}\n".to_vec(),
            )],
            "",
            "d1",
        )
        .unwrap();
        save_entry(
            &project,
            "D-2",
            "def456",
            &["OBJ-2".into()],
            vec![(
                PathBuf::from("tests/review_d2.rs"),
                b"#[test] fn b1() {}\n".to_vec(),
            )],
            "",
            "d2",
        )
        .unwrap();

        let summary = describe_suite(&project).unwrap().unwrap();
        assert!(
            summary.contains("D-1 (OBJ-1): tests/review_d1.rs"),
            "{summary}"
        );

        // Invalid replacement leaves D-1's existing artifact intact.
        assert!(
            save_entry(
                &project,
                "D-1",
                "abc124",
                &["OBJ-1".into()],
                vec![(PathBuf::from("../escape.rs"), b"bad".to_vec())],
                "",
                "",
            )
            .is_err()
        );

        let (report1, base1) = apply_to_copy(&project, &copy1).unwrap();
        let (_report2, base2) = apply_to_copy(&project, &copy2).unwrap();
        assert_eq!(report1.applied_files.len(), 2);
        assert!(report1.conflicts.is_empty());

        // Reviewer 1 updates D-1; reviewer 2 started earlier and updates D-2 only.
        let f = |p: &str, s: &str| (PathBuf::from(p), s.as_bytes().to_vec());
        let r1 = vec![
            f("tests/review_d1.rs", "#[test] fn a2() {}\n"),
            f("tests/review_d2.rs", "#[test] fn b1() {}\n"),
        ];
        let r2 = vec![
            f("tests/review_d1.rs", "#[test] fn a1() {}\n"),
            f("tests/review_d2.rs", "#[test] fn b2() {}\n"),
        ];
        save_review_updates(&project, &base1, r1, "").unwrap();
        save_review_updates(&project, &base2, r2, "").unwrap();

        let copy3 = root.join("copy3");
        fs::create_dir_all(&copy3).unwrap();
        let _ = apply_to_copy(&project, &copy3).unwrap();
        assert_eq!(
            fs::read_to_string(copy3.join("tests/review_d1.rs")).unwrap(),
            "#[test] fn a2() {}\n"
        );
        assert_eq!(
            fs::read_to_string(copy3.join("tests/review_d2.rs")).unwrap(),
            "#[test] fn b2() {}\n"
        );

        clear_suite(&project).unwrap();
        assert!(load_entries(&project).unwrap().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn suite_reports_branch_conflict_without_overwriting() {
        let root = std::env::temp_dir().join(format!("penpen-suite-conflict-{}", new_uuid_v4()));
        let project = root.join("project");
        let copy = root.join("copy");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(copy.join("tests")).unwrap();
        fs::write(copy.join("tests/review_d1.rs"), "branch owns this").unwrap();

        clear_suite(&project).unwrap();
        save_entry(
            &project,
            "D-1",
            "abc123",
            &["OBJ-1".into()],
            vec![(
                PathBuf::from("tests/review_d1.rs"),
                b"#[test] fn a1() {}\n".to_vec(),
            )],
            "",
            "",
        )
        .unwrap();
        let (report, _) = apply_to_copy(&project, &copy).unwrap();
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(
            fs::read_to_string(copy.join("tests/review_d1.rs")).unwrap(),
            "branch owns this"
        );
        clear_suite(&project).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn split_patch_by_file_separates_entries() {
        let diff = "diff --git a/src/a.rs b/src/a.rs\n@@ -1 +1,2 @@\n+line a\n\
                    diff --git a/src/b.rs b/src/b.rs\n@@ -1 +1,2 @@\n+line b\n";
        let map = split_patch_by_file(diff);
        assert_eq!(map.len(), 2);
        assert!(map["src/a.rs"].contains("line a"));
        assert!(map["src/b.rs"].contains("line b"));
    }
}
