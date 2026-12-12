//! DEV orchestration harness: bootstrap on entering DEV mode.
//!
//! Contains:
//! - naming utilities (`project_name`, `timestamp`);
//! - the interactive init sequence (confirmation to read the pwd, Git state,
//!   `penpen` branch);
//! - Blackboard initialization (`specs.yaml`, `state.yaml`, default states);
//! - phase commands and `:reload` from an archive.

pub mod activity;
pub mod agents;
pub mod assets;
pub mod backlog;
pub mod blackboard;
pub mod close;
pub mod control;
pub mod delegate;
pub mod dev_state;
pub mod integration;
pub mod oracle;
pub mod phases;
pub mod pilot_session;
pub mod repl;
pub mod routing;
pub mod specs;
pub mod state;
pub mod tools;

use crate::chat::AppContext;
use crate::config::WorkingMode;
use crate::config::paths;
use crate::harness::assets::blackboard_template;
use crate::harness::dev_state::{dev_state, dev_state_mut};
use crate::harness::state::{read_state_file, update_state_typed};
use crate::utils::current_branch;
use crate::utils::git;
use crate::utils::{confirm, select_menu};

use anyhow::{Context, Result, bail};
use std::env;
use std::fs::{create_dir_all, write};
use std::path::{Path, PathBuf};

/// Name of the harness working branch.
pub const PENPEN_BRANCH: &str = "penpen";

/// **Global** mutex shared by every test that changes the process cwd
/// (`std::env::set_current_dir`): `crate::harness::close`,
/// `crate::harness::control`, `crate::harness::integration` and this module.
/// Without this common mutex, a `set_current_dir` in one module can interleave
/// with another one running in parallel and break the Git tests.
#[cfg(test)]
pub static CWD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Transliterates accents, then sanitizes to lowercase ASCII: every
/// non-alphanumeric character becomes `-`, consecutive dashes are merged,
/// leading/trailing dashes are trimmed, and an empty result gives `default`.
/// E.g. `My Project!.git` -> `my-project-git`, `café` -> `cafe`.
pub fn project_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        let lower = c.to_lowercase().to_string();
        for lc in lower.chars() {
            let ch = match lc {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
                'ç' => 'c',
                'è' | 'é' | 'ê' | 'ë' => 'e',
                'ì' | 'í' | 'î' | 'ï' => 'i',
                'ñ' => 'n',
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
                'ù' | 'ú' | 'û' | 'ü' => 'u',
                'ý' | 'ÿ' => 'y',
                other if other.is_ascii_alphanumeric() => other,
                _ => '-',
            };
            if ch == '-' && out.ends_with('-') {
                continue;
            }
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Compact timestamp `YYYY-MM-DDTHH-MM-SS` (valid on every file system).
pub fn timestamp() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H-%M-%S").to_string()
}

/// `project_name` derived from the `basename` of the current directory (`pwd`).
pub fn current_project_name() -> Result<String> {
    let pwd = env::current_dir().context("Unable to read current directory")?;
    let base = pwd.file_name().and_then(|v| v.to_str()).unwrap_or_default();
    Ok(project_name(base))
}

/// Path of the harness directory of the current project.
pub fn project_harness_dir() -> Result<PathBuf> {
    Ok(paths::harness_project_dir(&current_project_name()?))
}

/// Path of the timestamped archive directory: `<harness>/<project>/archive/<timestamp>/`.
pub fn archive_dir(ts: &str) -> Result<PathBuf> {
    Ok(project_harness_dir()?.join("archive").join(ts))
}

// --- Git helpers (run in the current cwd) ---

fn git_ok(args: &[&str]) -> Result<bool> {
    Ok(git(args)?.0)
}

/// `true` if the current cwd is a Git repository.
pub fn is_git_repo() -> bool {
    git_ok(&["rev-parse", "--is-inside-work-tree"]).unwrap_or(false)
}

/// `true` if the working tree is dirty (non-empty `git status --porcelain`).
pub fn is_git_dirty() -> Result<bool> {
    let (ok, stdout, _) = git(&["status", "--porcelain"])?;
    Ok(ok && !stdout.trim().is_empty())
}

/// `true` if the `penpen` branch exists locally.
pub fn penpen_branch_exists() -> Result<bool> {
    git_ok(&["show-ref", "--verify", "--quiet", "refs/heads/penpen"])
}

/// Angular commit type (Conventional Commits) inferred from the nature of the
/// reported work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitType {
    Feat,
    Fix,
    Refactor,
    Test,
    Docs,
    Chore,
}

impl CommitType {
    pub fn as_str(&self) -> &'static str {
        match self {
            CommitType::Feat => "feat",
            CommitType::Fix => "fix",
            CommitType::Refactor => "refactor",
            CommitType::Test => "test",
            CommitType::Docs => "docs",
            CommitType::Chore => "chore",
        }
    }
}

/// Infers the Angular type of a commit from the `report_task` summary
/// (lowercased, keyword search; `feat` by default).
pub fn commit_type_for_summary(summary: &str) -> CommitType {
    let s = summary.to_lowercase();
    let has = |keywords: &[&str]| keywords.iter().any(|k| s.contains(k));
    if has(&["test", "tests", "cargo test", "unit test"]) {
        CommitType::Test
    } else if has(&["fix", "bug", "hotfix", "repair"]) {
        CommitType::Fix
    } else if has(&["refactor", "clean", "rename"]) {
        CommitType::Refactor
    } else if has(&["doc", "readme", "documentation"]) {
        CommitType::Docs
    } else if has(&["chore", "ci", "deps", "dependenc", "config"]) {
        CommitType::Chore
    } else {
        CommitType::Feat
    }
}

/// Cleans a commit subject: whitespace/newlines collapsed to a single space,
/// trimmed, truncated to 72 characters without splitting a word; descriptive
/// fallback if empty.
pub fn sanitize_commit_subject(summary: &str) -> String {
    let collapsed: String = summary
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return "task completed".to_string();
    }
    const MAX: usize = 72;
    if trimmed.len() <= MAX {
        return trimmed.to_string();
    }
    let cut = &trimmed[..MAX];
    match cut.rfind(' ') {
        Some(idx) if idx > 0 => cut[..idx].to_string(),
        _ => cut.to_string(),
    }
}

/// Builds the commit message in the Angular format
/// `type(scope): subject`, e.g. `feat(T-1): add the --x flag`.
pub fn angular_commit_message(commit_type: CommitType, task_id: &str, summary: &str) -> String {
    format!(
        "{}({}): {}",
        commit_type.as_str(),
        task_id,
        sanitize_commit_subject(summary)
    )
}

/// Automatic commit of a Phase 4 task in the Angular format
/// `type(T-x): <subject>` on the current branch; the type is inferred from the
/// summary and the subject is the cleaned summary. Returns `Ok(true)` if a
/// commit was created, `Ok(false)` if the working tree was clean.
pub fn git_commit_task(task_id: &str, summary: &str) -> Result<bool> {
    if !is_git_dirty()? {
        return Ok(false);
    }
    git(&["add", "-A"])?;
    let msg = angular_commit_message(commit_type_for_summary(summary), task_id, summary);
    let (ok, _, stderr) = git(&["commit", "-m", &msg])?;
    if !ok {
        bail!("Automatic commit `{msg}` failed: {stderr}");
    }
    Ok(true)
}

/// Determines `base_branch`: the current branch if it is not `penpen`,
/// otherwise the default branch (`main`, then `master`).
pub fn determine_base_branch() -> Result<String> {
    let current = current_branch()?;
    if !current.is_empty() && current != PENPEN_BRANCH {
        return Ok(current);
    }
    for candidate in ["main", "master"] {
        if git_ok(&[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{candidate}"),
        ])
        .unwrap_or(false)
        {
            return Ok(candidate.to_string());
        }
    }
    bail!("Unable to determine base branch (neither current branch nor main/master)")
}

// --- Interactive init sequence ---

/// Checks Git integrity when the harness starts or resumes:
/// 1. `.git` must exist at the project root (current cwd);
/// 2. if `specs.yaml` exists (resume), the current branch must be the harness
///    working branch `penpen` (`PENPEN_BRANCH`).
///
/// Any anomaly produces an explicit error and stops.
pub fn ensure_git_integrity(harness_dir: &Path) -> Result<()> {
    let current = current_branch()?;
    verify_git_integrity(harness_dir, Path::new(".git"), &current)
}

/// Testable core of [`ensure_git_integrity`]: `git_dir` and `current` are
/// injected so tests need not change the cwd (parallel tests).
fn verify_git_integrity(harness_dir: &Path, git_dir: &Path, current: &str) -> Result<()> {
    if !git_dir.exists() {
        bail!(
            "No `.git` directory at the project root (current cwd): the harness requires a Git repository. Stopping."
        );
    }
    let specs = harness_dir.join("specs.yaml");
    if specs.exists() && current != PENPEN_BRANCH {
        bail!(
            "Current branch `{current}` != expected branch `{PENPEN_BRANCH}` (harness resume, `specs.yaml` present in `{}`): resume refused to avoid any change on the wrong branch.",
            harness_dir.display()
        );
    }
    Ok(())
}

/// Applies the user's choice for an orphan harness session (`.git` missing
/// while `specs.yaml` exists, or repository changed):
/// - `Some(0)`: copies the harness directory to
///   `<harness_dir>/archives/<project>-<timestamp>/`, then removes the
///   project's harness directory;
/// - `Some(1)`: removes the project's harness directory;
/// - `Some(2)` or `None`: no side effect, returns `Ok(None)`.
///
/// Returns `Ok(Some(()))` if the "new project" flow must continue,
/// `Ok(None)` to go back to CHAT without side effects.
fn apply_orphan_session_choice(
    harness_dir: &Path,
    project: &str,
    choice: Option<usize>,
) -> Result<Option<()>> {
    apply_orphan_session_choice_in(
        &paths::harness_dir().join("archives"),
        harness_dir,
        project,
        choice,
    )
}

/// Testable core of [`apply_orphan_session_choice`]: `archives_root` is
/// injected so tests do not touch the real `~/.config`.
fn apply_orphan_session_choice_in(
    archives_root: &Path,
    harness_dir: &Path,
    project: &str,
    choice: Option<usize>,
) -> Result<Option<()>> {
    match choice {
        Some(0) => {
            let dest = archives_root.join(format!("{project}-{}", timestamp()));
            create_dir_all(&dest)
                .with_context(|| format!("Unable to create `{}`", dest.display()))?;
            copy_dir_recursive(harness_dir, &dest)?;
            std::fs::remove_dir_all(harness_dir)
                .with_context(|| format!("Unable to remove `{}`", harness_dir.display()))?;
            println!("✓ Orphan session archived in `{}`.", dest.display());
            Ok(Some(()))
        }
        Some(1) => {
            std::fs::remove_dir_all(harness_dir)
                .with_context(|| format!("Unable to remove `{}`", harness_dir.display()))?;
            println!("✓ Orphan session deleted.");
            Ok(Some(()))
        }
        _ => Ok(None),
    }
}

/// Recursive copy `src` -> `dest` (directories included).
fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<()> {
    create_dir_all(dest).with_context(|| format!("Unable to create `{}`", dest.display()))?;
    for entry in
        std::fs::read_dir(src).with_context(|| format!("Unable to read `{}`", src.display()))?
    {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).with_context(|| {
                format!("Unable to copy `{}` -> `{}`", from.display(), to.display())
            })?;
        }
    }
    Ok(())
}

/// Bootstrap result: success (blackboard initialized) or back to CHAT.
pub enum BootstrapOutcome {
    /// Bootstrap finished, blackboard initialized (new project).
    Initialized,
    /// Existing session resumed (`specs.yaml` already exists): `harness_usage`
    /// must NOT be reset (the running total continues).
    Resumed,
    /// The user refused/cancelled: back to CHAT mode, no side effect.
    BackToChat,
}

/// Composite fingerprint of the exact state left in the current repository:
/// `"{branch}|{HEAD}|{sha256(git status --porcelain)}"`.
/// - branch: `git rev-parse --abbrev-ref HEAD`;
/// - commit: `git rev-parse HEAD`;
/// - working tree: `git status --porcelain` (includes untracked files, and
///   covers "everything deleted except `.git`" -> many ` D` lines), hashed to
///   sha256 hex via `crate::utils::sha256`.
///
/// A commit on the base branch (e.g. merging `penpen` after the pipeline is
/// closed) does not change the fingerprint as long as the `penpen` branch and
/// its working tree are unchanged; any working tree change does invalidate the
/// resume.
fn current_repo_fingerprint(_harness_dir: &Path) -> Result<String> {
    let (ok, branch, _) = git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
    if !ok || branch.trim().is_empty() {
        bail!("Unable to compute repo fingerprint (`git rev-parse --abbrev-ref HEAD`)");
    }
    let (ok, head, _) = git(&["rev-parse", "HEAD"])?;
    if !ok || head.trim().is_empty() {
        bail!("Unable to compute repo fingerprint (`git rev-parse HEAD`)");
    }
    let (ok, status, _) = git(&["status", "--porcelain"])?;
    if !ok {
        bail!("Unable to compute repo fingerprint (`git status --porcelain`)");
    }
    Ok(format!(
        "{}|{}|{}",
        branch.trim(),
        head.trim(),
        crate::utils::sha256(&status)
    ))
}

/// Init sequence on entering DEV mode.
///
/// If `specs.yaml` already exists in the project's harness directory, the
/// session is resumed: returns `Resumed` without reinitializing.
/// Every refusal/cancellation goes back to CHAT mode without side effects.
pub async fn bootstrap_dev() -> Result<BootstrapOutcome> {
    let project = current_project_name()?;
    let harness_dir = paths::harness_project_dir(&project);
    let specs_path = harness_dir.join("specs.yaml");

    // `specs.yaml` already exists: resume, unless the session is orphan.
    if specs_path.exists() {
        if !Path::new(".git").exists() {
            // Orphan session: `.git` is gone, resuming is impossible.
            // Interactive menu instead of a hard stop.
            let options = vec![
                "Archive the orphan session and start from scratch".to_string(),
                "Delete the orphan session and start from scratch".to_string(),
                "Cancel".to_string(),
            ];
            match apply_orphan_session_choice(
                &harness_dir,
                &project,
                select_menu(
                    "The project's `.git` directory is gone: the harness session is orphan. What do you want to do?",
                    options,
                ),
            )? {
                Some(()) => {
                    // "New project" flow: continue below.
                }
                None => {
                    println!("Back to CHAT mode.");
                    return Ok(BootstrapOutcome::BackToChat);
                }
            }
        } else {
            // Repository change detection: if the saved fingerprint differs from
            // the current repository's, the session is orphan.
            let saved = crate::harness::state::repo_fingerprint(&harness_dir);
            let current = current_repo_fingerprint(&harness_dir)?;
            if crate::harness::state::repo_changed(saved.as_deref(), &current) {
                let options = vec![
                    "Archive the orphan session and start from scratch".to_string(),
                    "Delete the orphan session and start from scratch".to_string(),
                    "Cancel".to_string(),
                ];
                match apply_orphan_session_choice(
                    &harness_dir,
                    &project,
                    select_menu(
                        "The Git repository in the current directory no longer matches the harness session's (different fingerprint): the session is orphan. What do you want to do?",
                        options,
                    ),
                )? {
                    Some(()) => {
                        // "New project" flow: continue below.
                    }
                    None => {
                        println!("Back to CHAT mode.");
                        return Ok(BootstrapOutcome::BackToChat);
                    }
                }
            } else {
                // Git integrity is checked before any resume.
                ensure_git_integrity(&harness_dir)?;
                println!(
                    "✓ Resuming the harness for project `{project}` (specs.yaml already exists)."
                );
                return Ok(BootstrapOutcome::Resumed);
            }
        }
    }

    // 1. Y/n confirmation: allow reading the current directory.
    match confirm(
        &format!(
            "Allow reading the current directory `{}`?",
            env::current_dir()?.display()
        ),
        true,
    ) {
        Some(true) => {}
        _ => {
            println!("Back to CHAT mode.");
            return Ok(BootstrapOutcome::BackToChat);
        }
    }

    // 2. Git state check.
    if !is_git_repo() {
        match confirm(
            "The current directory is not a Git repository. Run `git init` + an initial empty commit?",
            true,
        ) {
            Some(true) => {
                git(&["init"])?;
                git(&[
                    "commit",
                    "--allow-empty",
                    "-m",
                    "chore: init PenPen baseline",
                ])?;
            }
            _ => {
                println!("Back to CHAT mode.");
                return Ok(BootstrapOutcome::BackToChat);
            }
        }
    } else if is_git_dirty()? {
        match confirm(
            "The Git repository is dirty. Create a WIP commit `chore: wip before penpen`?",
            true,
        ) {
            Some(true) => {
                git(&["add", "-A"])?;
                git(&["commit", "-m", "chore: wip before penpen"])?;
            }
            _ => {
                println!("Back to CHAT mode.");
                return Ok(BootstrapOutcome::BackToChat);
            }
        }
    }

    // "New project" path: Git integrity is checked AFTER the git
    // init/commit/dirty block, never before. Without an initial repository,
    // `.git` does not exist yet and the check would fail prematurely.
    ensure_git_integrity(&harness_dir)?;

    // 3. `penpen` branch handling.
    let base_branch = determine_base_branch()?;
    if penpen_branch_exists()? {
        let options = vec![
            "Resume on the existing penpen branch".to_string(),
            format!("Delete the penpen branch and start clean from {base_branch}"),
            "Cancel and go back to :chat mode".to_string(),
        ];
        match select_menu("A `penpen` branch already exists:", options) {
            Some(0) => {
                git(&["checkout", PENPEN_BRANCH])?;
            }
            Some(1) => {
                match confirm(
                    &format!(
                        "Delete the `penpen` branch and recreate it from `{base_branch}`?"
                    ),
                    false,
                ) {
                    Some(true) => {
                        git(&["checkout", &base_branch])?;
                        git(&["branch", "-D", PENPEN_BRANCH])?;
                        git(&["checkout", "-b", PENPEN_BRANCH])?;
                    }
                    _ => {
                        println!("Back to CHAT mode.");
                        return Ok(BootstrapOutcome::BackToChat);
                    }
                }
            }
            _ => {
                println!("Back to CHAT mode.");
                return Ok(BootstrapOutcome::BackToChat);
            }
        }
    } else {
        git(&["checkout", "-b", PENPEN_BRANCH])?;
    }

    // 4. Blackboard initialization.
    init_blackboard(&harness_dir, &base_branch)?;
    // Composite fingerprint of the state left behind (branch + HEAD + working
    // tree) to detect any divergence on resume; same function as the
    // comparison.
    let fingerprint = current_repo_fingerprint(&harness_dir)?;
    crate::harness::state::set_repo_fingerprint(&harness_dir, &fingerprint)?;
    println!("✓ Blackboard initialized in `{}`.", harness_dir.display());
    Ok(BootstrapOutcome::Initialized)
}

/// Clears the current role without `guard_empty`: in DEV mode the session is
/// fully in-memory/purged, so `exit_role()` would fail if it contains messages.
/// The role is therefore cleared directly, whether or not a session exists, to
/// guarantee that a role and an agent are never active together.
pub fn clear_role_for_dev(config: &AppContext) {
    let mut cfg = config.conversation.write();
    cfg.role = None;
    if let Some(session) = cfg.session.as_mut() {
        session.clear_role();
    }
}

/// Records the active pilot of the current phase, exposed to the REPL prompt
/// through the `dev_pilot` variable (e.g. `[DEV/%specifier%]`).
pub fn set_dev_pilot(config: &AppContext, pilot: &str) {
    dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
    // On every pilot change, reload the matching agent override
    // (model + temperature + top_p).
    load_pilot_agent_override(config, pilot);
}

/// Loads the active pilot's override `~/.config/penpen/agents/%role%/config.yaml`
/// and stores the resolved `model` / `temperature` / `top_p` in the DEV state
/// (`pilot_model`, `pilot_temperature`, `pilot_top_p`).
/// Without an override (missing file), the fields are reset to `None`.
pub fn load_pilot_agent_override(config: &AppContext, pilot: &str) {
    use crate::chat::AgentConfig;
    let path = crate::config::paths::agent_config_file(pilot);
    let agent_config = if path.exists() {
        AgentConfig::load(&path).ok()
    } else {
        None
    };
    let mut cfg = config.conversation.write();
    dev_state_mut(&mut cfg).pilot_model = agent_config.as_ref().and_then(|c| c.model_id.clone());
    dev_state_mut(&mut cfg).pilot_temperature = agent_config.as_ref().and_then(|c| c.temperature);
    dev_state_mut(&mut cfg).pilot_top_p = agent_config.as_ref().and_then(|c| c.top_p);
}

/// Forces `stream = true` ONLY in DEV mode (never globally), even if the user
/// config has `stream: false`, so that pilots and sub-agents display their
/// responses live via `render_stream`.
pub(crate) fn force_stream_in_dev(config: &AppContext) {
    let cfg = config.conversation.write();
    if cfg.working_mode.is_dev() {
        cfg.settings.run.write().stream = true;
    }
}

/// Applies the bootstrap: if the user goes back to CHAT, switches the mode.
pub async fn enter_dev_mode(config: &AppContext) -> Result<()> {
    match bootstrap_dev().await? {
        BootstrapOutcome::Initialized => {
            config
                .conversation
                .write()
                .set_working_mode(WorkingMode::Dev)?;
            // Cleanly exits any active CHAT session: in DEV only fully
            // in-memory pilot sessions may remain (exit_session forces
            // save_session=false in Dev mode, and no save is offered because
            // working_mode is not Repl).
            config.conversation.write().exit_session()?;
            // Live streaming of agent responses in DEV.
            force_stream_in_dev(config);
            // Reset the harness token/cost counter ONLY when a new project is
            // initialized, not on resume (BootstrapOutcome::Resumed),
            // otherwise the `harness_usage` total is lost on every `:dev`.
            dev_state_mut(&mut config.conversation.write()).usage =
                crate::chat::TokenUsage::default();
            clear_role_for_dev(config);
            // Blackboard integrity on entering DEV.
            let dir = crate::harness::project_harness_dir()?;
            let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
            for f in &tampered {
                println!("⚠ Blackboard modified outside the harness: `{f}` — locks reset.");
            }
            // The prompt shows the pilot of the current phase as soon as DEV is
            // entered; the phase is deduced from `state.yaml` (truth table).
            let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
            let phase = crate::harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())
                .unwrap_or(crate::harness::state::Phase::Phase1Spec);
            set_dev_pilot(config, phase.pilot());
            // Agent override of the phase pilot at startup.
            load_pilot_agent_override(config, phase.pilot());
            if phase == crate::harness::state::Phase::Phase1Spec {
                println!("✓ DEV mode active. Phase 1 (Spec) started.");
            } else {
                println!(
                    "✓ DEV mode active. Resuming phase {} — pilot {}.",
                    phase.as_str(),
                    phase.pilot()
                );
            }
        }
        BootstrapOutcome::Resumed => {
            config
                .conversation
                .write()
                .set_working_mode(WorkingMode::Dev)?;
            // Same here: no active CHAT session may persist in DEV.
            config.conversation.write().exit_session()?;
            // Same on resume: streaming is forced in DEV only.
            force_stream_in_dev(config);
            // Resume: `harness_usage` is kept (no reset).
            clear_role_for_dev(config);
            let dir = crate::harness::project_harness_dir()?;
            let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
            for f in &tampered {
                println!("⚠ Blackboard modified outside the harness: `{f}` — locks reset.");
            }
            let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
            let phase = crate::harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())
                .unwrap_or(crate::harness::state::Phase::Phase1Spec);
            set_dev_pilot(config, phase.pilot());
            // Agent override of the phase pilot on resume.
            load_pilot_agent_override(config, phase.pilot());
            println!(
                "✓ DEV mode active. Resuming phase {} — pilot {}.",
                phase.as_str(),
                phase.pilot()
            );
        }
        BootstrapOutcome::BackToChat => {
            config
                .conversation
                .write()
                .set_working_mode(WorkingMode::Repl)?;
        }
    }
    Ok(())
}

// --- Blackboard ---

/// Builds the pure Markdown content of a Blackboard file: body of the embedded
/// template (without its own state block, if any). The lock state lives in
/// `state.yaml`.
pub fn blackboard_file_content(template_name: &str, _state: &str) -> Result<String> {
    let template = blackboard_template(template_name)
        .with_context(|| format!("Unknown blackboard template `{template_name}`"))?;
    Ok(strip_leading_delimiter(template).to_string())
}

/// Removes the `--- ... ---` state block at the top of the file, if present.
fn strip_leading_delimiter(text: &str) -> &str {
    let trimmed = text.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---")
        && let Some(end) = rest.find("\n---")
    {
        return rest[end + 4..].trim_start_matches('\n');
    }
    trimmed
}

/// Initializes the Blackboard in `dir`: only `specs.yaml` (template
/// `objectives: []`) is created at startup (Phase 1), and `state.yaml` is
/// created with the default state (`specs: {status: DRAFT, base_branch: <base>}`,
/// `specs` lock attached to `specs.yaml`). Every other file is created on
/// entering its phase via [`ensure_blackboard_file`].
pub fn init_blackboard(dir: &Path, base_branch: &str) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    // `explorations/` is created at init (empty; emptied on every phase/task
    // change via `clear_explorations`).
    create_dir_all(dir.join("explorations"))
        .with_context(|| format!("Unable to create `{}`", dir.join("explorations").display()))?;
    // `specs.yaml` (template `objectives: []`) is created at init.
    crate::harness::specs::ensure_specs_file(dir)?;
    crate::harness::state::update_state_typed(
        dir,
        "specs.yaml",
        &[("status", "DRAFT"), ("base_branch", base_branch)],
    )?;
    Ok(())
}

/// Creates the Blackboard file `file` in `dir` (pure Markdown) with its default
/// state in `state.yaml` if it does not exist yet (files are created phase by
/// phase). Returns `true` if the file was created.
pub fn ensure_blackboard_file(dir: &Path, file: &str) -> Result<bool> {
    let path = dir.join(file);
    if path.exists() {
        return Ok(false);
    }
    let Some(fm) = crate::harness::state::default_state(file) else {
        bail!("No default state for `{file}`");
    };
    let template = file.strip_suffix(".md").unwrap_or(file);
    let content = blackboard_file_content(template, fm)?;
    write(&path, content).with_context(|| format!("Unable to write `{}`", path.display()))?;
    // Records the default state in state.yaml.
    let pairs: Vec<(&str, &str)> = fm
        .lines()
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim(), v.trim())))
        .collect();
    crate::harness::state::update_state_typed(dir, file, &pairs)?;
    Ok(true)
}

// --- State locks & phase commands ---
// Reading/writing the state is delegated to the strict module
// `crate::harness::state` (read_state_file / update_state_typed).

/// Kickoff message of each phase.
pub fn phase_kickoff(phase: &str) -> &'static str {
    match phase {
        "specs" => {
            "From `specs.yaml` (`DRAFT`) on the blackboard, invite the user to state their idea and refine it with them until you have a complete, verifiable spec, which you write to `specs.yaml` via `add_spec`/`update_spec`."
        }
        "audit" => {
            "From `specs.yaml` (`LOCKED`) on the blackboard, check the spec against the actual repository and give your verdict in `audit.md`."
        }
        "plan" => {
            "From `specs.yaml` (`LOCKED`) and `architecture.md` on the blackboard, have the breakdown into `T-x` tasks produced in `backlog.yaml` (via `dispatch_backlogger` + `add_task`, `covers` field mandatory) and validate its coverage of the `specs.yaml` objectives before `finish_backlog` (which requires `backlog: APPROVED` + `architecture: APPROVED` + non-empty backlog + `specs: LOCKED` + `gate: APPROVED` to move to Phase 4)."
        }
        "exec" => {
            "From `backlog.yaml` (`APPROVED`) on the blackboard, run the `pending` tasks in order via `%dev%` until the backlog is exhausted."
        }
        "review" => {
            "From `specs.yaml` and the diff of the `penpen` branch, assess compliance and give your verdict in `review.md`."
        }
        _ => "",
    }
}

/// Number of commits on `penpen` beyond `base` in the repository `repo`
/// (`git -C <repo> rev-list --count <base>..penpen`). Returns 0 if the
/// `penpen` branch does not exist or the command fails.
fn rev_list_count_beyond(repo: &Path, base: &str) -> u64 {
    let range = format!("{base}..{PENPEN_BRANCH}");
    let (ok, stdout, _) = git(&["-C", &repo.to_string_lossy(), "rev-list", "--count", &range])
        .unwrap_or((false, String::new(), String::new()));
    if !ok {
        return 0;
    }
    stdout.trim().parse::<u64>().unwrap_or(0)
}

/// `true` if the `penpen` branch has commits beyond the `base_branch` declared
/// in `state.yaml` (key `specs.base_branch`), i.e. commits produced by Phase 4.
pub fn penpen_has_phase4_commits(harness_dir: &Path) -> Result<bool> {
    let fm = read_state_file(harness_dir, "specs.yaml")?;
    let base = fm
        .iter()
        .find(|(k, _)| k == "base_branch")
        .map(|(_, v)| v.clone())
        .with_context(|| "Missing `base_branch` in `state.yaml` (specs)".to_string())?;
    let cwd = env::current_dir().context("Unable to read current directory")?;
    Ok(rev_list_count_beyond(&cwd, &base) > 0)
}

/// Applies the state lock transitions of the phase command `phase`.
pub fn apply_phase_command(phase: &str) -> Result<()> {
    let dir = project_harness_dir()?;
    // Blackboard integrity before any transition.
    let tampered = crate::harness::state::verify_blackboard_integrity(&dir)?;
    for f in &tampered {
        println!("⚠ Blackboard modified outside the harness: `{f}` — locks reset.");
    }
    let specs = dir.join("specs.yaml");
    if !specs.exists() {
        bail!(
            "Blackboard not initialized (`{}` missing). Enter DEV mode first.",
            specs.display()
        );
    }
    // Before changing phase, destroy the persistent session of the old phase
    // (`<phase>.yaml` file), so that coming back to that phase later starts a
    // fresh session.
    if let Ok(old_phase) = crate::harness::state::current_phase(&dir)
        && let Some(name) = crate::harness::pilot_session::phase_session_name(old_phase)
    {
        let _ = crate::harness::pilot_session::delete_pilot_session(&dir, name);
        // Also destroy the persistent sub-agent sessions of the old phase
        // (`<phase>/` subdirectory).
        let _ = crate::harness::pilot_session::delete_subagent_sessions_for_phase(&dir, name);
    }
    // The files of a phase are created on entering it.
    let phase_files: &[&str] = match phase {
        "specs" => &[],
        "audit" => &["audit.md"],
        "plan" => &["backlog.yaml", "architecture.md"],
        "exec" => &["fix.md"],
        "review" => &["review.md"],
        other => bail!("Unknown phase command `:{other}`"),
    };
    for f in phase_files {
        if f.ends_with(".yaml") {
            crate::harness::backlog::ensure_backlog_file(&dir)?;
        } else {
            ensure_blackboard_file(&dir, f)?;
        }
    }
    // Every phase transition empties the explorations/ buffer.
    crate::harness::blackboard::clear_explorations(&dir);
    let update = |path: &Path, updates: &[(&str, &str)]| -> Result<()> {
        update_state_typed(
            path.parent().unwrap_or(Path::new(".")),
            &path.file_name().unwrap_or_default().to_string_lossy(),
            updates,
        )
    };
    let update_if_exists = |path: &Path, updates: &[(&str, &str)]| -> Result<()> {
        if path.exists() {
            update(path, updates)?;
        }
        Ok(())
    };
    match phase {
        "specs" => {
            update(&specs, &[("status", "DRAFT")])?;
            update_if_exists(
                &dir.join("audit.md"),
                &[("gate", "PENDING"), ("verdict", "PENDING")],
            )?;
            update_if_exists(&dir.join("backlog.yaml"), &[("status", "DRAFT")])?;
            update_if_exists(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        "audit" => {
            update(&specs, &[("status", "LOCKED")])?;
            update(
                &dir.join("audit.md"),
                &[("verdict", "PENDING"), ("gate", "PENDING")],
            )?;
        }
        "plan" => {
            // Leaving Phase 1: specs.yaml is locked.
            update(&specs, &[("status", "LOCKED")])?;
            update_if_exists(&dir.join("audit.md"), &[("gate", "APPROVED")])?;
            update(&dir.join("backlog.yaml"), &[("status", "DRAFT")])?;
            update_if_exists(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        "exec" => {
            // Nothing is forced here: the `:exec` guards (`check_exec`) already
            // require specs.yaml to exist and the backlog to be APPROVED.
        }
        "review" => {
            // Leaving Phase 1: specs.yaml is locked.
            update(&specs, &[("status", "LOCKED")])?;
            update(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        _ => unreachable!(),
    }
    // Remembers the explicitly activated phase (overrides the deduction,
    // e.g. review once the backlog is exhausted).
    crate::harness::state::set_active_phase(&dir, phase)?;
    Ok(())
}

/// `:reload [timestamp]`: resumes from an archive.
pub async fn reload_archive(config: &AppContext, ts_arg: Option<&str>) -> Result<()> {
    let dir = project_harness_dir()?;
    let archive_root = dir.join("archive");
    let ts = match ts_arg {
        Some(t) => t.to_string(),
        None => {
            let mut entries: Vec<String> = Vec::new();
            if archive_root.exists() {
                for e in std::fs::read_dir(&archive_root)? {
                    let e = e?;
                    if e.path().is_dir()
                        && let Some(name) = e.file_name().to_str()
                    {
                        entries.push(name.to_string());
                    }
                }
            }
            entries.sort();
            entries.reverse();
            match select_menu("Available archives:", entries.clone()) {
                Some(i) => entries[i].clone(),
                None => bail!("Reload cancelled."),
            }
        }
    };
    let src = archive_root.join(&ts);
    if !src.join("specs.yaml").exists() {
        bail!(
            "Archive `{ts}` is incomplete: `specs.yaml` missing in `{}`",
            src.display()
        );
    }
    // A clean working tree is required BEFORE any mutation: no copy, RAM
    // purge or mode change may happen if it is dirty.
    if is_git_dirty()? {
        bail!("Dirty Git working tree: commit or stash before `:reload`.");
    }
    // Git integrity is checked before any resume from an archive.
    ensure_git_integrity(&dir)?;
    // Confirmation if an active session already exists at the root.
    if dir.join("specs.yaml").exists() {
        match confirm("Archive the current session before reloading?", false) {
            Some(true) => {
                let dest = archive_dir(&timestamp())?;
                create_dir_all(&dest)?;
                for name in crate::harness::state::BLACKBOARD_FILES {
                    let from = dir.join(name);
                    if from.exists() {
                        std::fs::copy(from, dest.join(name))?;
                    }
                }
                // backlog.yaml is copied along with the blackboard.
                let backlog_from = dir.join(crate::harness::backlog::BACKLOG_FILE);
                if backlog_from.exists() {
                    std::fs::copy(
                        backlog_from,
                        dest.join(crate::harness::backlog::BACKLOG_FILE),
                    )?;
                }
                let state_from = crate::harness::state::state_path(&dir);
                if state_from.exists() {
                    std::fs::copy(state_from, dest.join("state.yaml"))?;
                }
                // activity.csv is copied along with the blackboard.
                let activity_from = dir.join(crate::harness::activity::ACTIVITY_FILE);
                if activity_from.exists() {
                    std::fs::copy(
                        activity_from,
                        dest.join(crate::harness::activity::ACTIVITY_FILE),
                    )?;
                }
            }
            _ => bail!("Reload cancelled."),
        }
    }
    // Full RAM purge + copy of the archived files to the harness root: the
    // resume relies only on the Blackboard.
    crate::harness::routing::purge_ram(config)?;
    create_dir_all(&dir)?;
    for name in crate::harness::state::BLACKBOARD_FILES {
        let from = src.join(name);
        if from.exists() {
            std::fs::copy(from, dir.join(name))
                .with_context(|| format!("Unable to copy `{name}` from archive"))?;
        }
    }
    // backlog.yaml is reloaded from the archive.
    let backlog_from = src.join(crate::harness::backlog::BACKLOG_FILE);
    if backlog_from.exists() {
        std::fs::copy(
            backlog_from,
            dir.join(crate::harness::backlog::BACKLOG_FILE),
        )
        .with_context(|| "Unable to copy `backlog.yaml` from archive".to_string())?;
    }
    let state_from = src.join("state.yaml");
    if state_from.exists() {
        std::fs::copy(state_from, crate::harness::state::state_path(&dir))
            .with_context(|| "Unable to copy `state.yaml` from archive".to_string())?;
    }
    // activity.csv is reloaded from the archive + `reload` event.
    let activity_from = src.join(crate::harness::activity::ACTIVITY_FILE);
    if activity_from.exists() {
        std::fs::copy(
            &activity_from,
            dir.join(crate::harness::activity::ACTIVITY_FILE),
        )
        .with_context(|| "Unable to copy `activity.csv` from archive".to_string())?;
    }
    crate::harness::activity::log_event(
        &config.settings.harness,
        dev_state(&config.conversation.read())
            .pilot
            .as_deref()
            .unwrap_or(""),
        "reload",
        "",
        &format!("resumed from archive `{ts}`"),
        "",
        0,
        0,
        0,
        0.0,
    );
    // Switch to DEV.
    config
        .conversation
        .write()
        .set_working_mode(WorkingMode::Dev)?;
    clear_role_for_dev(config);
    // Hydrate the phase pilot from state.yaml.
    if let Ok(phase) = crate::harness::state::current_phase(&dir) {
        set_dev_pilot(config, phase.pilot());
    }
    // Checkout of the harness branch (explicit error if missing).
    read_state_file(&dir, "specs.yaml")?;
    let target = PENPEN_BRANCH;
    if !git_ok(&[
        "show-ref",
        "--verify",
        "--quiet",
        &format!("refs/heads/{target}"),
    ])
    .unwrap_or(false)
    {
        bail!(
            "Branch `{target}` recorded in the archive no longer exists locally: cannot resume (no fallback to base_branch)."
        );
    }
    git(&["checkout", target])?;
    println!("✓ Resumed from archive `{ts}` (branch `{target}`).");
    // Cold hydration: the phase is deduced from the reloaded state.
    if let Ok(phase) = crate::harness::state::current_phase(&dir) {
        println!(
            "(Cold hydration: resuming phase {} — pilot {}.)",
            phase.as_str(),
            phase.pilot()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AppContext, CWD_TEST_LOCK, PENPEN_BRANCH, Path, PathBuf, Result, WorkingMode,
        angular_commit_message, apply_orphan_session_choice_in, apply_phase_command, bail,
        blackboard_file_content, clear_role_for_dev, commit_type_for_summary, create_dir_all,
        current_repo_fingerprint, ensure_blackboard_file, force_stream_in_dev, git_commit_task,
        init_blackboard, penpen_has_phase4_commits, phase_kickoff, project_harness_dir,
        project_name, read_state_file, reload_archive, rev_list_count_beyond,
        sanitize_commit_subject, strip_leading_delimiter, timestamp, update_state_typed,
        verify_git_integrity, write, CommitType,
    };
    use crate::utils::run_command_with_output;

    use crate::config::paths;
    use std::env;

    #[test]
    fn project_name_sanitizes_example() {
        assert_eq!(project_name("My Project!.git"), "my-project-git");
    }

    #[test]
    fn project_name_transliterates_accents() {
        assert_eq!(project_name("café"), "cafe");
        assert_eq!(project_name("Ñandú à çù"), "nandu-a-cu");
    }

    #[test]
    fn project_name_fuses_and_trims_dashes() {
        assert_eq!(project_name("--a--b--"), "a-b");
        assert_eq!(project_name("a   b"), "a-b");
    }

    #[test]
    fn project_name_default_when_empty() {
        assert_eq!(project_name(""), "default");
        assert_eq!(project_name("!!!"), "default");
        assert_eq!(project_name("---"), "default");
    }

    #[test]
    fn commit_type_for_summary_detects_nature_of_work() {
        assert_eq!(commit_type_for_summary("Add unit tests"), CommitType::Test);
        assert_eq!(commit_type_for_summary("cargo test finally passes"), CommitType::Test);
        assert_eq!(commit_type_for_summary("Fix the parser bug"), CommitType::Fix);
        assert_eq!(commit_type_for_summary("Refactor the harness module"), CommitType::Refactor);
        assert_eq!(commit_type_for_summary("Update the README"), CommitType::Docs);
        assert_eq!(commit_type_for_summary("Chore: bump dependencies"), CommitType::Chore);
        assert_eq!(commit_type_for_summary("Implement the --x flag"), CommitType::Feat);
    }

    #[test]
    fn sanitize_commit_subject_collapses_and_truncates() {
        assert_eq!(sanitize_commit_subject("  line1\n  line2  "), "line1 line2");
        assert_eq!(sanitize_commit_subject("   "), "task completed");
        let long = "a ".repeat(100);
        let s = sanitize_commit_subject(&long);
        assert!(s.len() <= 72, "subject truncated to 72: {s:?}");
        assert!(!s.ends_with(' '), "no trailing space: {s:?}");
    }

    #[test]
    fn angular_commit_message_format_type_scope_subject() {
        assert_eq!(
            angular_commit_message(CommitType::Feat, "T-1", "Add the --x flag"),
            "feat(T-1): Add the --x flag"
        );
        assert_eq!(
            angular_commit_message(CommitType::Test, "T-2", "Add the parser tests"),
            "test(T-2): Add the parser tests"
        );
    }

    #[test]
    fn git_commit_task_produces_angular_message_in_real_repo() {
        let root = env::temp_dir().join(format!(
            "penpen-angular-commit-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = root.join("repo");
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), "a").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);

        // Clean tree -> no commit.
        let (created, log) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let created = git_commit_task("T-9", "Add feature X").unwrap();
            let log = run_command_with_output("git", &["log", "--oneline"], None)
                .unwrap()
                .1;
            env::set_current_dir(cwd).unwrap();
            (created, log)
        };
        assert!(!created, "clean tree must not commit");
        assert!(!log.contains("feat(T-9)"), "no commit on clean tree: {log}");

        // Dirty tree -> Angular commit with the cleaned summary.
        write(repo.join("g.txt"), "work").unwrap();
        let (created, log) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let created = git_commit_task("T-9", "Fix the parser bug\nAdd tests").unwrap();
            let log = run_command_with_output("git", &["log", "--oneline", "-1"], None)
                .unwrap()
                .1;
            env::set_current_dir(cwd).unwrap();
            (created, log)
        };
        assert!(created, "dirty tree must commit");
        assert!(
            log.contains("test(T-9): Fix the parser bug Add tests"),
            "angular commit expected: {log}"
        );
        assert!(!log.contains("penpen("), "no legacy prefix: {log}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn timestamp_format_is_compact_iso() {
        let ts = timestamp();
        let re = fancy_regex::Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2}$").unwrap();
        assert!(re.is_match(&ts).unwrap(), "bad timestamp: {ts}");
    }

    #[test]
    fn harness_dir_env_override() {
        unsafe { env::set_var("PENPEN_HARNESS_DIR", "/tmp/penpen-harness-test") };
        assert_eq!(
            paths::harness_dir(),
            PathBuf::from("/tmp/penpen-harness-test")
        );
        assert_eq!(
            paths::harness_project_dir("my-proj"),
            PathBuf::from("/tmp/penpen-harness-test/my-proj")
        );
        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
    }

    #[test]
    fn strip_leading_delimiter_removes_yaml_block() {
        let input = "---\nstatus: DRAFT\n---\n\n# Title\n";
        assert_eq!(strip_leading_delimiter(input), "# Title\n");
        assert_eq!(strip_leading_delimiter("# No state\n"), "# No state\n");
    }

    #[test]
    fn blackboard_contents_are_pure_markdown() {
        let audit = blackboard_file_content("audit", "verdict: PENDING\ngate: PENDING").unwrap();
        assert!(!audit.starts_with("---\n"));

        let review = blackboard_file_content("review", "verdict: PENDING").unwrap();
        assert!(!review.starts_with("---\n"));
    }

    #[test]
    fn init_blackboard_writes_only_specs_yaml_and_state_yaml() {
        // Only specs.yaml and state.yaml are created at startup.
        let dir = env::temp_dir().join(format!("penpen-bb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        init_blackboard(&dir, "main").unwrap();
        assert!(
            !dir.join("specs.md").exists(),
            "specs.md must not exist after init"
        );
        assert!(
            crate::harness::state::state_path(&dir).exists(),
            "state.yaml created at init"
        );
        let fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(fm.contains(&("status".to_string(), "DRAFT".to_string())));
        assert!(fm.contains(&("base_branch".to_string(), "main".to_string())));
        for name in [
            "audit.md",
            "review.md",
            "exploration.md",
            "fix.md",
            "architecture.md",
        ] {
            assert!(
                !dir.join(name).exists(),
                "{name} must not exist after init"
            );
        }
        // The explorations/ directory is created at init (empty).
        assert!(
            dir.join("explorations").is_dir(),
            "explorations/ created at init"
        );
        assert_eq!(
            std::fs::read_dir(dir.join("explorations")).unwrap().count(),
            0
        );
        // specs.yaml is created at init with the empty template.
        let specs_yaml = std::fs::read_to_string(dir.join("specs.yaml")).unwrap();
        assert!(
            specs_yaml.contains("objectives: []"),
            "empty specs.yaml template: {specs_yaml}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_blackboard_file_creates_with_default_state() {
        // Files are created phase by phase, with their default state in state.yaml.
        let dir = env::temp_dir().join(format!(
            "penpen-bb-ensure-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        init_blackboard(&dir, "main").unwrap();
        assert!(ensure_blackboard_file(&dir, "audit.md").unwrap());
        assert!(
            !ensure_blackboard_file(&dir, "audit.md").unwrap(),
            "already created"
        );
        let audit = std::fs::read_to_string(dir.join("audit.md")).unwrap();
        assert!(
            !audit.contains("---"),
            "audit.md is pure Markdown: {audit}"
        );
        let fm = read_state_file(&dir, "audit.md").unwrap();
        assert!(fm.contains(&("verdict".to_string(), "PENDING".to_string())));
        assert!(fm.contains(&("gate".to_string(), "PENDING".to_string())));
        assert!(ensure_blackboard_file(&dir, "review.md").unwrap());
        assert!(
            read_state_file(&dir, "review.md")
                .unwrap()
                .contains(&("verdict".to_string(), "PENDING".to_string()))
        );
        assert!(
            ensure_blackboard_file(&dir, "exploration.md").is_err(),
            "exploration.md is not a blackboard file"
        );
        assert!(ensure_blackboard_file(&dir, "fix.md").unwrap());
        assert!(ensure_blackboard_file(&dir, "architecture.md").unwrap());
        assert!(
            read_state_file(&dir, "architecture.md")
                .unwrap()
                .contains(&("status".to_string(), "DRAFT".to_string()))
        );
        assert!(ensure_blackboard_file(&dir, "nope.md").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_blackboard_then_current_phase_has_no_error() {
        // current_phase works on a fresh blackboard (only specs.yaml exists; the
        // other files have an implicit default state PENDING/DRAFT).
        let dir = env::temp_dir().join(format!(
            "penpen-bb-phase-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        init_blackboard(&dir, "main").unwrap();
        let phase = crate::harness::state::current_phase(&dir).unwrap();
        assert_eq!(phase, crate::harness::state::Phase::Phase1Spec);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_read_update_preserves_body() {
        let dir = env::temp_dir().join(format!(
            "penpen-fm-test-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        create_dir_all(&dir).unwrap();
        let f = dir.join("specs.yaml");
        write(&f, "objectives: []\n").unwrap();
        update_state_typed(
            &dir,
            "specs.yaml",
            &[("status", "DRAFT"), ("base_branch", "main")],
        )
        .unwrap();

        let fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert_eq!(
            fm,
            vec![
                ("status".to_string(), "DRAFT".to_string()),
                ("base_branch".to_string(), "main".to_string()),
            ]
        );

        update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
        let content = std::fs::read_to_string(&f).unwrap();
        assert_eq!(content, "objectives: []\n", "the body is unchanged");
        let fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "status LOCKED in state.yaml"
        );
        assert!(
            fm.contains(&("base_branch".to_string(), "main".to_string())),
            "base_branch preserved"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_kickoffs_are_defined_for_all_phases() {
        for p in ["specs", "audit", "plan", "exec", "review"] {
            assert!(!phase_kickoff(p).is_empty(), "missing kickoff for {p}");
        }
        assert!(phase_kickoff("nope").is_empty());
    }

    #[test]
    fn force_stream_in_dev_sets_stream_only_in_dev_mode() {
        // `stream` is forced to true in DEV, even if the user config has
        // `stream: false`; outside DEV, the user value is kept.
        let config: AppContext = AppContext::default();

        // Outside DEV (Repl): stream=false is kept.
        config.settings.run.write().stream = false;
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Repl)
            .unwrap();
        force_stream_in_dev(&config);
        assert!(
            !config.settings.run.read().stream,
            "stream must not be forced outside DEV"
        );

        // In DEV: stream is forced to true.
        config.settings.run.write().stream = false;
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Dev)
            .unwrap();
        force_stream_in_dev(&config);
        assert!(
            config.settings.run.read().stream,
            "stream must be forced to true in DEV"
        );
    }

    #[test]
    fn clear_role_for_dev_drops_active_role_on_dev_entry() {
        // An active role (e.g. `default` via prelude) must not survive entering
        // DEV mode or starting a pilot.
        use crate::chat::StateFlags;

        let config: AppContext = AppContext::default();
        let role = crate::chat::Role::new("default", "You are the default role");
        config.conversation.write().use_role_obj(role).unwrap();
        assert!(
            config
                .conversation
                .read()
                .state()
                .contains(StateFlags::ROLE)
        );
        assert_eq!(config.conversation.read().extract_role().name(), "default");

        // Simulates entering DEV (enter_dev_mode / reload_archive).
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Dev)
            .unwrap();
        clear_role_for_dev(&config);

        let state = config.conversation.read().state();
        assert!(
            !state.contains(StateFlags::ROLE),
            "ROLE flag must be gone: {state:?}"
        );
        assert!(state.contains(StateFlags::DEV));
        assert_ne!(config.conversation.read().extract_role().name(), "default");
    }

    /// Testable variant of `apply_phase_command` on an explicit directory
    /// (avoids depending on the global env var PENPEN_HARNESS_DIR, a source of
    /// flakiness in parallel tests).
    fn apply_phase_command_in(dir: &Path, phase: &str) -> Result<()> {
        let specs = dir.join("specs.yaml");
        if !specs.exists() {
            bail!(
                "Blackboard not initialized (`{}` missing).",
                specs.display()
            );
        }
        let phase_files: &[&str] = match phase {
            "specs" => &[],
            "audit" => &["audit.md"],
            "plan" => &["backlog.yaml", "architecture.md"],
            "exec" => &["fix.md"],
            "review" => &["review.md"],
            other => bail!("Unknown phase command `:{other}`"),
        };
        for f in phase_files {
            if f.ends_with(".yaml") {
                crate::harness::backlog::ensure_backlog_file(dir)?;
            } else {
                ensure_blackboard_file(dir, f)?;
            }
        }
        // Phase transition -> explorations/ buffer emptied.
        crate::harness::blackboard::clear_explorations(dir);
        let update = |file: &str, updates: &[(&str, &str)]| -> Result<()> {
            update_state_typed(dir, file, updates)
        };
        let update_if_exists = |file: &str, updates: &[(&str, &str)]| -> Result<()> {
            if dir.join(file).exists() {
                update(file, updates)?;
            }
            Ok(())
        };
        match phase {
            "specs" => {
                update("specs.yaml", &[("status", "DRAFT")])?;
                update_if_exists("audit.md", &[("gate", "PENDING"), ("verdict", "PENDING")])?;
                update_if_exists("backlog.yaml", &[("status", "DRAFT")])?;
                update_if_exists("review.md", &[("verdict", "PENDING")])?;
            }
            "audit" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("audit.md", &[("verdict", "PENDING"), ("gate", "PENDING")])?;
            }
            "plan" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update_if_exists("audit.md", &[("gate", "APPROVED")])?;
                update("backlog.yaml", &[("status", "DRAFT")])?;
                update_if_exists("review.md", &[("verdict", "PENDING")])?;
            }
            "exec" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("backlog.yaml", &[("status", "APPROVED")])?;
            }
            "review" => {
                update("specs.yaml", &[("status", "LOCKED")])?;
                update("review.md", &[("verdict", "PENDING")])?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    #[test]
    fn apply_phase_command_deletes_subagent_sessions_of_old_phase() {
        // apply_phase_command removes the `pilot_sessions/<old_phase>/`
        // subdirectory holding the sub-agent sessions.
        let root = env::temp_dir().join(format!(
            "penpen-phase-subagent-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("bb");
        init_blackboard(&dir, "main").unwrap();
        let session = crate::chat::session::Session::default();
        crate::harness::pilot_session::save_subagent_session(&dir, "specs", "explorer", &session)
            .unwrap();
        crate::harness::pilot_session::save_subagent_session(&dir, "specs", "dev", &session)
            .unwrap();
        let subdir = dir.join("pilot_sessions").join("specs");
        assert!(subdir.is_dir());

        // Real phase transition via apply_phase_command (cwd set inside the
        // project so that project_harness_dir() points to `dir`).
        let prev = std::env::var("PENPEN_HARNESS_DIR").ok();
        unsafe { std::env::set_var("PENPEN_HARNESS_DIR", &root) };
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(&dir).unwrap();
        let result = apply_phase_command("audit");
        env::set_current_dir(cwd).unwrap();
        match prev {
            Some(v) => unsafe { std::env::set_var("PENPEN_HARNESS_DIR", v) },
            None => unsafe { std::env::remove_var("PENPEN_HARNESS_DIR") },
        }
        result.unwrap();
        assert!(
            !subdir.exists(),
            "<phase>/ subdirectory removed on phase change"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_phase_command_audit_locks_spec_and_resets_audit() {
        let root = env::temp_dir().join(format!(
            "penpen-phase-test-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("bb");
        init_blackboard(&dir, "main").unwrap();

        apply_phase_command_in(&dir, "audit").unwrap();
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must be LOCKED: {spec_fm:?}"
        );
        // audit.md is created on entering the phase.
        let audit_fm = read_state_file(&dir, "audit.md").unwrap();
        assert!(
            audit_fm.contains(&("verdict".to_string(), "PENDING".to_string()))
                && audit_fm.contains(&("gate".to_string(), "PENDING".to_string()))
        );
        assert!(
            !dir.join("exploration.md").exists(),
            "exploration.md is not created (explorations/ directory instead)"
        );

        apply_phase_command_in(&dir, "plan").unwrap();
        assert!(
            dir.join("backlog.yaml").exists(),
            "backlog.yaml created in Phase 3"
        );
        // Leaving Phase 1 locks specs.yaml.
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must be LOCKED after :plan: {spec_fm:?}"
        );
        apply_phase_command_in(&dir, "exec").unwrap();
        let backlog_fm = read_state_file(&dir, "backlog.yaml").unwrap();
        assert!(
            backlog_fm.contains(&("status".to_string(), "APPROVED".to_string())),
            "backlog must be APPROVED: {backlog_fm:?}"
        );

        // Every phase transition empties the explorations/ buffer.
        let expl = dir.join("explorations");
        std::fs::create_dir_all(&expl).unwrap();
        std::fs::write(expl.join("q1.md"), "answer").unwrap();
        apply_phase_command_in(&dir, "review").unwrap();
        assert!(expl.is_dir());
        assert_eq!(
            std::fs::read_dir(&expl).unwrap().count(),
            0,
            "explorations/ emptied on phase transition"
        );
        assert!(dir.join("fix.md").exists(), "fix.md created in Phase 4");

        apply_phase_command_in(&dir, "review").unwrap();
        assert!(
            dir.join("review.md").exists(),
            "review.md created in Phase 5"
        );
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must stay LOCKED after :review: {spec_fm:?}"
        );
        apply_phase_command_in(&dir, "specs").unwrap();
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(spec_fm.contains(&("status".to_string(), "DRAFT".to_string())));
        let review_fm = read_state_file(&dir, "review.md").unwrap();
        assert!(review_fm.contains(&("verdict".to_string(), "PENDING".to_string())));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn penpen_has_phase4_commits_detects_commits_beyond_base() {
        // Temporary Git repository: `main` branch (base) + `penpen` branch.
        let root = env::temp_dir().join(format!(
            "penpen-p4-test-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = root.join("repo");
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), "a").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);

        // Harness dir with a state.yaml declaring specs.base_branch: main.
        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();
        write(harness_dir.join("specs.yaml"), "objectives: []\n").unwrap();
        crate::harness::state::update_state_typed(
            &harness_dir,
            "specs.yaml",
            &[("status", "DRAFT"), ("base_branch", "main")],
        )
        .unwrap();

        // No commit on `penpen`: false (missing branch -> 0).
        // Direct call to `rev_list_count_beyond` (same module) to avoid changing
        // the cwd: an unserialized `set_current_dir` conflicts with the mutexed
        // `with_cwd` of crate::harness::close (parallel tests).
        assert_eq!(rev_list_count_beyond(&repo, "main"), 0);

        // One commit on `penpen` beyond main: true.
        git_in(&[
            "-C",
            &repo.to_string_lossy(),
            "checkout",
            "-b",
            PENPEN_BRANCH,
        ]);
        write(repo.join("f.txt"), "b").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&[
            "-C",
            &repo.to_string_lossy(),
            "commit",
            "-m",
            "feat(T-x): work",
        ]);
        assert_eq!(rev_list_count_beyond(&repo, "main"), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn penpen_has_phase4_commits_requires_base_branch() {
        let dir = env::temp_dir().join(format!(
            "penpen-p4-nobase-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();
        crate::harness::state::update_state_typed(&dir, "specs.yaml", &[("status", "DRAFT")])
            .unwrap();
        assert!(penpen_has_phase4_commits(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Builds a temporary git repository with an initial commit on `main` and a
    /// `penpen` branch with one commit on top (the state "left behind").
    fn mk_penpen_repo(root: &Path, name: &str, file_content: &str) -> PathBuf {
        let repo = root.join(name);
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), file_content).unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);
        git_in(&[
            "-C",
            &repo.to_string_lossy(),
            "checkout",
            "-b",
            PENPEN_BRANCH,
        ]);
        write(repo.join("g.txt"), "penpen").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "penpen work"]);
        repo
    }

    #[test]
    fn repo_fingerprint_stable_when_base_branch_advances() {
        // A commit on the base branch between two sessions does not change the
        // state left behind (`penpen` branch + HEAD + working tree): unchanged
        // fingerprint -> repo_changed = false.
        let root = env::temp_dir().join(format!(
            "penpen-fp-base-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp1, fp2) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let fp1 = current_repo_fingerprint(&harness_dir).unwrap();
            // Commit on the base between two sessions (e.g. merge of `penpen`).
            git_in(&["-C", &repo.to_string_lossy(), "checkout", "main"]);
            write(repo.join("f.txt"), "b").unwrap();
            git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
            git_in(&[
                "-C",
                &repo.to_string_lossy(),
                "commit",
                "-m",
                "advance base",
            ]);
            git_in(&["-C", &repo.to_string_lossy(), "checkout", PENPEN_BRANCH]);
            let fp2 = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp1, fp2)
        };

        assert_eq!(
            fp1, fp2,
            "base-branch commit must not change the fingerprint"
        );
        assert!(!crate::harness::state::repo_changed(Some(&fp1), &fp2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repo_fingerprint_changes_when_working_tree_files_deleted() {
        // Deleting working tree files ("everything deleted except `.git`")
        // -> `git status --porcelain` changes -> repo_changed = true.
        let root = env::temp_dir().join(format!(
            "penpen-fp-del-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp1, fp2) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let fp1 = current_repo_fingerprint(&harness_dir).unwrap();
            std::fs::remove_file(repo.join("f.txt")).unwrap();
            std::fs::remove_file(repo.join("g.txt")).unwrap();
            let fp2 = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp1, fp2)
        };

        assert_ne!(
            fp1, fp2,
            "deleted working-tree files must change the fingerprint"
        );
        assert!(crate::harness::state::repo_changed(Some(&fp1), &fp2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repo_fingerprint_differs_for_different_repo_dirs() {
        // Two distinct git directories -> different fingerprints -> repo_changed.
        let root = env::temp_dir().join(format!(
            "penpen-fp-diff-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo_a = mk_penpen_repo(&root, "a", "a");
        let repo_b = mk_penpen_repo(&root, "b", "b");
        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp_a, fp_b) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo_a).unwrap();
            let fp_a = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(&repo_b).unwrap();
            let fp_b = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp_a, fp_b)
        };

        assert_ne!(
            fp_a, fp_b,
            "different repo dirs must yield different fingerprints"
        );
        assert!(crate::harness::state::repo_changed(Some(&fp_a), &fp_b));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repo_fingerprint_changes_when_untracked_file_added() {
        // Clean working tree vs. an added untracked file -> repo_changed.
        let root = env::temp_dir().join(format!(
            "penpen-fp-untracked-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();

        let (fp1, fp2) = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let fp1 = current_repo_fingerprint(&harness_dir).unwrap();
            write(repo.join("untracked.txt"), "new").unwrap();
            let fp2 = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp1, fp2)
        };

        assert_ne!(fp1, fp2, "untracked file must change the fingerprint");
        assert!(crate::harness::state::repo_changed(Some(&fp1), &fp2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_session_without_fingerprint_is_orphan() {
        // Session in the legacy format: `state.yaml` exists but without
        // `repo_fingerprint`, `specs.yaml` is present and the git repository is
        // clean. `repo_fingerprint()` returns None -> repo_changed(None, current)
        // must be true (orphan session, no unconditional resume).
        let root = env::temp_dir().join(format!(
            "penpen-fp-legacy-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let repo = mk_penpen_repo(&root, "repo", "a");

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();
        write(harness_dir.join("specs.yaml"), "objectives: []\n").unwrap();
        write(
            harness_dir.join("state.yaml"),
            "status: DRAFT\nbase_branch: main\n",
        )
        .unwrap();

        let changed = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let saved = crate::harness::state::repo_fingerprint(&harness_dir);
            let current = current_repo_fingerprint(&harness_dir).unwrap();
            env::set_current_dir(cwd).unwrap();
            assert!(saved.is_none(), "legacy state.yaml without fingerprint -> None");
            crate::harness::state::repo_changed(saved.as_deref(), &current)
        };

        assert!(
            changed,
            "legacy session without fingerprint = orphan, never resumed"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the guard must span the cwd change
    async fn reload_archive_dirty_tree_aborts_before_any_mutation() {
        // The `is_git_dirty()` check must come before any mutation (copy, RAM
        // purge, mode change) in `reload_archive`.
        let root = env::temp_dir().join(format!(
            "penpen-reload-dirty-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();

        // Temporary Git repository with an uncommitted file -> dirty tree.
        let repo = root.join("repo");
        create_dir_all(&repo).unwrap();
        let git_in = |args: &[&str]| {
            run_command_with_output("git", args, None).unwrap();
        };
        git_in(&["-C", &repo.to_string_lossy(), "init", "-b", "main"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.email", "t@t"]);
        git_in(&["-C", &repo.to_string_lossy(), "config", "user.name", "t"]);
        write(repo.join("f.txt"), "a").unwrap();
        git_in(&["-C", &repo.to_string_lossy(), "add", "."]);
        git_in(&["-C", &repo.to_string_lossy(), "commit", "-m", "base"]);
        write(repo.join("dirty.txt"), "uncommitted").unwrap();
        assert!(is_git_dirty_in(&repo));

        // Isolated harness dir with a complete archive. The project name is
        // derived from the cwd: first move into `repo` to determine the dir.
        let harness_root = root.join("harness");
        unsafe { env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let dir = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let dir = project_harness_dir().unwrap();
            env::set_current_dir(cwd).unwrap();
            dir
        };
        let archive = dir.join("archive").join("2024-01-01T00-00-00");
        create_dir_all(&archive).unwrap();
        for name in crate::harness::state::BLACKBOARD_FILES {
            write(archive.join(name), "# x\n").unwrap();
        }
        write(
            archive.join(crate::harness::backlog::BACKLOG_FILE),
            "tasks: []\n",
        )
        .unwrap();
        write(archive.join("state.yaml"), "specs:\n  status: DRAFT\n").unwrap();
        // Current session present at the root (must NOT be archived).
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();

        let config: AppContext = AppContext::default();
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Repl)
            .unwrap();

        // Run from the dirty repository: `is_git_dirty()` runs in the cwd.
        let res = {
            let _guard = CWD_TEST_LOCK.lock().unwrap();
            let cwd = env::current_dir().unwrap();
            env::set_current_dir(&repo).unwrap();
            let res = reload_archive(&config, Some("2024-01-01T00-00-00")).await;
            env::set_current_dir(cwd).unwrap();
            res
        };

        let err = res.unwrap_err().to_string();
        assert!(
            err.contains("commit or stash before `:reload`"),
            "expected dirty-tree error, got: {err}"
        );
        // No mutation: no copy from the archive, no new archive of the current
        // session, mode unchanged.
        let copied = std::fs::read_to_string(dir.join("specs.yaml")).unwrap();
        assert!(
            copied.contains("objectives: []"),
            "root specs.yaml must be untouched: {copied}"
        );
        let archives = std::fs::read_dir(dir.join("archive")).unwrap().count();
        assert_eq!(archives, 1, "only the pre-existing archive must remain");
        assert_eq!(
            config.conversation.read().working_mode,
            WorkingMode::Repl,
            "working mode must be unchanged"
        );

        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_choice_archive_copies_then_removes_harness_dir() {
        let root = env::temp_dir().join(format!(
            "penpen-orphan-arch-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let harness_root = root.join("harness");
        unsafe { env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let dir = harness_root.join("my-proj");
        create_dir_all(dir.join("sub")).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();
        write(dir.join("sub").join("note.txt"), "data").unwrap();

        let archives = harness_root.join("archives");
        let res = apply_orphan_session_choice_in(&archives, &dir, "my-proj", Some(0)).unwrap();
        assert!(res.is_some(), "new project flow must continue");
        assert!(!dir.exists(), "project harness directory removed");
        let entries: Vec<_> = std::fs::read_dir(&archives).unwrap().collect();
        assert_eq!(entries.len(), 1, "one archive created");
        let archived = entries[0].as_ref().unwrap().path();
        assert!(
            archived
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("my-proj-")
        );
        assert!(archived.join("specs.yaml").exists());
        assert_eq!(
            std::fs::read_to_string(archived.join("sub").join("note.txt")).unwrap(),
            "data"
        );

        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_choice_delete_removes_harness_dir_without_archive() {
        let root = env::temp_dir().join(format!(
            "penpen-orphan-del-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let harness_root = root.join("harness");
        unsafe { env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let dir = harness_root.join("my-proj");
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();

        let res = apply_orphan_session_choice_in(
            &harness_root.join("archives"),
            &dir,
            "my-proj",
            Some(1),
        )
        .unwrap();
        assert!(res.is_some());
        assert!(!dir.exists());
        assert!(
            !harness_root.join("archives").exists(),
            "no archive created"
        );

        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_choice_cancel_has_no_side_effect() {
        let root = env::temp_dir().join(format!(
            "penpen-orphan-cancel-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let harness_root = root.join("harness");
        unsafe { env::set_var("PENPEN_HARNESS_DIR", &harness_root) };
        let dir = harness_root.join("my-proj");
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();

        for choice in [Some(2), None] {
            let res = apply_orphan_session_choice_in(
                &harness_root.join("archives"),
                &dir,
                "my-proj",
                choice,
            )
            .unwrap();
            assert!(res.is_none(), "cancellation -> back to CHAT");
            assert!(dir.join("specs.yaml").exists(), "no side effect");
            assert!(!harness_root.join("archives").exists());
        }

        unsafe { env::remove_var("PENPEN_HARNESS_DIR") };
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_git_integrity_fails_without_git_dir() {
        // No `.git` -> explicit error.
        let root = env::temp_dir().join(format!(
            "penpen-gi-nogit-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let harness = root.join("harness");
        create_dir_all(&harness).unwrap();
        write(harness.join("specs.yaml"), "objectives: []\n").unwrap();

        let err = verify_git_integrity(&harness, &root.join(".git"), "penpen").unwrap_err();
        assert!(
            err.to_string().contains(".git"),
            "expected .git error, got: {err}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_git_integrity_fails_on_wrong_branch() {
        // Current branch != expected branch -> explicit error.
        let root = env::temp_dir().join(format!(
            "penpen-gi-branch-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let git_dir = root.join(".git");
        create_dir_all(&git_dir).unwrap();
        let harness = root.join("harness");
        create_dir_all(&harness).unwrap();
        write(harness.join("specs.yaml"), "objectives: []\n").unwrap();

        // Expected branch = penpen, current = main -> error.
        let err = verify_git_integrity(&harness, &git_dir, "main").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("main") && msg.contains(PENPEN_BRANCH),
            "expected branch mismatch error, got: {msg}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_git_integrity_ok_on_matching_branch() {
        // Nominal case -> Ok.
        let root = env::temp_dir().join(format!(
            "penpen-gi-ok-{}-{}",
            std::process::id(),
            timestamp()
        ));
        let _ = std::fs::remove_dir_all(&root);
        create_dir_all(&root).unwrap();
        let git_dir = root.join(".git");
        create_dir_all(&git_dir).unwrap();
        let harness = root.join("harness");
        create_dir_all(&harness).unwrap();
        write(harness.join("specs.yaml"), "objectives: []\n").unwrap();

        verify_git_integrity(&harness, &git_dir, PENPEN_BRANCH).unwrap();

        // No specs.yaml: only the presence of .git matters.
        let _ = std::fs::remove_file(harness.join("specs.yaml"));
        verify_git_integrity(&harness, &git_dir, "main").unwrap();

        let _ = std::fs::remove_dir_all(&root);
    }

    /// `is_git_dirty()` in a given repository (via `git -C`), without changing the cwd.
    fn is_git_dirty_in(repo: &Path) -> bool {
        let (ok, stdout, _) = run_command_with_output(
            "git",
            &["-C", &repo.to_string_lossy(), "status", "--porcelain"],
            None,
        )
        .unwrap();
        ok && !stdout.trim().is_empty()
    }
}
