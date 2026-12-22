//! Entering CODE mode: a new session, or the one the project already has.
use crate::chat::AppContext;
use crate::config::WorkingMode;
use crate::harness::board::setup::ensure_git_integrity;
use crate::harness::board::setup::init_blackboard;
use crate::harness::board::setup::record_repo_state;
use crate::harness::flow::dev_state::dev_state_mut;
use crate::harness::flow::gate::check_blackboard;
use crate::harness::flow::pilot::clear_role_for_dev;
use crate::harness::flow::pilot::force_stream_in_dev;
use crate::harness::flow::pilot::set_dev_pilot;
use crate::harness::flow::pilot::start_afresh;
use crate::harness::workspace::archive::archive_session;
use crate::harness::workspace::archive::delete_session;
use crate::harness::workspace::git::checkout_workbench;
use crate::harness::workspace::git::create_workbench;
use crate::harness::workspace::git::determine_base_branch;
use crate::harness::workspace::git::ensure_gitignore;
use crate::harness::workspace::git::is_git_dirty;
use crate::harness::workspace::git::is_git_repo;
use crate::harness::workspace::git::repo_fingerprint;
use crate::harness::workspace::git::repo_root;
use crate::harness::workspace::git::workbench_branch;
use crate::harness::workspace::git::workbench_exists;
use crate::harness::workspace::project;
use crate::harness::workspace::project::project_harness_dir;
use crate::utils::CODE_NEEDS_TERMINAL;
use crate::utils::IS_STDIN_TERMINAL;
use crate::utils::confirm;
use crate::utils::current_branch;
use crate::utils::git;
use crate::utils::select_menu;
use crate::utils::timestamp;
use crate::utils::ui::say;
use crate::utils::ui::show;
use anyhow::Result;
use anyhow::bail;
use std::env;
use std::path::Path;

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
            let dir = crate::harness::workspace::project::project_harness_dir()?;
            let _ = dir;
            // The Design lane always talks to `_specifier`; Plan and Build run in their own lanes.
            set_dev_pilot(config, "_specifier");
            say!(Done, "CODE mode active. Phase 1 (Spec) started.");
            if let Some(msg) = config.settings.harness.read().merge_review_warning() {
                say!(Warning, "{msg}");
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
            let dir = crate::harness::workspace::project::project_harness_dir()?;
            restore_usage(config, &dir);
            set_dev_pilot(config, "_specifier");
            say!(Done, "CODE mode active. Design lane ready (_specifier).");
            if let Some(msg) = config.settings.harness.read().merge_review_warning() {
                say!(Warning, "{msg}");
            }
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
            let saved = crate::harness::board::state::repo_fingerprint(&harness_dir);
            let current = repo_fingerprint()?;
            if crate::harness::board::state::repo_changed(saved.as_deref(), &current) {
                let options = vec![
                    "Resume it anyway, on its work branch".to_string(),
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
        let body = "So that what builds produce is not committed.";
        git(&["commit", "-m", "chore: add .gitignore", "-m", body])?;
        say!(
            Done,
            "`.gitignore` created, so that build files are not committed."
        );
    }
    init_blackboard(&harness_dir, &base_branch)?;
    let fingerprint = repo_fingerprint()?;
    crate::harness::board::state::set_repo_fingerprint(&harness_dir, &fingerprint)?;
    say!(
        Done,
        "Blackboard initialized in `{}`.",
        harness_dir.display()
    );
    Ok(BootstrapOutcome::Initialized)
}

pub enum BootstrapOutcome {
    Initialized,
    /// The usage total goes on: it must not be reset.
    Resumed,
    BackToChat,
}

/// For a session whose repository is gone or has changed: archive it (0), delete it (1)
/// or cancel. Returns `None` to go back to CHAT, with nothing changed.
pub(in crate::harness) fn apply_orphan_session_choice(
    harness_dir: &Path,
    choice: Option<usize>,
) -> Result<Option<()>> {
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

/// The user knows that the changes are fine.
fn resume_changed_repo(harness_dir: &Path) -> Result<()> {
    let parent = crate::harness::flow::close::parent_branch(harness_dir)?;
    if current_branch()? != workbench_branch(&parent) {
        checkout_workbench(&parent)?;
    }
    ensure_git_integrity(harness_dir)?;
    record_repo_state();
    Ok(())
}

/// The total of the session goes on after a restart.
fn restore_usage(config: &AppContext, dir: &Path) {
    let logged = crate::harness::logs::activity::total_usage(dir);
    let mut conversation = config.conversation.write();
    let dev = dev_state_mut(&mut conversation);
    let mut usage = dev.usage.lock();
    // The log may be disabled, or know less than this process.
    if logged.input_tokens > usage.input_tokens {
        *usage = logged;
    }
}

#[cfg(test)]
mod tests {
    use super::apply_orphan_session_choice;
    use std::env;
    use std::fs::{create_dir_all, write};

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
}
