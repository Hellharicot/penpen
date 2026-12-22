//! The outline of a task: where the code has to change, and what it affects. `_outliner`
//! writes it just before the task starts, as the previous ones have changed the code.
use crate::config::settings::Settings;
use crate::harness::board::attempts;
use crate::harness::board::backlog::{BacklogTask, build_task_context, mark_task_done, read_task};
use crate::harness::board::lock;
use crate::harness::board::run::save_outline;
use crate::harness::sandbox::oracle::run_success_command;
use crate::utils::{AbortSignal, git, git_in_folder};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

const OUTLINE_CACHE_FILE: &str = "outline_cache.yaml";
const MAX_FILE_NOTE_CHARS: usize = 800;
const MAX_CACHED_FILES: usize = 6;
const MAX_CACHED_NOTES_CHARS: usize = 3000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OutlineCache {
    #[serde(default)]
    files: BTreeMap<String, CachedFileNote>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CachedFileNote {
    blob: String,
    task_id: String,
    note: String,
}

/// Agents are asked to keep `.gitignore` up to date, and tools write the others.
const ALWAYS_IN_SCOPE: [&str; 12] = [
    ".gitignore",
    "Cargo.lock",
    "Gemfile.lock",
    "bun.lock",
    "composer.lock",
    "flake.lock",
    "go.sum",
    "package-lock.json",
    "pnpm-lock.yaml",
    "poetry.lock",
    "uv.lock",
    "yarn.lock",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outline {
    /// What the task may change or create, from the project root.
    pub files: Vec<String>,
    pub body: String,
    /// The code already does what the task asks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub already_done: bool,
    /// The code it describes.
    #[serde(default)]
    pub commit: String,
}

/// Whether the task can start with the outline it has.
pub fn is_outlined(task: &BacklogTask) -> bool {
    let is_current = |v: &Outline| v.commit == head_commit();
    attempts::scope_gap(&task.id).is_none() && task.run.outline.as_ref().is_some_and(is_current)
}

/// What `_outliner` is asked. `changed` are the files that the build changed after the
/// deliverable of the task was planned.
pub fn describe_request(task: &BacklogTask, changed: &[String]) -> String {
    let mut task = task.clone();
    let gap = attempts::scope_gap(&task.id);
    if gap.is_none() {
        // It describes code that has changed since.
        task.run.outline = None;
    }
    let mut request = format!(
        "Trace the scope of this task in the current code, and record it with `write_outline`.\n\n{}",
        build_task_context(&task)
    );
    if !changed.is_empty() {
        request += &format!(
            "\n## Changed since the plan\n\nThe build changed these files after this task was \
             planned, so the task may describe code as it was:\n\n- {}\n\nInspect the current \
             state of these files first (use diffs selectively only if you need to see what \
             changed since the plan), trace the scope in the code as it is now, and say in the \
             outline what no longer matches the task.\n",
            changed.join("\n- ")
        );
    }
    if let Some(gap) = gap {
        request += &format!(
            "\n## What the outline misses\n\n{gap}\n\nCheck it in the code, where some changes of \
             the task may already be, then write the whole outline again. List all the files of \
             the task, also those already changed: any other change will have to be undone. If \
             the task does not need what is asked, say so in the outline.\n"
        );
    }
    request
}

/// Same as [`describe_request`], plus fresh per-file notes from `outline_cache.yaml` for
/// files referenced by the task whose git blob hash has not changed since they were outlined.
pub fn describe_request_with_cache(
    dir: &Path,
    project: &Path,
    task: &BacklogTask,
    changed: &[String],
) -> String {
    let mut request = describe_request(task, changed);
    let cached = describe_cached_notes(dir, project, task);
    if !cached.is_empty() {
        request += &cached;
    }
    request
}

fn file_blob_hash(project: &Path, rel_path: &str) -> Option<String> {
    if !project.join(rel_path).is_file() {
        return None;
    }
    match git_in_folder(project, &["hash-object", "--", rel_path]) {
        Ok((true, hash)) => {
            let trimmed = hash.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        _ => None,
    }
}

fn load_outline_cache(dir: &Path) -> OutlineCache {
    let path = dir.join(OUTLINE_CACHE_FILE);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return OutlineCache::default();
    };
    serde_yaml_ng::from_str(&text).unwrap_or_default()
}

fn contains_path_exact(line: &str, file: &str) -> bool {
    let mut start = 0;
    while let Some(offset) = line[start..].find(file) {
        let idx = start + offset;
        let end = idx + file.len();
        let before_ok = line[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '/' && c != '.');
        let after_ok = line[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '/' && c != '.');
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

fn extract_file_note(file: &str, body: &str) -> Option<String> {
    let mut seen = BTreeSet::new();
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && contains_path_exact(line, file) && seen.insert(*line))
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(lines.join("\n").chars().take(MAX_FILE_NOTE_CHARS).collect())
}

fn update_outline_cache(dir: &Path, project: &Path, task_id: &str, files: &[String], body: &str) {
    let _guard = lock::hold(&lock::RUN);
    let mut cache = load_outline_cache(dir);
    let mut changed = false;
    for file in files {
        let Some(blob) = file_blob_hash(project, file) else {
            continue;
        };
        let Some(note) = extract_file_note(file, body) else {
            continue;
        };
        let entry = CachedFileNote {
            blob,
            task_id: task_id.to_string(),
            note,
        };
        if cache.files.get(file) != Some(&entry) {
            cache.files.insert(file.clone(), entry);
            changed = true;
        }
    }
    if changed
        && let Ok(yaml) = serde_yaml_ng::to_string(&cache)
        && let Some(parent) = dir.join(OUTLINE_CACHE_FILE).parent()
    {
        let _ = std::fs::create_dir_all(parent);
        let _ = lock::write_whole(&dir.join(OUTLINE_CACHE_FILE), &yaml);
    }
}

fn describe_cached_notes(dir: &Path, project: &Path, task: &BacklogTask) -> String {
    let cache = load_outline_cache(dir);
    if cache.files.is_empty() {
        return String::new();
    }
    let mut candidates = BTreeSet::new();
    if let Some(outline) = &task.run.outline {
        for file in &outline.files {
            if cache.files.contains_key(file) {
                candidates.insert(file.as_str());
            }
        }
    }
    let haystack = format!(
        "{}\n{}\n{}\n{}",
        task.title, task.description, task.notes, task.oracle
    );
    for file in cache.files.keys() {
        if haystack.contains(file.as_str()) {
            candidates.insert(file.as_str());
        }
    }
    let mut section = String::new();
    let mut count = 0usize;
    for file in candidates {
        if count >= MAX_CACHED_FILES || section.chars().count() >= MAX_CACHED_NOTES_CHARS {
            break;
        }
        let Some(entry) = cache.files.get(file) else {
            continue;
        };
        if file_blob_hash(project, file).as_deref() != Some(entry.blob.as_str()) {
            continue;
        }
        let block = format!("### `{file}` (from {})\n{}\n\n", entry.task_id, entry.note);
        if section.chars().count() + block.chars().count() > MAX_CACHED_NOTES_CHARS && count > 0 {
            break;
        }
        section.push_str(&block);
        count += 1;
    }
    if section.is_empty() {
        return String::new();
    }
    format!(
        "\n## Cached file notes (unchanged since last outline)\n\n\
         These files have not changed since an earlier task outlined them. Reuse these facts \
         and only inspect what else this task needs:\n\n{section}"
    )
}

pub fn eval_write_outline(dir: &Path, project: &Path, arguments: &Value) -> Result<Value> {
    let text = |key: &str| arguments[key].as_str().unwrap_or_default().trim();
    let (task_id, body) = (text("task_id"), text("body"));
    if body.is_empty() {
        bail!("`write_outline` requires a non-empty `body`");
    }
    let status = read_task(dir, task_id)?.status();
    if status.is_closed() {
        bail!("{task_id} is already {}", status.as_str());
    }
    let mut files = BTreeSet::new();
    for (key, must_exist) in [("files", true), ("new_files", false)] {
        for file in arguments[key].as_array().into_iter().flatten() {
            let file = file.as_str().unwrap_or_default();
            let name = relative_name(file)?;
            if must_exist && !project.join(&name).is_file() && !is_committed(&name) {
                bail!("`{file}` is not an existing file. Files to create go in `new_files`");
            }
            files.insert(name);
        }
    }
    let already_done = arguments["already_done"].as_bool().unwrap_or_default();
    if files.is_empty() && !already_done {
        bail!(
            "`write_outline` requires the files to change in `files`, or in `new_files`. If the \
             code already does all that the task asks, set `already_done`"
        );
    }
    if already_done && !files.is_empty() {
        bail!("With `already_done`, there is no file to change: leave `files` empty");
    }
    let cached_files: Vec<String> = files.into_iter().collect();
    let outline = Outline {
        files: cached_files.clone(),
        body: body.to_string(),
        already_done,
        commit: head_commit(),
    };
    save_outline(dir, task_id, outline)?;
    if !already_done {
        update_outline_cache(dir, project, task_id, &cached_files, body);
    }
    attempts::close_scope_gap(task_id);
    Ok(json!({"task_id": task_id, "status": "written"}))
}

/// As Git names it, so that both can be compared.
fn relative_name(file: &str) -> Result<String> {
    let mut parts = vec![];
    for part in Path::new(file.trim()).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(v) => parts.push(v.to_string_lossy()),
            _ => bail!("`{file}` must be a path inside the project, from its root"),
        }
    }
    if parts.is_empty() {
        bail!("A file has an empty name");
    }
    Ok(parts.join("/"))
}

/// The developer may have deleted it, when the outline is written again.
fn is_committed(name: &str) -> bool {
    let kind = git(&["cat-file", "-t", &format!("HEAD:./{name}")]);
    matches!(kind, Ok((true, kind, _)) if kind.trim() == "blob")
}

pub fn is_always_in_scope(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or_default();
    ALWAYS_IN_SCOPE.contains(&name)
}

pub fn head_commit() -> String {
    match git(&["rev-parse", "-q", "--verify", "HEAD"]) {
        Ok((true, commit, _)) => commit.trim().to_string(),
        _ => String::new(),
    }
}

/// The files changed from `from` to `to`, such as since a deliverable was planned. Empty
/// when either is unknown.
pub fn changed_between(from: &str, to: &str) -> Vec<String> {
    if from.is_empty() || to.is_empty() || from == to {
        return vec![];
    }
    match git(&["diff", "--name-only", &format!("{from}..{to}")]) {
        Ok((true, files, _)) => files.lines().map(str::to_string).collect(),
        _ => vec![],
    }
}

/// The files that the task changed and its outline does not list.
pub fn changes_outside(task: &BacklogTask) -> Result<Vec<String>> {
    let Some(outline) = task.run.outline.as_ref().filter(|v| !v.commit.is_empty()) else {
        return Ok(vec![]);
    };
    let changed = [
        // Since the outline, in case the developer commits.
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--relative",
            "-z",
            &outline.commit,
        ][..],
        &["ls-files", "--others", "--exclude-standard", "-z"],
    ];
    let mut outside = BTreeSet::new();
    for args in changed {
        let (ok, files, stderr) = git(args)?;
        if !ok {
            bail!("`git {}` failed: {}", args[0], stderr.trim());
        }
        let is_outside = |v: &&str| {
            !v.is_empty() && !is_always_in_scope(v) && !outline.files.iter().any(|file| file == v)
        };
        outside.extend(files.split('\0').filter(is_outside).map(str::to_string));
    }
    Ok(outside.into_iter().collect())
}

/// Why the task cannot be done yet, if it changed files that its outline does not list.
pub fn check_scope(task: &BacklogTask) -> Result<Option<Value>> {
    let outside = changes_outside(task)?;
    Ok((!outside.is_empty()).then(|| {
        json!({
            "error": format!(
                "{} is not done: these files are changed but not in its outline: {}. Either:\n\
                 - undo them with `run_write`: `git checkout -- <those files>`, then report `done` again;\n\
                 - or report `blocked` with `missing_scope` naming exactly those files, so _outliner adds them to the outline.",
                task.id,
                outside.join(", ")
            ),
            "outside_outline": outside,
        })
    }))
}

/// Closes a task that its outline says is already done, if its success command agrees.
/// Otherwise returns `None`, and the task needs an agent: `_outliner` again if the command
/// fails, as the outline has then a gap.
pub async fn close_if_already_done(
    settings: &Settings,
    dir: &Path,
    task: &BacklogTask,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<String>> {
    let is_claimed = task.run.outline.as_ref().is_some_and(|v| v.already_done);
    // What an earlier attempt left must be reported by the one who wrote it.
    if !is_claimed || !changes_outside(task)?.is_empty() {
        return Ok(None);
    }
    let project = std::env::current_dir()?;
    // Without a command to run, nothing confirms it.
    let result = {
        let _worktree = crate::harness::board::lock::WORKTREE.lock().await;
        run_success_command(settings, &project, task, abort_signal).await?
    };
    let Some(result) = result else {
        return Ok(None);
    };
    let command = task.success_command();
    if result["exit_code"] != 0 {
        let gap = format!(
            "It says that the task is already done, but its success command `{command}` fails:\n\n{}",
            result["output"].as_str().unwrap_or_default().trim()
        );
        attempts::report_scope_gap(&task.id, &gap);
        return Ok(None);
    }
    mark_task_done(dir, &task.id)?;
    attempts::forget_task(&task.id);
    Ok(Some(format!(
        "{} was already done: there is nothing to change, and `{command}` passes.",
        task.id
    )))
}

/// Closes a `validation_only` task without calling `_outliner` or `_dev` when the worktree is
/// clean, `HEAD` is unchanged, and its success command passes without modifying the repository.
/// If the command fails or mutates the repository, records the failure so `_outliner` (or `_dev`
/// when `outline_gaps` is exhausted) sees the exact reason.
pub async fn close_if_validation_only(
    settings: &Settings,
    dir: &Path,
    project: &Path,
    task: &BacklogTask,
    abort_signal: Option<AbortSignal>,
) -> Result<Option<String>> {
    if !task.validation_only
        || attempts::scope_gap(&task.id).is_some()
        || task.success_command().is_empty()
    {
        return Ok(None);
    }
    let command = task.success_command();
    let record_problem = |gap: String| {
        if !attempts::report_scope_gap(&task.id, &gap) {
            attempts::record_failure(&task.id, &gap);
        }
    };
    let (result, after_clean, head_unchanged) = {
        let _worktree = crate::harness::board::lock::WORKTREE.lock().await;
        match git_in_folder(project, &["status", "--porcelain"]) {
            Ok((true, status)) if status.trim().is_empty() => {}
            _ => return Ok(None),
        }
        let head_before = match git_in_folder(project, &["rev-parse", "HEAD"]) {
            Ok((true, head)) => head.trim().to_string(),
            _ => return Ok(None),
        };
        let Some(result) = run_success_command(settings, project, task, abort_signal).await? else {
            return Ok(None);
        };
        let after_clean = matches!(
            git_in_folder(project, &["status", "--porcelain"]),
            Ok((true, status)) if status.trim().is_empty()
        );
        let head_unchanged = matches!(
            git_in_folder(project, &["rev-parse", "HEAD"]),
            Ok((true, head)) if head.trim() == head_before
        );
        (result, after_clean, head_unchanged)
    };
    if result["exit_code"] != 0 {
        let gap = format!(
            "This task is validation-only, and its success command `{command}` fails:\n\n{}",
            result["output"].as_str().unwrap_or_default().trim()
        );
        record_problem(gap);
        return Ok(None);
    }
    if !after_clean || !head_unchanged {
        let gap = format!(
            "This task is validation-only, but its success command `{command}` modified the worktree or HEAD while running."
        );
        record_problem(gap);
        return Ok(None);
    }
    mark_task_done(dir, &task.id)?;
    attempts::forget_task(&task.id);
    Ok(Some(format!(
        "{} is validation-only: `{command}` passes without calling _outliner or _dev.",
        task.id
    )))
}

#[cfg(test)]
mod tests {
    use super::{
        changes_outside, describe_request, describe_request_with_cache, eval_write_outline,
        is_outlined,
    };
    use crate::harness::CWD_TEST_LOCK;
    use crate::harness::board::attempts;
    use crate::harness::board::backlog::{BacklogTask, build_task_context, read_task, save_tasks};
    use crate::utils::git;

    use serde_json::json;

    use std::path::PathBuf;
    use std::{env, fs};

    struct Project {
        base: PathBuf,
        previous: PathBuf,
    }

    impl Project {
        /// `task_id` is unique to the test, as gaps belong to the whole process.
        fn new(task_id: &str) -> Self {
            let name = format!("penpen-outline-{task_id}-{}", std::process::id());
            let base = env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&base);
            fs::create_dir_all(base.join("repo/src")).unwrap();
            let previous = env::current_dir().unwrap();
            env::set_current_dir(base.join("repo")).unwrap();
            let project = Self { base, previous };
            fs::write("src/a.rs", "a").unwrap();
            fs::write("src/b.rs", "b").unwrap();
            git(&["init"]).unwrap();
            git(&["config", "user.email", "test@example.com"]).unwrap();
            git(&["config", "user.name", "Test"]).unwrap();
            project.commit();
            let task = json!({"id": task_id, "title": "t"});
            save_tasks(&project.base, &[serde_json::from_value(task).unwrap()]).unwrap();
            project
        }

        fn commit(&self) {
            git(&["add", "-A"]).unwrap();
            assert!(git(&["commit", "-m", "x"]).unwrap().0);
        }

        fn write(&self, arguments: serde_json::Value) -> anyhow::Result<serde_json::Value> {
            eval_write_outline(&self.base, &self.base.join("repo"), &arguments)
        }

        fn task(&self, id: &str) -> BacklogTask {
            read_task(&self.base, id).unwrap()
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = env::set_current_dir(&self.previous);
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn an_outline_lasts_until_the_code_or_the_scope_changes() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9101";
        let project = Project::new(id);
        assert!(!is_outlined(&project.task(id)));
        let outline = json!({"task_id": id, "files": ["./src/a.rs"], "body": "change `a`"});
        project.write(outline.clone()).unwrap();
        let task = project.task(id);
        assert!(is_outlined(&task));
        assert!(build_task_context(&task).contains("change `a`"));

        attempts::report_scope_gap(id, "src/b.rs too");
        assert!(!is_outlined(&task));
        let request = describe_request(&task, &[]);
        assert!(request.contains("src/b.rs too") && request.contains("change `a`"));
        project.write(outline).unwrap();
        assert!(is_outlined(&project.task(id)));

        fs::write("src/b.rs", "other task").unwrap();
        project.commit();
        assert!(!is_outlined(&project.task(id)));
        assert!(!describe_request(&project.task(id), &[]).contains("change `a`"));
        let changed = ["src/cart.rs".to_string()];
        let request = describe_request(&project.task(id), &changed);
        assert!(request.contains("Changed since the plan") && request.contains("src/cart.rs"));
        attempts::forget_task(id);
    }

    #[test]
    fn outline_cache_reuses_unchanged_files_and_invalidates_changed_ones() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9104";
        let id2 = "T-9105";
        let project = Project::new(id);
        let t1 = serde_json::from_value(json!({"id": id, "title": "t"})).unwrap();
        let t2 = serde_json::from_value(json!({
            "id": id2,
            "title": "Follow-up in src/a.rs and src/b.rs",
        }))
        .unwrap();
        save_tasks(&project.base, &[t1, t2]).unwrap();

        project
            .write(json!({
                "task_id": id,
                "files": ["src/a.rs", "src/b.rs"],
                "body": "- src/a.rs:1-1 fn alpha()\n- src/b.rs:1-1 fn beta()\n",
            }))
            .unwrap();

        let repo = project.base.join("repo");
        let task2 = project.task(id2);
        let req = describe_request_with_cache(&project.base, &repo, &task2, &[]);
        assert!(req.contains("Cached file notes"), "req: {req}");
        assert!(req.contains("fn alpha()"), "req: {req}");
        assert!(req.contains("fn beta()"), "req: {req}");

        // Modifying src/b.rs invalidates only src/b.rs; src/a.rs stays cached.
        fs::write("src/b.rs", "b modified").unwrap();
        let req_after = describe_request_with_cache(&project.base, &repo, &task2, &[]);
        assert!(req_after.contains("fn alpha()"), "req: {req_after}");
        assert!(!req_after.contains("fn beta()"), "req: {req_after}");

        // A file listed in `files` but absent from `body` must not inherit another file's note.
        let id3 = "T-9106";
        let t1 = serde_json::from_value(json!({"id": id, "title": "t"})).unwrap();
        let t2 = serde_json::from_value(json!({
            "id": id2,
            "title": "Follow-up in src/a.rs and src/b.rs",
        }))
        .unwrap();
        let t3 = serde_json::from_value(json!({
            "id": id3,
            "title": "Check src/b.rs only",
        }))
        .unwrap();
        save_tasks(&project.base, &[t1, t2, t3]).unwrap();
        fs::write("src/b.rs", "b fresh").unwrap();
        project.commit();
        let _ = fs::remove_file(project.base.join("outline_cache.yaml"));
        project
            .write(json!({
                "task_id": id3,
                "files": ["src/a.rs", "src/b.rs"],
                "body": "- src/a.rs:1-1 fn alpha_only()\n",
            }))
            .unwrap();
        let req_unmentioned =
            describe_request_with_cache(&project.base, &repo, &project.task(id2), &[]);
        assert!(
            req_unmentioned.contains("fn alpha_only()"),
            "req: {req_unmentioned}"
        );
        assert!(
            !req_unmentioned.contains("### `src/b.rs`"),
            "unmentioned src/b.rs must not be cached: {req_unmentioned}"
        );
        attempts::forget_task(id);
        attempts::forget_task(id2);
        attempts::forget_task(id3);
    }

    #[test]
    fn an_outline_lists_real_files_of_the_project() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9102";
        let project = Project::new(id);
        for (files, new_files, expected) in [
            (json!(["src/typo.rs"]), json!([]), "not an existing file"),
            (json!(["src"]), json!([]), "not an existing file"),
            (json!(["../backlog.yaml"]), json!([]), "inside the project"),
            (json!([]), json!(["/etc/new"]), "inside the project"),
            (json!([]), json!([]), "requires the files"),
            (json!(["src/a.rs"]), json!([]), "no file to change"),
        ] {
            let arguments = json!({
                "task_id": id, "files": files, "new_files": new_files, "body": "x",
                "already_done": expected == "no file to change",
            });
            let error = project.write(arguments).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
        assert!(project.task(id).run.outline.is_none());
        // One that the developer deleted is still part of the task.
        fs::remove_file("src/b.rs").unwrap();
        let arguments = json!({"task_id": id, "files": ["src/b.rs"], "body": "x"});
        project.write(arguments).unwrap();
        assert!(changes_outside(&project.task(id)).unwrap().is_empty());
    }

    #[test]
    fn changes_outside_the_outline_are_found() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let id = "T-9103";
        let project = Project::new(id);
        assert!(changes_outside(&project.task(id)).unwrap().is_empty());
        project
            .write(json!({
                "task_id": id, "files": ["src/a.rs"], "new_files": ["src/new.rs"], "body": "x",
            }))
            .unwrap();
        for file in ["src/a.rs", "src/new.rs", ".gitignore", "Cargo.lock"] {
            fs::write(file, "changed").unwrap();
        }
        assert!(changes_outside(&project.task(id)).unwrap().is_empty());
        fs::write("src/b.rs", "changed").unwrap();
        // Committing does not hide it.
        project.commit();
        fs::write("src/other.rs", "new").unwrap();
        let outside = changes_outside(&project.task(id)).unwrap();
        assert_eq!(outside, ["src/b.rs", "src/other.rs"]);
    }

    #[test]
    fn validation_only_closes_when_clean_and_oracle_passes_else_reports_gap() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let settings = super::Settings::default();
        settings.harness.write().test_commands = vec!["true".into(), "false".into()];

        let id = "T-9104";
        let project = Project::new(id);
        let repo = project.base.join("repo");

        // Regular task is never bypassed.
        let regular = project.task(id);
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &regular,
                None,
            ))
            .unwrap();
        assert!(out.is_none());

        // Validation-only with failing oracle records a scope gap and falls through to outliner.
        let mut failing = regular.clone();
        failing.plan.validation_only = true;
        failing.plan.oracle = "false".into();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &failing,
                None,
            ))
            .unwrap();
        assert!(out.is_none());
        let gap = attempts::scope_gap(id).unwrap();
        assert!(
            gap.contains("validation-only") && gap.contains("false"),
            "{gap}"
        );

        // Clear gap, dirty tree -> bypassed check skips closing.
        attempts::forget_task(id);
        fs::write(repo.join("src/a.rs"), "dirty").unwrap();
        let mut passing = failing;
        passing.plan.oracle = "true".into();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &passing,
                None,
            ))
            .unwrap();
        assert!(out.is_none());
        assert_ne!(
            project.task(id).status(),
            crate::harness::board::run::TaskStatus::Done
        );

        // Clean tree + passing oracle -> closes immediately without outline.
        fs::write(repo.join("src/a.rs"), "a").unwrap();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &passing,
                None,
            ))
            .unwrap()
            .unwrap();
        assert!(out.contains(id) && out.contains("validation-only"), "{out}");
        assert_eq!(
            project.task(id).status(),
            crate::harness::board::run::TaskStatus::Done
        );
        attempts::forget_task(id);
    }

    #[test]
    fn validation_only_rejects_mutating_oracle_and_records_failure_when_gap_budget_exhausted() {
        let _lock = CWD_TEST_LOCK.lock().unwrap_or_else(|v| v.into_inner());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let settings = super::Settings::default();
        settings.harness.write().test_commands = vec!["git".into(), "false".into(), "sh".into()];

        let id = "T-9105";
        let project = Project::new(id);
        let repo = project.base.join("repo");

        // Oracle exits 0 but mutates a tracked file -> must NOT close the task.
        let mut mutating = project.task(id);
        mutating.plan.validation_only = true;
        mutating.plan.oracle = "sh -c 'echo dirty > src/a.rs'".into();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &mutating,
                None,
            ))
            .unwrap();
        assert!(out.is_none());
        assert_ne!(
            project.task(id).status(),
            crate::harness::board::run::TaskStatus::Done
        );
        let gap = attempts::scope_gap(id).unwrap();
        assert!(gap.contains("modified the worktree"), "{gap}");

        // Restore tree and exhaust gap budget so report_scope_gap returns false.
        attempts::forget_task(id);
        fs::write(repo.join("src/a.rs"), "a").unwrap();
        let prev_limits = attempts::limits();
        let mut tight = prev_limits;
        tight.outline_gaps = 1;
        attempts::use_limits(&tight);
        assert!(attempts::report_scope_gap(id, "prior gap"));
        attempts::close_scope_gap(id);

        let mut failing = project.task(id);
        failing.plan.validation_only = true;
        failing.plan.oracle = "false".into();
        let out = rt
            .block_on(super::close_if_validation_only(
                &settings,
                &project.base,
                &repo,
                &failing,
                None,
            ))
            .unwrap();
        attempts::use_limits(&prev_limits);
        assert!(out.is_none());
        assert!(attempts::scope_gap(id).is_none());
        let failures = attempts::describe_failures(id);
        assert!(
            failures.contains("validation-only") && failures.contains("false"),
            "{failures}"
        );
        attempts::forget_task(id);
    }
}
