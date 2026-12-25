//! Entering CODE mode: a new session, or the one the project already has.
use crate::base::{CODE_NEEDS_TERMINAL, IS_STDIN_TERMINAL, timestamp};
use crate::domain::config::WorkingMode;
use crate::domain::ui_port::{choose, confirm, say, show};
use crate::infra::chat::AppContext;
use crate::infra::harness::flow::gate::check_blackboard;
use crate::infra::harness::runtime::dev_state::dev_state_mut;
use crate::infra::harness::runtime::pilot::clear_role_for_dev;
use crate::infra::harness::runtime::pilot::force_stream_in_dev;
use crate::infra::harness::runtime::pilot::set_dev_pilot;
use crate::infra::harness::runtime::pilot::start_afresh;
use crate::infra::harness::workspace::archive::archive_session;
use crate::infra::harness::workspace::archive::delete_session;
use crate::infra::harness::workspace::git::checkout_workbench;
use crate::infra::harness::workspace::git::create_workbench;
use crate::infra::harness::workspace::git::determine_base_branch;
use crate::infra::harness::workspace::git::ensure_gitignore;
use crate::infra::harness::workspace::git::is_git_dirty;
use crate::infra::harness::workspace::git::is_git_repo;
use crate::infra::harness::workspace::git::repo_fingerprint;
use crate::infra::harness::workspace::git::repo_root;
use crate::infra::harness::workspace::git::workbench_branch;
use crate::infra::harness::workspace::git::workbench_exists;
use crate::infra::harness::workspace::project;
use crate::infra::harness::workspace::project::project_harness_dir;
use crate::infra::harness::workspace::setup::{
    ensure_git_integrity, init_blackboard, record_repo_state,
};
use crate::infra::sys::{current_branch, git};
use anyhow::Result;
use anyhow::bail;
use std::env;
use std::path::Path;

pub fn enter_dev_mode(config: &AppContext) -> Result<()> {
    if !*IS_STDIN_TERMINAL {
        bail!("{CODE_NEEDS_TERMINAL}");
    }
    let outcome = bootstrap_dev()?;
    if !matches!(outcome, BootstrapOutcome::BackToChat) {
        // Before the mode changes, as the user may cancel.
        check_blackboard(&project_harness_dir()?)?;
    }
    match outcome {
        BootstrapOutcome::Initialized => {
            // Persistence must be ready before DEV mode is committed, so an error leaves CHAT intact.
            start_afresh(config)?;
            config.set_working_mode(WorkingMode::Dev)?;
            // Only pilot sessions, which live in RAM, may exist in DEV mode.
            config.conversation.write().exit_session()?;
            force_stream_in_dev(config);
            // The Design lane always talks to `_specifier`; Plan and Build run in their own lanes.
            set_dev_pilot(config, "_specifier");
            say!(Done, "CODE mode active. Phase 1 (Spec) started.");
            if let Some(msg) = config.settings.harness.read().merge_review_warning() {
                say!(Warning, "{msg}");
            }
        }
        BootstrapOutcome::Resumed => {
            let dir = crate::infra::harness::workspace::project::project_harness_dir()?;
            restore_usage(config, &dir)?;
            config.set_working_mode(WorkingMode::Dev)?;
            config.conversation.write().exit_session()?;
            force_stream_in_dev(config);
            clear_role_for_dev(config);
            set_dev_pilot(config, "_specifier");
            say!(Done, "CODE mode active. Design lane ready (_specifier).");
            if let Some(msg) = config.settings.harness.read().merge_review_warning() {
                say!(Warning, "{msg}");
            }
        }
        BootstrapOutcome::BackToChat => {
            config.set_working_mode(WorkingMode::Repl)?;
        }
    }
    Ok(())
}

fn handle_existing_session(harness_dir: &Path, project: &str) -> Result<Option<BootstrapOutcome>> {
    if !Path::new(".git").exists() {
        let options = vec![
            "Archive the orphan session and start from scratch".to_string(),
            "Delete the orphan session and start from scratch".to_string(),
            "Cancel".to_string(),
        ];
        return match apply_orphan_session_choice(
            harness_dir,
            choose(
                "The project's `.git` directory is gone: the harness session is orphan. What do you want to do?",
                &options,
            ),
        )? {
            Some(()) => Ok(None),
            None => {
                show!("Back to CHAT mode.");
                Ok(Some(BootstrapOutcome::BackToChat))
            }
        };
    }
    let saved = crate::infra::harness::board::state::repo_fingerprint(harness_dir);
    let current = repo_fingerprint()?;
    if !crate::infra::harness::board::state::repo_changed(saved.as_deref(), &current) {
        ensure_git_integrity(harness_dir)?;
        say!(
            Done,
            "Resuming the harness for project `{project}` (specs.yaml already exists)."
        );
        return Ok(Some(BootstrapOutcome::Resumed));
    }
    let options = vec![
        "Resume it anyway, on its work branch".to_string(),
        "Archive it and start from scratch".to_string(),
        "Delete it and start from scratch".to_string(),
        "Cancel".to_string(),
    ];
    let choice = choose(
        "The repository has changed since the harness session was left. What do you want to do?",
        &options,
    );
    if choice == Some(0) {
        resume_changed_repo(harness_dir)?;
        say!(Done, "Resuming the harness for project `{project}`.");
        return Ok(Some(BootstrapOutcome::Resumed));
    }
    let choice = choice.map(|v| v - 1);
    if apply_orphan_session_choice(harness_dir, choice)?.is_none() {
        show!("Back to CHAT mode.");
        return Ok(Some(BootstrapOutcome::BackToChat));
    }
    Ok(None)
}

fn ensure_clean_git_repo() -> Result<bool> {
    if !is_git_repo() {
        let confirmed = confirm(
            "The current directory is not a Git repository. Run `git init` + an initial empty commit?",
            true,
        );
        if confirmed != Some(true) {
            show!("Back to CHAT mode.");
            return Ok(false);
        }
        git(&["init"])?;
        git(&[
            "commit",
            "--allow-empty",
            "-m",
            "chore: init PenPen baseline",
        ])?;
        return Ok(true);
    }
    if !is_git_dirty()? {
        return Ok(true);
    }
    let confirmed = confirm(
        "The Git repository is dirty. Create a WIP commit `chore: wip before penpen`?",
        true,
    );
    if confirmed != Some(true) {
        show!("Back to CHAT mode.");
        return Ok(false);
    }
    git(&["add", "-A"])?;
    git(&["commit", "-m", "chore: wip before penpen"])?;
    Ok(true)
}

fn prepare_workbench_branch(base_branch: &str) -> Result<bool> {
    let workbench = workbench_branch(base_branch);
    if !workbench_exists(base_branch)? {
        create_workbench(base_branch)?;
        return Ok(true);
    }
    let options = vec![
        format!("Resume on `{workbench}`"),
        format!("Delete `{workbench}` and start clean from {base_branch}"),
        "Cancel and go back to :chat mode".to_string(),
    ];
    match choose(&format!("`{workbench}` already exists:"), &options) {
        Some(0) => {
            checkout_workbench(base_branch)?;
            Ok(true)
        }
        Some(1) => {
            let confirmed = confirm(
                &format!("Delete `{workbench}` and recreate it from `{base_branch}`?"),
                false,
            );
            if confirmed != Some(true) {
                show!("Back to CHAT mode.");
                return Ok(false);
            }
            git(&["checkout", base_branch])?;
            git(&["branch", "-D", &workbench])?;
            create_workbench(base_branch)?;
            Ok(true)
        }
        _ => {
            show!("Back to CHAT mode.");
            Ok(false)
        }
    }
}

/// Resumes the project's session if there is one. Cancelling any question goes back to
/// CHAT, with nothing changed.
pub fn bootstrap_dev() -> Result<BootstrapOutcome> {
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
    if harness_dir.join("specs.yaml").exists()
        && let Some(outcome) = handle_existing_session(&harness_dir, &project)?
    {
        return Ok(outcome);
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

    if !ensure_clean_git_repo()? {
        return Ok(BootstrapOutcome::BackToChat);
    }

    // Only now: a new project had no `.git` before the steps above.
    ensure_git_integrity(&harness_dir)?;

    let base_branch = determine_base_branch()?;
    if !prepare_workbench_branch(&base_branch)? {
        return Ok(BootstrapOutcome::BackToChat);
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
    crate::infra::harness::board::state::set_repo_fingerprint(&harness_dir, &fingerprint)?;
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
pub(in crate::infra::harness) fn apply_orphan_session_choice(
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
    let parent = crate::infra::harness::flow::close::parent_branch(harness_dir)?;
    if current_branch()? != workbench_branch(&parent) {
        checkout_workbench(&parent)?;
    }
    ensure_git_integrity(harness_dir)?;
    record_repo_state();
    Ok(())
}

/// The total of the session goes on after a restart.
fn restore_usage(config: &AppContext, dir: &Path) -> Result<()> {
    // A saved aggregate already includes the requests in the log: never add the two together.
    // Logs are only a fallback for sessions created before `usage.yaml`: after rotation they may
    // be incomplete, so their request count cannot say whether they are newer than the aggregate.
    let restored = match crate::infra::harness::workspace::usage::load(dir)? {
        Some(saved) => saved,
        None => crate::infra::harness::logs::activity::total_usage(dir),
    };
    let mut conversation = config.conversation.write();
    let dev = dev_state_mut(&mut conversation);
    dev.usage_dir = Some(dir.to_path_buf());
    let mut usage = dev.usage.lock();
    // The saved total may know less than this process.
    if restored.requests > usage.requests || restored.input_tokens > usage.input_tokens {
        *usage = restored;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{apply_orphan_session_choice, restore_usage};
    use crate::domain::conversation::usage::TokenUsage;
    use crate::infra::chat::AppContext;
    use crate::infra::harness::runtime::dev_state::dev_state;
    use std::env;
    use std::fs::{create_dir_all, write};
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-entry-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        create_dir_all(&dir).unwrap();
        dir
    }

    fn restored(dir: &std::path::Path) -> TokenUsage {
        let config = AppContext::default();
        restore_usage(&config, dir).unwrap();
        dev_state(&config.conversation.read()).usage_snapshot()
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
    fn usage_is_restored_without_an_activity_log() {
        let dir = temp_dir("saved");
        let expected = TokenUsage {
            input_tokens: 100,
            output_tokens: 20,
            cached_tokens: 40,
            cost_usd: 0.125,
            requests: 2,
            has_unknown_cost: true,
        };
        crate::infra::harness::workspace::usage::save(&dir, &expected).unwrap();
        assert_eq!(restored(&dir), expected);
        assert!(!dir.join("logs.csv").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_logs_are_a_fallback_and_are_never_added_to_the_saved_total() {
        let dir = temp_dir("legacy");
        let log = |input, output, cost| {
            crate::infra::harness::logs::activity::append_activity(
                &dir,
                100,
                "p",
                input + output,
                &crate::infra::harness::logs::activity::HarnessEvent {
                    role: "dev",
                    event: "llm_round",
                    input_tokens: input,
                    output_tokens: output,
                    cost_usd: cost,
                    ..Default::default()
                },
            )
            .unwrap();
        };
        log(100, 10, 0.5);
        let from_log = restored(&dir);
        assert_eq!((from_log.input_tokens, from_log.requests), (100, 1));

        crate::infra::harness::workspace::usage::save(&dir, &from_log).unwrap();
        assert_eq!(
            restored(&dir),
            from_log,
            "the same request is not counted twice"
        );

        log(200, 20, 0.25);
        assert_eq!(
            restored(&dir),
            from_log,
            "a readable aggregate stays authoritative even when the log has more rows"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_malformed_saved_total_is_not_silently_replaced() {
        let dir = temp_dir("malformed");
        write(
            dir.join(crate::infra::harness::workspace::usage::USAGE_FILE),
            "requests: nope\n",
        )
        .unwrap();
        let config = AppContext::default();
        assert!(restore_usage(&config, &dir).is_err());
        let conversation = config.conversation.read();
        assert!(dev_state(&conversation).usage_dir.is_none());
        assert_eq!(
            dev_state(&conversation).usage_snapshot(),
            Default::default()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
