//! The DEV orchestration harness: entering DEV mode, the Git branch it works on, the
//! phase commands, and `:reload` from an archive.

pub mod activity;
pub mod agents;
pub mod assets;
pub mod backlog;
pub mod blackboard;
pub mod close;
pub mod command_policy;
pub mod command_runner;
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

pub const PENPEN_BRANCH: &str = "penpen";

/// Shared by every test that changes the cwd, which belongs to the whole process.
#[cfg(test)]
pub static CWD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

pub fn timestamp() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H-%M-%S").to_string()
}

pub fn current_project_name() -> Result<String> {
    let pwd = env::current_dir().context("Unable to read current directory")?;
    let base = pwd.file_name().and_then(|v| v.to_str()).unwrap_or_default();
    Ok(project_name(base))
}

pub fn project_harness_dir() -> Result<PathBuf> {
    Ok(paths::harness_project_dir(&current_project_name()?))
}

pub fn archive_dir(ts: &str) -> Result<PathBuf> {
    Ok(project_harness_dir()?.join("archive").join(ts))
}

fn git_ok(args: &[&str]) -> Result<bool> {
    Ok(git(args)?.0)
}

pub fn is_git_repo() -> bool {
    git_ok(&["rev-parse", "--is-inside-work-tree"]).unwrap_or(false)
}

pub fn is_git_dirty() -> Result<bool> {
    let (ok, stdout, _) = git(&["status", "--porcelain"])?;
    Ok(ok && !stdout.trim().is_empty())
}

pub fn penpen_branch_exists() -> Result<bool> {
    git_ok(&["show-ref", "--verify", "--quiet", "refs/heads/penpen"])
}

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

/// From keywords in the summary; `feat` by default.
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

/// At most 72 characters, without splitting a word.
pub fn sanitize_commit_subject(summary: &str) -> String {
    let collapsed: String = summary.split_whitespace().collect::<Vec<_>>().join(" ");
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

pub fn angular_commit_message(commit_type: CommitType, task_id: &str, summary: &str) -> String {
    format!(
        "{}({}): {}",
        commit_type.as_str(),
        task_id,
        sanitize_commit_subject(summary)
    )
}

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

/// The current branch, or `main`/`master` when already on `penpen`.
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

/// `.git` must exist, and a resumed session must be on the `penpen` branch.
pub fn ensure_git_integrity(harness_dir: &Path) -> Result<()> {
    let current = current_branch()?;
    verify_git_integrity(harness_dir, Path::new(".git"), &current)
}

/// The inputs are injected so that tests need not change the cwd.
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

/// For a session whose repository is gone or has changed: archive it (0), delete it (1)
/// or cancel. Returns `None` to go back to CHAT, with nothing changed.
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

/// `archives_root` is injected so that tests do not touch the real `~/.config`.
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

pub enum BootstrapOutcome {
    Initialized,
    /// The usage total goes on: it must not be reset.
    Resumed,
    BackToChat,
}

/// `"{branch}|{HEAD}|{sha256(git status)}"`: what the harness left behind.
///
/// New commits on the base branch do not change it; any change in the working tree
/// does, untracked files included.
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

/// Resumes the project's session if there is one. Cancelling any question goes back to
/// CHAT, with nothing changed.
pub async fn bootstrap_dev() -> Result<BootstrapOutcome> {
    let project = current_project_name()?;
    let harness_dir = paths::harness_project_dir(&project);
    let specs_path = harness_dir.join("specs.yaml");

    if specs_path.exists() {
        if !Path::new(".git").exists() {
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
                Some(()) => {}
                None => {
                    println!("Back to CHAT mode.");
                    return Ok(BootstrapOutcome::BackToChat);
                }
            }
        } else {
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
                    Some(()) => {}
                    None => {
                        println!("Back to CHAT mode.");
                        return Ok(BootstrapOutcome::BackToChat);
                    }
                }
            } else {
                ensure_git_integrity(&harness_dir)?;
                println!(
                    "✓ Resuming the harness for project `{project}` (specs.yaml already exists)."
                );
                return Ok(BootstrapOutcome::Resumed);
            }
        }
    }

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

    // Only now: a new project had no `.git` before the steps above.
    ensure_git_integrity(&harness_dir)?;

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
                    &format!("Delete the `penpen` branch and recreate it from `{base_branch}`?"),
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

    init_blackboard(&harness_dir, &base_branch)?;
    let fingerprint = current_repo_fingerprint(&harness_dir)?;
    crate::harness::state::set_repo_fingerprint(&harness_dir, &fingerprint)?;
    println!("✓ Blackboard initialized in `{}`.", harness_dir.display());
    Ok(BootstrapOutcome::Initialized)
}

/// Unlike `exit_role()`, works on a session with messages. A role and an agent must
/// never be active together.
pub fn clear_role_for_dev(config: &AppContext) {
    let mut cfg = config.conversation.write();
    cfg.role = None;
    if let Some(session) = cfg.session.as_mut() {
        session.clear_role();
    }
}

pub fn set_dev_pilot(config: &AppContext, pilot: &str) {
    dev_state_mut(&mut config.conversation.write()).pilot = Some(pilot.to_string());
    load_pilot_agent_override(config, pilot);
}

/// Model and sampling from the user's `agents/%role%/config.yaml`, or none.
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

/// So that agents are shown live, even with `stream: false` in the config.
pub(crate) fn force_stream_in_dev(config: &AppContext) {
    let cfg = config.conversation.write();
    if cfg.working_mode.is_dev() {
        cfg.settings.run.write().stream = true;
    }
}

pub async fn enter_dev_mode(config: &AppContext) -> Result<()> {
    match bootstrap_dev().await? {
        BootstrapOutcome::Initialized => {
            config
                .conversation
                .write()
                .set_working_mode(WorkingMode::Dev)?;
            // Only pilot sessions, which live in RAM, may exist in DEV mode.
            config.conversation.write().exit_session()?;
            force_stream_in_dev(config);
            // Not when resuming, or the total would be lost on every `:dev`.
            dev_state_mut(&mut config.conversation.write()).usage =
                crate::chat::TokenUsage::default();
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
            config.conversation.write().exit_session()?;
            force_stream_in_dev(config);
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

pub fn blackboard_file_content(template_name: &str, _state: &str) -> Result<String> {
    let template = blackboard_template(template_name)
        .with_context(|| format!("Unknown blackboard template `{template_name}`"))?;
    Ok(strip_leading_delimiter(template).to_string())
}

fn strip_leading_delimiter(text: &str) -> &str {
    let trimmed = text.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---")
        && let Some(end) = rest.find("\n---")
    {
        return rest[end + 4..].trim_start_matches('\n');
    }
    trimmed
}

/// Only creates `specs.yaml` and `state.yaml`: the other files are created on entering
/// their phase, by [`ensure_blackboard_file`].
pub fn init_blackboard(dir: &Path, base_branch: &str) -> Result<()> {
    create_dir_all(dir).with_context(|| format!("Unable to create `{}`", dir.display()))?;
    create_dir_all(dir.join("explorations"))
        .with_context(|| format!("Unable to create `{}`", dir.join("explorations").display()))?;
    crate::harness::specs::ensure_specs_file(dir)?;
    crate::harness::state::update_state_typed(
        dir,
        "specs.yaml",
        &[("status", "DRAFT"), ("base_branch", base_branch)],
    )?;
    Ok(())
}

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
    let pairs: Vec<(&str, &str)> = fm
        .lines()
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim(), v.trim())))
        .collect();
    crate::harness::state::update_state_typed(dir, file, &pairs)?;
    Ok(true)
}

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

/// 0 if there is no `penpen` branch.
fn rev_list_count_beyond(repo: &Path, base: &str) -> u64 {
    let range = format!("{base}..{PENPEN_BRANCH}");
    let (ok, stdout, _) = git(&["-C", &repo.to_string_lossy(), "rev-list", "--count", &range])
        .unwrap_or((false, String::new(), String::new()));
    if !ok {
        return 0;
    }
    stdout.trim().parse::<u64>().unwrap_or(0)
}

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

pub fn apply_phase_command(phase: &str) -> Result<()> {
    let dir = project_harness_dir()?;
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
    // Coming back to the old phase later must start from a fresh session.
    if let Ok(old_phase) = crate::harness::state::current_phase(&dir)
        && let Some(name) = crate::harness::pilot_session::phase_session_name(old_phase)
    {
        let _ = crate::harness::pilot_session::delete_pilot_session(&dir, name);
        let _ = crate::harness::pilot_session::delete_subagent_sessions_for_phase(&dir, name);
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
            crate::harness::backlog::ensure_backlog_file(&dir)?;
        } else {
            ensure_blackboard_file(&dir, f)?;
        }
    }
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
            update(&specs, &[("status", "LOCKED")])?;
            update_if_exists(&dir.join("audit.md"), &[("gate", "APPROVED")])?;
            update(&dir.join("backlog.yaml"), &[("status", "DRAFT")])?;
            update_if_exists(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        "exec" => {
            // Nothing to lock: `check_exec` already requires an APPROVED backlog.
        }
        "review" => {
            update(&specs, &[("status", "LOCKED")])?;
            update(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        _ => unreachable!(),
    }
    // Wins over the phase deduced from the locks.
    crate::harness::state::set_active_phase(&dir, phase)?;
    Ok(())
}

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
    // Before any change: a dirty tree must leave everything as it was.
    if is_git_dirty()? {
        bail!("Dirty Git working tree: commit or stash before `:reload`.");
    }
    ensure_git_integrity(&dir)?;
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
    crate::harness::routing::purge_ram(config)?;
    create_dir_all(&dir)?;
    for name in crate::harness::state::BLACKBOARD_FILES {
        let from = src.join(name);
        if from.exists() {
            std::fs::copy(from, dir.join(name))
                .with_context(|| format!("Unable to copy `{name}` from archive"))?;
        }
    }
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
    config
        .conversation
        .write()
        .set_working_mode(WorkingMode::Dev)?;
    clear_role_for_dev(config);
    if let Ok(phase) = crate::harness::state::current_phase(&dir) {
        set_dev_pilot(config, phase.pilot());
    }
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
        AppContext, CWD_TEST_LOCK, CommitType, PENPEN_BRANCH, Path, PathBuf, Result, WorkingMode,
        apply_orphan_session_choice_in, bail, commit_type_for_summary, create_dir_all,
        current_repo_fingerprint, ensure_blackboard_file, init_blackboard, project_harness_dir,
        project_name, read_state_file, reload_archive, rev_list_count_beyond,
        sanitize_commit_subject, timestamp, update_state_typed, verify_git_integrity, write,
    };
    use crate::utils::run_command_with_output;

    use std::env;

    #[test]
    fn project_name_transliterates_accents() {
        assert_eq!(project_name("café"), "cafe");
        assert_eq!(project_name("Ñandú à çù"), "nandu-a-cu");
    }

    #[test]
    fn commit_type_for_summary_detects_nature_of_work() {
        assert_eq!(commit_type_for_summary("Add unit tests"), CommitType::Test);
        assert_eq!(
            commit_type_for_summary("cargo test finally passes"),
            CommitType::Test
        );
        assert_eq!(
            commit_type_for_summary("Fix the parser bug"),
            CommitType::Fix
        );
        assert_eq!(
            commit_type_for_summary("Refactor the harness module"),
            CommitType::Refactor
        );
        assert_eq!(
            commit_type_for_summary("Update the README"),
            CommitType::Docs
        );
        assert_eq!(
            commit_type_for_summary("Chore: bump dependencies"),
            CommitType::Chore
        );
        assert_eq!(
            commit_type_for_summary("Implement the --x flag"),
            CommitType::Feat
        );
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

    /// `apply_phase_command` on an explicit directory, rather than one taken from a
    /// process-wide environment variable.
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

        let harness_dir = root.join("harness");
        create_dir_all(&harness_dir).unwrap();
        write(harness_dir.join("specs.yaml"), "objectives: []\n").unwrap();
        crate::harness::state::update_state_typed(
            &harness_dir,
            "specs.yaml",
            &[("status", "DRAFT"), ("base_branch", "main")],
        )
        .unwrap();

        assert_eq!(rev_list_count_beyond(&repo, "main"), 0);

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
    fn repo_fingerprint_differs_for_different_repo_dirs() {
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

    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // the guard must span the cwd change
    async fn reload_archive_dirty_tree_aborts_before_any_mutation() {
        let root = env::temp_dir().join(format!(
            "penpen-reload-dirty-{}-{}",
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
        write(repo.join("dirty.txt"), "uncommitted").unwrap();
        assert!(is_git_dirty_in(&repo));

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
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();

        let config: AppContext = AppContext::default();
        config
            .conversation
            .write()
            .set_working_mode(WorkingMode::Repl)
            .unwrap();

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
    fn ensure_git_integrity_fails_on_wrong_branch() {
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

        let err = verify_git_integrity(&harness, &git_dir, "main").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("main") && msg.contains(PENPEN_BRANCH),
            "expected branch mismatch error, got: {msg}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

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
