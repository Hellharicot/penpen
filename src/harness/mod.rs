//! The DEV orchestration harness: entering DEV mode, the Git branch it works on, the
//! phase commands, and `:reload` from an archive.

pub mod activity;

pub mod approval;
pub mod archive;
pub mod assets;
pub mod attempts;
pub mod backlog;
pub mod blackboard;
pub mod close;
pub mod command_policy;
pub mod command_runner;
pub mod control;
pub mod delegate;
pub mod dev_state;
mod dotfiles;
pub mod edit;
pub mod folders;
pub mod gate;
pub mod inbox;
pub mod integration;
pub mod lead;
pub mod lsp;
pub mod oracle;
pub mod outline;
#[cfg(test)]
mod outline_tests;
pub mod phases;
pub mod pilot_session;
pub mod project;
mod reading_git;
pub mod repl;
pub mod routing;
pub mod run;
pub mod seen;
pub mod snapshot;
pub mod specs;
pub mod stamp;
pub mod state;
pub mod test_scope;
pub mod tester;
pub mod tools;
pub mod yaml_text;

use crate::chat::AppContext;
use crate::config::WorkingMode;
use crate::harness::archive::{
    archive_session, delete_session, list_archives, restore_session, set_aside,
};
use crate::harness::assets::blackboard_template;
use crate::harness::dev_state::{dev_state, dev_state_mut};
use crate::harness::state::{read_state_file, update_state_typed};
use crate::utils::current_branch;
use crate::utils::git;
use crate::utils::ui::{say, show};
use crate::utils::{CODE_NEEDS_TERMINAL, IS_STDIN_TERMINAL, confirm, select_menu};

use anyhow::{Context, Result, bail};
use std::env;
use std::fs::{create_dir_all, write};
use std::path::{Path, PathBuf};

/// The work branch of a feature is `penpen/` and the branch it comes from, such as
/// `penpen/main`: instances that start from different branches do not meet.
pub const WORKBENCH_PREFIX: &str = "penpen/";

/// The work branch of the features that start from `parent`.
pub fn workbench_branch(parent: &str) -> String {
    format!("{WORKBENCH_PREFIX}{parent}")
}

/// The branch that `branch` works for, when it is a work branch.
pub fn parent_of_workbench(branch: &str) -> Option<&str> {
    branch
        .strip_prefix(WORKBENCH_PREFIX)
        .filter(|v| !v.is_empty())
}

/// Shared by every test that changes the cwd, which belongs to the whole process.
#[cfg(test)]
pub static CWD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub use self::project::project_harness_dir;

pub fn timestamp() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H-%M-%S").to_string()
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

pub fn workbench_exists(parent: &str) -> Result<bool> {
    let name = format!("refs/heads/{}", workbench_branch(parent));
    git_ok(&["show-ref", "--verify", "--quiet", &name])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitType {
    Feat,
    Fix,
    Refactor,
    Perf,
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
            CommitType::Perf => "perf",
            CommitType::Test => "test",
            CommitType::Docs => "docs",
            CommitType::Chore => "chore",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        let types = [
            Self::Feat,
            Self::Fix,
            Self::Refactor,
            Self::Perf,
            Self::Test,
            Self::Docs,
            Self::Chore,
        ];
        match types.into_iter().find(|v| v.as_str() == value) {
            Some(commit_type) => Ok(commit_type),
            None => bail!("`type` must be {}", types.map(|v| v.as_str()).join(", ")),
        }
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
    let Some((end, _)) = trimmed.char_indices().nth(MAX) else {
        return trimmed.to_string();
    };
    let cut = &trimmed[..end];
    match cut.rfind(' ') {
        Some(idx) if idx > 0 => cut[..idx].to_string(),
        _ => cut.to_string(),
    }
}

/// `type(scope): summary`, or `type: summary` without a scope, as Conventional Commits say.
pub fn conventional_subject(commit_type: CommitType, scope: &str, summary: &str) -> String {
    let summary = sanitize_commit_subject(summary);
    match scope.trim() {
        "" => format!("{}: {summary}", commit_type.as_str()),
        scope => format!("{}({scope}): {summary}", commit_type.as_str()),
    }
}

const GITIGNORE: &str = "/target/\nnode_modules/\n__pycache__/\n.venv/\n.env\n";

/// Without one, what a build produces would be committed with the tasks. Nothing is done
/// without the user: `ask` gets the question. Returns whether the file was created.
fn ensure_gitignore(repo: &Path, ask: &dyn Fn(&str) -> bool) -> Result<bool> {
    let path = repo.join(".gitignore");
    if path.exists() {
        return Ok(false);
    }
    let listed = GITIGNORE.lines().collect::<Vec<_>>().join(" ");
    let question = format!(
        "There is no `.gitignore`: what builds produce would be committed with the tasks. \
         Create one with {listed}?"
    );
    if !ask(&question) {
        return Ok(false);
    }
    std::fs::write(&path, GITIGNORE)
        .with_context(|| format!("Unable to create `{}`", path.display()))?;
    let repo = repo.to_string_lossy();
    // Committed before there was a `.gitignore`.
    let (_, tracked, _) = git(&["-C", &repo, "ls-files", "-ci", "--exclude-standard"])?;
    let folders: Vec<&str> = ["target", "node_modules", "__pycache__", ".venv"]
        .into_iter()
        .filter(|folder| {
            let mut files = tracked.lines();
            files.any(|v| v.split('/').any(|part| part == *folder))
        })
        .collect();
    if folders.is_empty() {
        return Ok(true);
    }
    let question = format!(
        "Git tracks files in {}, which it will now ignore. Stop tracking them? They stay on \
         disk.",
        folders.join(", ")
    );
    if ask(&question) {
        for folder in folders {
            let pattern = format!(":(glob)**/{folder}/**");
            git(&["-C", &repo, "rm", "-r", "-q", "--cached", "--", &pattern])?;
        }
    }
    Ok(true)
}

fn repo_root() -> Result<PathBuf> {
    let (ok, root, stderr) = git(&["rev-parse", "--show-toplevel"])?;
    if !ok {
        bail!("Not in a Git repository: {}", stderr.trim());
    }
    Ok(PathBuf::from(root.trim()))
}

/// The commit of a task, on the work branch: the type that the developer gave, the scope
/// of its deliverable, and the signature. The body is optional.
pub fn git_commit_task(
    dir: &Path,
    task_id: &str,
    commit_type: CommitType,
    title: &str,
    body: &str,
) -> Result<bool> {
    if !is_git_dirty()? {
        return Ok(false);
    }
    let root = repo_root()?;
    if root.join(project::PRIVATE_FOLDER).exists() {
        project::keep_out_of_git(&root)?;
    }
    let task = crate::harness::backlog::read_task(dir, task_id)?;
    git(&["add", "-A"])?;
    let subject = conventional_subject(commit_type, &task_scope(dir, &task), title);
    let body = textwrap::fill(body.trim(), 72);
    let message = crate::harness::stamp::task_stamp(&task).sign(&body);
    let (ok, _, stderr) = git(&["commit", "-m", &subject, "-m", &message])?;
    if !ok {
        bail!("Automatic commit `{subject}` failed: {stderr}");
    }
    Ok(true)
}

/// The scope of the deliverable of `task`, for its commits.
pub fn task_scope(dir: &Path, task: &crate::harness::backlog::BacklogTask) -> String {
    let deliverables = crate::harness::backlog::load_deliverables(dir).unwrap_or_default();
    let found = deliverables.into_iter().find(|d| d.id == task.deliverable);
    found.map(|d| d.scope).unwrap_or_default()
}

/// What an agent must not move: the branch of the user, until they accept the review, and
/// the branch the harness works on.
pub struct BranchGuard {
    repo: String,
    base: String,
    commit: String,
}

impl BranchGuard {
    /// `None` outside a session on the work branch of `base`.
    pub fn new(repo: &Path, base: &str) -> Option<Self> {
        let repo = repo.to_string_lossy().into_owned();
        let is_on_workbench = branch_of(&repo).is_some_and(|v| v == workbench_branch(base));
        let commit = commit_of(&repo, base)?;
        is_on_workbench.then(|| Self {
            repo,
            base: base.to_string(),
            commit,
        })
    }

    /// Puts the branches back. Returns what was wrong, if anything.
    pub fn restore(&self) -> Result<Option<String>> {
        let mut problems = vec![];
        let workbench = workbench_branch(&self.base);
        if branch_of(&self.repo).is_none_or(|v| v != workbench) {
            let (ok, _, stderr) = git(&["-C", &self.repo, "checkout", "-q", &workbench])?;
            if !ok {
                bail!("The command left `{workbench}`: {}", stderr.trim());
            }
            problems.push(format!("the repository must stay on `{workbench}`"));
        }
        let commit = commit_of(&self.repo, &self.base);
        if commit.as_ref() != Some(&self.commit) {
            let name = format!("refs/heads/{}", self.base);
            let (ok, _, stderr) = git(&["-C", &self.repo, "update-ref", &name, &self.commit])?;
            if !ok {
                bail!("Unable to put `{}` back: {}", self.base, stderr.trim());
            }
            problems.push(format!(
                "`{}` belongs to the user until they accept the review (it was moved to {})",
                self.base,
                commit.map_or("nothing".to_string(), |v| v.chars().take(7).collect())
            ));
        }
        let problem = problems.join(", and ");
        Ok((!problem.is_empty()).then(|| format!("put back as before: {problem}")))
    }
}

fn branch_of(repo: &str) -> Option<String> {
    let (ok, name, _) = git(&["-C", repo, "symbolic-ref", "-q", "--short", "HEAD"]).ok()?;
    ok.then(|| name.trim().to_string())
}

fn commit_of(repo: &str, branch: &str) -> Option<String> {
    let name = format!("refs/heads/{branch}");
    let (ok, commit, _) = git(&["-C", repo, "rev-parse", "-q", "--verify", &name]).ok()?;
    ok.then(|| commit.trim().to_string())
}

/// The branch that the work comes from, or will: the current one, or the one that the
/// current work branch is for.
pub fn determine_base_branch() -> Result<String> {
    let current = current_branch()?;
    if let Some(parent) = parent_of_workbench(&current) {
        return Ok(parent.to_string());
    }
    if !current.is_empty() {
        return Ok(current);
    }
    let (_, names, _) = git(&["branch", "--format=%(refname:short)"])?;
    // A detached HEAD is listed too, in parentheses.
    let is_other = |v: &&str| parent_of_workbench(v).is_none() && !v.starts_with('(');
    let mut names: Vec<String> = names.lines().filter(is_other).map(str::to_string).collect();
    let picked = match names.len() {
        0 => None,
        1 => Some(0),
        _ if !*IS_STDIN_TERMINAL => None,
        _ => select_menu(
            "Which branch does the work start from, and go back to?",
            names.clone(),
        ),
    };
    match picked {
        Some(index) => Ok(names.swap_remove(index)),
        None => bail!("Open the branch to work from, then start CODE mode again"),
    }
}

/// From the current branch, which is `parent`.
pub fn create_workbench(parent: &str) -> Result<()> {
    let workbench = workbench_branch(parent);
    let (is_ok, _, error) = git(&["checkout", "-b", &workbench])?;
    if !is_ok {
        bail!("Unable to create `{workbench}`: {}", error.trim());
    }
    Ok(())
}

/// `.git` must exist, and a resumed session must be on its work branch.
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
    let parent = crate::harness::state::spec_state(harness_dir)
        .ok()
        .and_then(|v| v.base_branch)
        .unwrap_or_default();
    let expected = workbench_branch(&parent);
    if specs.exists() && current != expected {
        bail!(
            "Current branch `{current}` != expected branch `{expected}` (harness resume, `specs.yaml` present in `{}`): resume refused to avoid any change on the wrong branch.",
            harness_dir.display()
        );
    }
    Ok(())
}

/// For a session whose repository is gone or has changed: archive it (0), delete it (1)
/// or cancel. Returns `None` to go back to CHAT, with nothing changed.
fn apply_orphan_session_choice(harness_dir: &Path, choice: Option<usize>) -> Result<Option<()>> {
    match choice {
        Some(0) => {
            let archive = archive_session(harness_dir, &timestamp())?;
            say!(Done, "Session archived in `{}`.", archive.display());
            Ok(Some(()))
        }
        Some(1) => {
            delete_session(harness_dir)?;
            say!(Done, "Session deleted.");
            Ok(Some(()))
        }
        _ => Ok(None),
    }
}

/// Remembers how the harness leaves the repository, to recognize it on resume. To be
/// called whenever control goes back to the user: the agents commit and edit files.
pub fn record_repo_state() {
    if let Ok(dir) = project_harness_dir()
        && dir.join("specs.yaml").exists()
        && let Ok(fingerprint) = current_repo_fingerprint(&dir)
    {
        let _ = crate::harness::state::set_repo_fingerprint(&dir, &fingerprint);
    }
}

fn remember_repo(dir: &Path) -> Result<()> {
    let fingerprint = current_repo_fingerprint(dir)?;
    crate::harness::state::set_repo_fingerprint(dir, &fingerprint)
}

/// The user knows that the changes are fine.
fn resume_changed_repo(harness_dir: &Path) -> Result<()> {
    let parent = crate::harness::close::parent_branch(harness_dir)?;
    if current_branch()? != workbench_branch(&parent) {
        checkout_workbench(&parent)?;
    }
    ensure_git_integrity(harness_dir)?;
    record_repo_state();
    Ok(())
}

pub fn checkout_workbench(parent: &str) -> Result<()> {
    let workbench = workbench_branch(parent);
    let (ok, _, stderr) = git(&["checkout", &workbench])?;
    if !ok {
        bail!("Unable to switch to `{workbench}`: {}", stderr.trim());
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
    project::check_at_root()?;
    let root = project::project_root()?;
    if root.join(project::PRIVATE_FOLDER).exists() {
        // Before anything is committed.
        project::keep_out_of_git(&root)?;
    }
    let project = root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let harness_dir = project_harness_dir()?;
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
                select_menu(
                    "The project's `.git` directory is gone: the harness session is orphan. What do you want to do?",
                    options,
                ),
            )? {
                Some(()) => {}
                None => {
                    show!("Back to CHAT mode.");
                    return Ok(BootstrapOutcome::BackToChat);
                }
            }
        } else {
            let saved = crate::harness::state::repo_fingerprint(&harness_dir);
            let current = current_repo_fingerprint(&harness_dir)?;
            if crate::harness::state::repo_changed(saved.as_deref(), &current) {
                let options = vec![
                    "Resume it anyway, on the `penpen` branch".to_string(),
                    "Archive it and start from scratch".to_string(),
                    "Delete it and start from scratch".to_string(),
                    "Cancel".to_string(),
                ];
                let choice = select_menu(
                    "The repository has changed since the harness session was left. What do you want to do?",
                    options,
                );
                if choice == Some(0) {
                    resume_changed_repo(&harness_dir)?;
                    say!(Done, "Resuming the harness for project `{project}`.");
                    return Ok(BootstrapOutcome::Resumed);
                }
                let choice = choice.map(|v| v - 1);
                if apply_orphan_session_choice(&harness_dir, choice)?.is_none() {
                    show!("Back to CHAT mode.");
                    return Ok(BootstrapOutcome::BackToChat);
                }
            } else {
                ensure_git_integrity(&harness_dir)?;
                say!(
                    Done,
                    "Resuming the harness for project `{project}` (specs.yaml already exists)."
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
            show!("Back to CHAT mode.");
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
                show!("Back to CHAT mode.");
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
                show!("Back to CHAT mode.");
                return Ok(BootstrapOutcome::BackToChat);
            }
        }
    }

    // Only now: a new project had no `.git` before the steps above.
    ensure_git_integrity(&harness_dir)?;

    let base_branch = determine_base_branch()?;
    let workbench = workbench_branch(&base_branch);
    if workbench_exists(&base_branch)? {
        let options = vec![
            format!("Resume on `{workbench}`"),
            format!("Delete `{workbench}` and start clean from {base_branch}"),
            "Cancel and go back to :chat mode".to_string(),
        ];
        match select_menu(&format!("`{workbench}` already exists:"), options) {
            Some(0) => checkout_workbench(&base_branch)?,
            Some(1) => {
                match confirm(
                    &format!("Delete `{workbench}` and recreate it from `{base_branch}`?"),
                    false,
                ) {
                    Some(true) => {
                        git(&["checkout", &base_branch])?;
                        git(&["branch", "-D", &workbench])?;
                        create_workbench(&base_branch)?;
                    }
                    _ => {
                        show!("Back to CHAT mode.");
                        return Ok(BootstrapOutcome::BackToChat);
                    }
                }
            }
            _ => {
                show!("Back to CHAT mode.");
                return Ok(BootstrapOutcome::BackToChat);
            }
        }
    } else {
        create_workbench(&base_branch)?;
    }

    let ask = |question: &str| confirm(question, true) == Some(true);
    if ensure_gitignore(&repo_root()?, &ask)? {
        git(&["add", "-A"])?;
        let stamp = crate::harness::stamp::Stamp {
            ai: "none".to_string(),
            human: "asked for it".to_string(),
        };
        let message = stamp.sign("So that what builds produce is not committed.");
        git(&["commit", "-m", "chore: add .gitignore", "-m", &message])?;
        say!(
            Done,
            "`.gitignore` created, so that build files are not committed."
        );
    }
    init_blackboard(&harness_dir, &base_branch)?;
    let fingerprint = current_repo_fingerprint(&harness_dir)?;
    crate::harness::state::set_repo_fingerprint(&harness_dir, &fingerprint)?;
    say!(
        Done,
        "Blackboard initialized in `{}`.",
        harness_dir.display()
    );
    Ok(BootstrapOutcome::Initialized)
}

/// Unlike `exit_agent()`, works on a session with messages: in CODE mode, only the agents
/// of the harness talk.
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

/// The model and sampling of the front matter of `agents/%role%.md`, or none. Its prompt is
/// ignored: the mission of each agent is built in.
pub fn load_pilot_agent_override(config: &AppContext, pilot: &str) {
    use crate::chat::RoleLike;
    let path = crate::config::paths::agent_file(pilot);
    let agent = std::fs::read_to_string(path)
        .ok()
        .map(|text| crate::chat::Role::new(pilot, &text));
    let mut cfg = config.conversation.write();
    let state = dev_state_mut(&mut cfg);
    state.pilot_model = agent.as_ref().and_then(|v| v.model_id().map(Into::into));
    state.pilot_temperature = agent.as_ref().and_then(|v| v.temperature());
    state.pilot_top_p = agent.as_ref().and_then(|v| v.top_p());
}

/// So that agents are shown live, even with `stream: false` in the config.
pub(crate) fn force_stream_in_dev(config: &AppContext) {
    let cfg = config.conversation.write();
    if cfg.working_mode.is_dev() {
        cfg.settings.run.write().stream = true;
    }
}

/// For a new blackboard. Not when resuming, or the total would be lost on every `:dev`.
fn start_afresh(config: &AppContext) {
    force_stream_in_dev(config);
    clear_role_for_dev(config);
    // Last, as the functions above take the same lock.
    let mut conversation = config.conversation.write();
    dev_state_mut(&mut conversation).usage = crate::chat::TokenUsage::default();
    conversation.forget_turn();
}

/// The total of the session goes on after a restart.
fn restore_usage(config: &AppContext, dir: &Path) {
    let logged = crate::harness::activity::total_usage(dir);
    let mut conversation = config.conversation.write();
    let usage = &mut dev_state_mut(&mut conversation).usage;
    // The log may be disabled, or know less than this process.
    if logged.input_tokens > usage.input_tokens {
        *usage = logged;
    }
}

pub async fn enter_dev_mode(config: &AppContext) -> Result<()> {
    if !*IS_STDIN_TERMINAL {
        bail!("{CODE_NEEDS_TERMINAL}");
    }
    let outcome = bootstrap_dev().await?;
    if !matches!(outcome, BootstrapOutcome::BackToChat) {
        // Before the mode changes, as the user may cancel.
        check_blackboard(&project_harness_dir()?)?;
    }
    match outcome {
        BootstrapOutcome::Initialized => {
            config
                .conversation
                .write()
                .set_working_mode(WorkingMode::Dev)?;
            // Only pilot sessions, which live in RAM, may exist in DEV mode.
            config.conversation.write().exit_session()?;
            start_afresh(config);
            let dir = crate::harness::project_harness_dir()?;
            let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
            let phase = crate::harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())
                .unwrap_or(crate::harness::state::Phase::Phase1Spec);
            set_dev_pilot(config, phase.pilot());
            load_pilot_agent_override(config, phase.pilot());
            if phase == crate::harness::state::Phase::Phase1Spec {
                say!(Done, "CODE mode active. Phase 1 (Spec) started.");
            } else {
                say!(
                    Done,
                    "CODE mode active. Resuming phase {} — pilot {}.",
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
            restore_usage(config, &dir);
            let dev_pilot = dev_state(&config.conversation.read()).pilot.clone();
            let phase = crate::harness::state::current_phase_with_pilot(&dir, dev_pilot.as_deref())
                .unwrap_or(crate::harness::state::Phase::Phase1Spec);
            set_dev_pilot(config, phase.pilot());
            load_pilot_agent_override(config, phase.pilot());
            say!(
                Done,
                "CODE mode active. Resuming phase {} — pilot {}.",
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
    if let Some(root) = project::root_of(dir) {
        project::keep_out_of_git(root)?;
    }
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
            "From `specs.yaml` (`LOCKED`) and `architecture.md` on the blackboard, cut the work into deliverables (`add_deliverable`), have the `T-x` tasks of each one produced in `backlog.yaml` (via `dispatch_backlogger`, one deliverable per call), and validate the coverage of the `specs.yaml` objectives before `finish_backlog` (which requires `architecture: APPROVED` + `specs: LOCKED` + `gate: APPROVED` or `SKIPPED` + a complete plan to move to Phase 4)."
        }
        "exec" => {
            "From `backlog.yaml` (`APPROVED`) on the blackboard, run the `pending` tasks in order via `%dev%` until the backlog is exhausted."
        }
        "review" => {
            "From `specs.yaml` and the diff of the work branch, assess compliance and give your verdict in `review.md`."
        }
        _ => "",
    }
}

/// 0 if there is no work branch.
fn rev_list_count_beyond(repo: &Path, base: &str) -> u64 {
    let range = format!("{base}..{}", workbench_branch(base));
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

/// The user decides for the files changed outside the harness: an agent may have done it.
/// Returns whether all the locks are still there. Only an explicit no unlocks: when the user
/// cancels, or cannot be asked, nothing changes.
pub fn check_blackboard(dir: &Path) -> Result<bool> {
    check_blackboard_with(dir, |question| match *IS_STDIN_TERMINAL {
        true => confirm(question, true),
        false => None,
    })
}

fn check_blackboard_with(dir: &Path, ask: impl Fn(&str) -> Option<bool>) -> Result<bool> {
    let mut is_intact = true;
    for file in crate::harness::state::changed_files(dir)? {
        match ask(&format!(
            "`{file}` was changed outside PenPen. Keep the change?"
        )) {
            Some(true) => crate::harness::state::record_checksum(dir, &file)?,
            Some(false) => {
                crate::harness::state::unlock_file(dir, &file)?;
                say!(
                    Warning,
                    "`{file}` is unlocked: its phase has to be validated again."
                );
                is_intact = false;
            }
            None => bail!(
                "`{file}` was changed outside PenPen, and you did not say whether to keep the \
                 change. Its lock is as it was, and nothing goes on until you answer"
            ),
        }
    }
    Ok(is_intact)
}

pub fn apply_phase_command(phase: &str) -> Result<()> {
    let dir = project_harness_dir()?;
    check_blackboard(&dir)?;
    let specs = dir.join("specs.yaml");
    if !specs.exists() {
        bail!(
            "Blackboard not initialized (`{}` missing). Enter CODE mode first.",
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
        // Each deliverable has its own, made as it is built.
        "exec" => &[],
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
            // Also without the file: a skip is only in `state.yaml`.
            update(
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
            // Without a verdict on these specs, any `audit.md` is of earlier ones.
            let audit = crate::harness::state::audit_state(&dir)?;
            let has_verdict = audit.verdict.is_some_and(|v| v != state::Verdict::Pending);
            let gate = match audit.gate {
                Some(state::Gate::Approved | state::Gate::Skipped) => None,
                _ if has_verdict && dir.join("audit.md").exists() => Some("APPROVED"),
                _ => Some("SKIPPED"),
            };
            if let Some(gate) = gate {
                update(&dir.join("audit.md"), &[("gate", gate)])?;
            }
            update(&dir.join("backlog.yaml"), &[("status", "DRAFT")])?;
            update_if_exists(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        // `check_exec` already requires an APPROVED backlog. A finished deliverable keeps
        // its summary.
        "exec" => {}
        "review" => {
            update(&specs, &[("status", "LOCKED")])?;
            update(&dir.join("review.md"), &[("verdict", "PENDING")])?;
        }
        _ => unreachable!(),
    }
    // Each review has its own tests.
    crate::harness::state::set_tester_ran_tests(&dir, false)?;
    // Wins over the phase deduced from the locks.
    crate::harness::state::set_active_phase(&dir, phase)?;
    Ok(())
}

/// The branch may have been made again since, for another feature.
fn has_work_of(archive: &Path) -> Result<bool> {
    let saved = crate::harness::state::repo_fingerprint(archive);
    let Some(commit) = saved.as_deref().and_then(|v| v.split('|').nth(1)) else {
        return Ok(true);
    };
    let parent = crate::harness::close::parent_branch(archive)?;
    git_ok(&[
        "merge-base",
        "--is-ancestor",
        commit,
        &workbench_branch(&parent),
    ])
}

pub async fn reload_archive(config: &AppContext, name: Option<&str>) -> Result<()> {
    project::check_at_root()?;
    let root = project::project_root()?;
    project::check_private_folder(&root)?;
    let dir = project_harness_dir()?;
    let mut archives = list_archives()?;
    if archives.is_empty() {
        bail!("No archived session for this project.");
    }
    let index = match name {
        Some(name) => archives.iter().position(|v| v.name == name),
        None => {
            let labels = archives
                .iter()
                .map(|v| format!("{}  {}", v.name, v.description()))
                .collect();
            match select_menu("Available archives:", labels) {
                Some(i) => Some(i),
                None => bail!("Reload cancelled."),
            }
        }
    };
    let Some(index) = index else {
        bail!("Unknown archive `{}`.", name.unwrap_or_default());
    };
    let archive = archives.swap_remove(index);
    // Before any change: a failed reload must leave everything as it was.
    if is_git_dirty()? {
        bail!("Dirty Git working tree: commit or stash before `:reload`.");
    }
    let parent = crate::harness::close::parent_branch(&archive.path)?;
    let workbench = workbench_branch(&parent);
    if !workbench_exists(&parent)? {
        bail!(
            "`{workbench}` no longer exists: the work of this archive is gone, so it cannot be resumed."
        );
    }
    if !has_work_of(&archive.path)? {
        bail!("The work of this archive is not in `{workbench}` anymore, so it cannot be resumed.");
    }
    if dir.join("specs.yaml").exists() {
        let question = format!(
            "A session is in progress. Archive it and reload `{}`?",
            archive.name
        );
        if confirm(&question, true) != Some(true) {
            bail!("Reload cancelled.");
        }
    }
    checkout_workbench(&parent)?;
    if dir.join("specs.yaml").exists() {
        let archived = archive_session(&dir, &timestamp())?;
        say!(
            Done,
            "Current session archived in `{}`.",
            archived.display()
        );
    } else if dir.exists() {
        // Leftovers would mix with the archive.
        set_aside(&dir, &timestamp())?;
    }
    project::keep_out_of_git(&root)?;
    create_dir_all(&dir)?;
    crate::harness::routing::purge_ram(config)?;
    restore_session(&archive.path, &dir)?;
    record_repo_state();
    crate::harness::activity::log_event(
        &config.settings.harness,
        "",
        "reload",
        "",
        &format!("resumed from archive `{}`", archive.name),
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
    force_stream_in_dev(config);
    {
        // Those of the archive, which may be less.
        let mut conversation = config.conversation.write();
        dev_state_mut(&mut conversation).usage = Default::default();
        conversation.forget_turn();
    }
    restore_usage(config, &dir);
    let phase = crate::harness::state::current_phase(&dir)?;
    set_dev_pilot(config, phase.pilot());
    say!(
        Done,
        "Resumed from archive `{}` (branch `{workbench}`): {}, pilot {}.",
        archive.name,
        phase.as_str(),
        phase.pilot()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AppContext, CWD_TEST_LOCK, Path, PathBuf, Result, WorkingMode, apply_orphan_session_choice,
        bail, create_dir_all, current_repo_fingerprint, ensure_blackboard_file, init_blackboard,
        project_harness_dir, read_state_file, reload_archive, rev_list_count_beyond,
        sanitize_commit_subject, timestamp, update_state_typed, verify_git_integrity, write,
    };
    const PENPEN_BRANCH: &str = "penpen/main";
    use crate::utils::run_command_with_output;

    use std::env;

    #[test]
    fn sanitize_commit_subject_collapses_and_truncates() {
        assert_eq!(sanitize_commit_subject("  line1\n  line2  "), "line1 line2");
        assert_eq!(sanitize_commit_subject("   "), "task completed");
        let long = "a ".repeat(100);
        let s = sanitize_commit_subject(&long);
        assert!(s.len() <= 72, "subject truncated to 72: {s:?}");
        assert!(!s.ends_with(' '), "no trailing space: {s:?}");
        let accented = format!("{} and more", "é".repeat(72));
        assert_eq!(sanitize_commit_subject(&accented), "é".repeat(72));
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
            "exec" => &[],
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
            "spec must be LOCKED after the plan: {spec_fm:?}"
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

        apply_phase_command_in(&dir, "review").unwrap();
        assert!(
            dir.join("review.md").exists(),
            "review.md created in Phase 5"
        );
        let spec_fm = read_state_file(&dir, "specs.yaml").unwrap();
        assert!(
            spec_fm.contains(&("status".to_string(), "LOCKED".to_string())),
            "spec must stay LOCKED after the review: {spec_fm:?}"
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
            "deliverables: []\n",
        )
        .unwrap();
        write(archive.join("state.yaml"), "specs:\n  status: DRAFT\n").unwrap();
        create_dir_all(&dir).unwrap();
        write(dir.join("specs.yaml"), "objectives: []\n").unwrap();
        crate::harness::project::keep_out_of_git(&repo).unwrap();
        assert!(
            is_git_dirty_in(&repo),
            "the change of the user is still seen"
        );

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

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_an_explicit_no_unlocks_a_changed_document() {
        use crate::harness::state::{Status, record_checksum, spec_state};
        for (answer, expected) in [
            (Some(true), Status::Locked),
            (Some(false), Status::Draft),
            (None, Status::Locked),
        ] {
            let dir =
                env::temp_dir().join(format!("penpen-keep-{answer:?}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            init_blackboard(&dir, "main").unwrap();
            update_state_typed(&dir, "specs.yaml", &[("status", "LOCKED")]).unwrap();
            record_checksum(&dir, "specs.yaml").unwrap();
            write(dir.join("specs.yaml"), "objectives: []\n# changed\n").unwrap();

            let checked = super::check_blackboard_with(&dir, |_| answer);
            assert_eq!(
                spec_state(&dir).unwrap().status,
                Some(expected),
                "{answer:?}"
            );
            assert_eq!(checked.ok(), answer, "{answer:?}");
            let asks_again = !crate::harness::state::changed_files(&dir)
                .unwrap()
                .is_empty();
            assert_eq!(asks_again, answer.is_none(), "{answer:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn an_orphan_session_is_archived_deleted_or_left_alone() {
        for (choice, goes_on) in [
            (Some(0), true),
            (Some(1), true),
            (Some(2), false),
            (None, false),
        ] {
            let dir =
                env::temp_dir().join(format!("penpen-orphan-{choice:?}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            create_dir_all(dir.join("archive/older")).unwrap();
            write(dir.join("specs.yaml"), "objectives: []\n").unwrap();
            let result = apply_orphan_session_choice(&dir, choice).unwrap();
            assert_eq!(result.is_some(), goes_on, "{choice:?}");
            assert_eq!(dir.join("specs.yaml").exists(), !goes_on, "{choice:?}");
            let archives = std::fs::read_dir(dir.join("archive")).unwrap().count();
            assert_eq!(
                archives,
                if choice == Some(0) { 2 } else { 1 },
                "{choice:?}"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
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
        let state = "specs:\n  status: DRAFT\n  base_branch: main\n";
        write(harness.join("state.yaml"), state).unwrap();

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

    #[test]
    fn a_gitignore_is_created_and_build_files_are_no_longer_tracked() {
        let repo = env::temp_dir().join(format!("penpen-gitignore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        create_dir_all(repo.join("target/debug")).unwrap();
        write(repo.join("target/debug/app"), "binary").unwrap();
        write(repo.join("main.rs"), "fn main() {}").unwrap();
        let path = repo.to_string_lossy().into_owned();
        let git_in = |args: &[&str]| {
            let args = [&["-C", &path], args].concat();
            run_command_with_output("git", &args, None).unwrap().1
        };
        git_in(&["init", "-q"]);
        git_in(&["add", "-A"]);
        let no = |_: &str| false;
        assert!(!super::ensure_gitignore(&repo, &no).unwrap());
        assert!(!repo.join(".gitignore").exists());
        let yes = |_: &str| true;
        assert!(super::ensure_gitignore(&repo, &yes).unwrap());
        git_in(&["add", "-A"]);
        assert_eq!(git_in(&["ls-files"]), ".gitignore\nmain.rs\n");
        assert!(repo.join("target/debug/app").exists());
        write(repo.join(".gitignore"), "mine").unwrap();
        assert!(!super::ensure_gitignore(&repo, &yes).unwrap());
        assert_eq!(
            std::fs::read_to_string(repo.join(".gitignore")).unwrap(),
            "mine"
        );
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn an_agent_cannot_move_the_branch_of_the_user() {
        let repo = env::temp_dir().join(format!("penpen-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        create_dir_all(&repo).unwrap();
        let path = repo.to_string_lossy().into_owned();
        let git_in = |args: &[&str]| {
            let args = [&["-C", &path], args].concat();
            run_command_with_output("git", &args, None).unwrap().1
        };
        let commit = |message: &str| {
            let user = ["-c", "user.name=t", "-c", "user.email=t@t"];
            git_in(&[&user[..], &["commit", "-q", "--allow-empty", "-m", message]].concat());
        };
        git_in(&["init", "-q", "-b", "main"]);
        commit("base");
        assert!(super::BranchGuard::new(&repo, "main").is_none());
        git_in(&["switch", "-q", "-c", PENPEN_BRANCH]);
        commit("work");
        let base = git_in(&["rev-parse", "main"]);
        let guard = super::BranchGuard::new(&repo, "main").unwrap();
        assert_eq!(guard.restore().unwrap(), None);
        for attack in [
            &["branch", "-f", "main", PENPEN_BRANCH][..],
            &["branch", "-D", "main"],
            &["checkout", "-q", "-B", "main"],
            &["switch", "-q", "--detach"],
        ] {
            git_in(attack);
            assert!(guard.restore().unwrap().is_some(), "{attack:?}");
            assert_eq!(git_in(&["rev-parse", "main"]), base, "{attack:?}");
            assert_eq!(git_in(&["branch", "--show-current"]).trim(), PENPEN_BRANCH);
        }
        // Its own branch is its own business.
        commit("more work");
        assert_eq!(guard.restore().unwrap(), None);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn a_new_blackboard_starts_from_zero_without_blocking() {
        let config = crate::chat::AppContext::default();
        {
            let mut conversation = config.conversation.write();
            let usage = crate::chat::TokenUsage {
                input_tokens: 5,
                ..Default::default()
            };
            super::dev_state_mut(&mut conversation).usage = usage.clone();
            conversation.last_turn_usage = Some(usage);
        }
        let (done, is_done) = std::sync::mpsc::channel();
        let shared = config.clone();
        std::thread::spawn(move || {
            super::start_afresh(&shared);
            let _ = done.send(());
        });
        let result = is_done.recv_timeout(std::time::Duration::from_secs(5));
        assert!(result.is_ok(), "it waits for a lock that it holds");
        let conversation = config.conversation.read();
        assert_eq!(super::dev_state(&conversation).usage.input_tokens, 0);
        assert!(conversation.last_turn_usage.is_none());
    }
}
