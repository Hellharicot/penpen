//! The end of a feature: its branch is merged, sent back to the specs or abandoned. The next
//! feature then starts from the branch of the user.

use crate::harness::archive::archive_session;
use crate::harness::snapshot::Snapshot;
use crate::harness::state::{Verdict, simple_state, spec_state, update_state_typed};
use crate::harness::{
    checkout_workbench, create_workbench, init_blackboard, is_git_dirty, remember_repo, repo_root,
    timestamp, workbench_branch,
};
use crate::utils::git;

use anyhow::{Context, Result, bail};

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    Merge,
    /// Keeps the branch, the specs and the review.
    BackToSpecs,
    Abandon,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseOutcome {
    /// On a new branch, with an empty blackboard.
    NewFeature { archive: PathBuf },
    /// `specs.yaml` is a draft again and the later gates are reset; `review.md` is kept.
    BackToPhase1,
}

/// What the branch adds to the one it comes from.
pub struct Feature {
    pub parent: String,
    /// Oldest first.
    pub commits: Vec<String>,
    pub before: Snapshot,
    pub after: Snapshot,
}

impl Feature {
    pub fn read(dir: &Path) -> Result<Self> {
        let parent = parent_branch(dir)?;
        let repo = repo_root()?;
        let workbench = workbench_branch(&parent);
        let range = format!("{parent}..{workbench}");
        let commits = run(&["log", "--reverse", "--no-merges", "--format=%s", &range])?;
        // The parent may have gone on since.
        let start = run(&["merge-base", &parent, &workbench])?;
        Ok(Self {
            commits: commits.lines().map(|v| v.to_string()).collect(),
            before: Snapshot::of_commit(&repo, start.trim())?,
            after: Snapshot::of_commit(&repo, &workbench)?,
            parent,
        })
    }
}

/// The branch that was open when CODE mode started.
pub fn parent_branch(dir: &Path) -> Result<String> {
    let parent = spec_state(dir)?.base_branch.filter(|v| !v.is_empty());
    parent.with_context(|| "`state.yaml` does not say which branch the work comes from".to_string())
}

pub fn apply_close_action(dir: &Path, action: CloseAction) -> Result<CloseOutcome> {
    if action == CloseAction::BackToSpecs {
        update_state_typed(dir, "specs.yaml", &[("status", "DRAFT")])?;
        update_state_typed(
            dir,
            "audit.md",
            &[("verdict", "PENDING"), ("gate", "PENDING")],
        )?;
        update_state_typed(dir, "backlog.yaml", &[("status", "DRAFT")])?;
        // An approved review would still mean the end of the pipeline.
        update_state_typed(dir, "review.md", &[("verdict", "PENDING")])?;
        return Ok(CloseOutcome::BackToPhase1);
    }
    let parent = parent_branch(dir)?;
    if is_git_dirty()? {
        bail!("There are changes that are not committed: commit, stash or remove them first");
    }
    remember_repo(dir)?;
    match action {
        CloseAction::Merge => {
            let message = format!("Merge branch '{}'", workbench_branch(&parent));
            merge_workbench(&parent, &message)?;
        }
        _ => {
            run(&["checkout", &parent])?;
        }
    }
    let archive = archive_session(dir, &timestamp())?;
    // Merged, or given up.
    run(&["branch", "-D", &workbench_branch(&parent)])?;
    create_workbench(&parent)?;
    init_blackboard(dir, &parent)?;
    remember_repo(dir)?;
    Ok(CloseOutcome::NewFeature { archive })
}

/// With `merge_after: deliverable`: merges what `penpen` has into the branch of the user,
/// then goes on on `penpen`.
pub fn merge_deliverable(dir: &Path, id: &str, title: &str) -> Result<()> {
    let parent = parent_branch(dir)?;
    if is_git_dirty()? {
        bail!("There are changes that are not committed: commit, stash or remove them first");
    }
    let message = format!(
        "Merge {id} from '{}' into {parent}: {title}",
        workbench_branch(&parent)
    );
    merge_workbench(&parent, &message)?;
    checkout_workbench(&parent)
}

/// A conflict is never resolved automatically: all is then as before.
fn merge_workbench(parent: &str, message: &str) -> Result<()> {
    let workbench = workbench_branch(parent);
    run(&["checkout", parent])?;
    let Err(err) = run(&["merge", "--no-ff", &workbench, "-m", message]) else {
        return Ok(());
    };
    let files = run(&["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    let _ = git(&["merge", "--abort"]);
    checkout_workbench(parent)?;
    if files.is_empty() {
        return Err(err);
    }
    let files: Vec<_> = files.lines().map(|v| format!("  {v}")).collect();
    bail!(
        "`{workbench}` and `{parent}` change the same lines: nothing was merged. Merge \
         `{parent}` into `{workbench}` yourself, then try again. In conflict:\n{}",
        files.join("\n")
    )
}

fn run(args: &[&str]) -> Result<String> {
    let (is_ok, output, error) = git(args)?;
    if !is_ok {
        bail!("`git {}` failed: {}", args.join(" "), error.trim());
    }
    Ok(output)
}

pub fn current_review_verdict(dir: &Path) -> Result<Verdict> {
    Ok(simple_state(dir, "review.md")?
        .verdict
        .unwrap_or(Verdict::Pending))
}

#[cfg(test)]
mod tests {
    use super::{
        CloseAction, CloseOutcome, Feature, Path, apply_close_action, merge_deliverable,
        update_state_typed, workbench_branch,
    };
    use crate::harness::state::{Phase, current_phase, read_state_file, write_blackboard_file};
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-close-{tag}-{}-{}",
            std::process::id(),
            crate::harness::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_bb(dir: &Path, base_branch: &str) {
        write_blackboard_file(
            dir,
            "specs.yaml",
            &format!("status: LOCKED\nbase_branch: {base_branch}"),
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(dir, "audit.md", "verdict: GO\ngate: APPROVED", "# Audit\n").unwrap();
        write_blackboard_file(dir, "backlog.yaml", "status: APPROVED", "tasks: []\n").unwrap();
        write_blackboard_file(dir, "review.md", "verdict: PENDING", "# Review\n").unwrap();
    }

    fn git_in(dir: &Path, args: &[&str]) -> (bool, String) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git must be runnable");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string()
                + String::from_utf8_lossy(&out.stderr).trim(),
        )
    }

    fn with_cwd<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
        let _guard = crate::harness::CWD_TEST_LOCK.lock().unwrap();
        let cwd = env::current_dir().unwrap();
        env::set_current_dir(dir).unwrap();
        let out = f();
        env::set_current_dir(cwd).unwrap();
        out
    }

    #[test]
    fn going_back_to_the_specs_reopens_phase_1_and_keeps_the_review() {
        for verdict in ["APPROVED", "CHANGES_REQUESTED"] {
            let dir = temp_dir(&format!("back-to-specs-{verdict}"));
            init_bb(&dir, "main");
            update_state_typed(&dir, "review.md", &[("verdict", verdict)]).unwrap();
            let out = apply_close_action(&dir, CloseAction::BackToSpecs).unwrap();
            assert_eq!(out, CloseOutcome::BackToPhase1);
            assert_eq!(current_phase(&dir).unwrap(), Phase::Phase1Spec, "{verdict}");
            for (file, key, value) in [
                ("specs.yaml", "status", "DRAFT"),
                ("audit.md", "verdict", "PENDING"),
                ("audit.md", "gate", "PENDING"),
                ("backlog.yaml", "status", "DRAFT"),
            ] {
                let state = read_state_file(&dir, file).unwrap();
                assert!(
                    state.contains(&(key.into(), value.into())),
                    "{file} {state:?}"
                );
            }
            assert!(dir.join("review.md").exists());
            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// A feature made from `parent`, with one commit.
    fn feature(tag: &str, parent: &str) -> (PathBuf, PathBuf) {
        let repo = temp_dir(tag);
        let dir = temp_dir(&format!("{tag}-bb"));
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "user.name", "Test"],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            assert!(git_in(&repo, args).0);
        }
        if parent != "main" {
            assert!(git_in(&repo, &["checkout", "-q", "-b", parent]).0);
        }
        commit(&repo, "f.txt", "base\n");
        assert!(git_in(&repo, &["checkout", "-q", "-b", &workbench_branch(parent)]).0);
        commit(&repo, "f.txt", "penpen\n");
        init_bb(&dir, parent);
        update_state_typed(&dir, "review.md", &[("verdict", "APPROVED")]).unwrap();
        (repo, dir)
    }

    fn commit(repo: &Path, file: &str, text: &str) {
        fs::write(repo.join(file), text).unwrap();
        assert!(git_in(repo, &["add", "-A"]).0);
        assert!(git_in(repo, &["commit", "-q", "-m", text.trim()]).0);
    }

    fn close(repo: &Path, dir: &Path, action: CloseAction) -> anyhow::Result<CloseOutcome> {
        with_cwd(repo, || apply_close_action(dir, action))
    }

    #[test]
    fn a_deliverable_is_merged_and_the_work_goes_on() {
        let (repo, dir) = feature("merge-deliverable", "work/login");
        with_cwd(&repo, || merge_deliverable(&dir, "D-1", "the login")).unwrap();
        let show = |branch: &str| git_in(&repo, &["show", &format!("{branch}:f.txt")]).1;
        assert_eq!(show("work/login"), "penpen");
        let log = git_in(&repo, &["log", "-1", "--format=%s", "work/login"]).1;
        assert!(
            log.contains("Merge D-1") && log.contains("the login"),
            "{log}"
        );
        assert_eq!(
            git_in(&repo, &["branch", "--show-current"]).1,
            workbench_branch("work/login")
        );
        // Nothing is left to merge, and the next merge closes the feature as usual.
        let feature = with_cwd(&repo, || Feature::read(&dir)).unwrap();
        assert!(feature.commits.is_empty(), "{:?}", feature.commits);
        assert!(close(&repo, &dir, CloseAction::Merge).is_ok());
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_feature_starts_from_the_branch_of_the_user() {
        for (action, text) in [
            (CloseAction::Merge, "penpen"),
            (CloseAction::Abandon, "base"),
        ] {
            let (repo, dir) = feature(&format!("new-{text}"), "work/login");
            let out = close(&repo, &dir, action).unwrap();
            let CloseOutcome::NewFeature { archive } = out else {
                panic!("{out:?}");
            };
            assert!(archive.join("review.md").exists());
            let show = |branch: &str| git_in(&repo, &["show", &format!("{branch}:f.txt")]).1;
            assert_eq!(show("work/login"), text);
            assert_eq!(show(&workbench_branch("work/login")), text);
            // Never another branch, such as the usual one.
            assert!(!git_in(&repo, &["show", "main:f.txt"]).0);
            assert_eq!(
                git_in(&repo, &["branch", "--show-current"]).1,
                workbench_branch("work/login")
            );
            assert_eq!(current_phase(&dir).unwrap(), Phase::Phase1Spec);
            let state = read_state_file(&dir, "specs.yaml").unwrap();
            assert!(state.contains(&("base_branch".into(), "work/login".into())));
            assert!(!dir.join("review.md").exists());
            let _ = fs::remove_dir_all(&repo);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_conflict_leaves_all_as_it_was() {
        let (repo, dir) = feature("conflict", "main");
        assert!(git_in(&repo, &["checkout", "-q", "main"]).0);
        commit(&repo, "f.txt", "user\n");
        assert!(git_in(&repo, &["checkout", "-q", "penpen/main"]).0);
        let error = close(&repo, &dir, CloseAction::Merge).unwrap_err();
        assert!(error.to_string().contains("\n  f.txt"), "{error}");
        assert_eq!(
            git_in(&repo, &["branch", "--show-current"]).1,
            "penpen/main"
        );
        assert_eq!(git_in(&repo, &["status", "--porcelain"]).1, "");
        assert_eq!(git_in(&repo, &["show", "main:f.txt"]).1, "user");
        assert_eq!(current_phase(&dir).unwrap(), Phase::EndOfPipeline);
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_is_closed_with_changes_that_are_not_committed() {
        let (repo, dir) = feature("dirty", "main");
        fs::write(repo.join("f.txt"), "not committed\n").unwrap();
        for action in [CloseAction::Merge, CloseAction::Abandon] {
            let error = close(&repo, &dir, action).unwrap_err().to_string();
            assert!(error.contains("not committed"), "{error}");
        }
        let text = fs::read_to_string(repo.join("f.txt")).unwrap();
        assert_eq!(text, "not committed\n");
        assert_eq!(git_in(&repo, &["show", "main:f.txt"]).1, "base");
        assert_eq!(current_phase(&dir).unwrap(), Phase::EndOfPipeline);
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_what_the_feature_adds_is_shown() {
        let (repo, dir) = feature("shown", "main");
        assert!(git_in(&repo, &["checkout", "-q", "main"]).0);
        commit(&repo, "other.txt", "user\n");
        assert!(git_in(&repo, &["checkout", "-q", "penpen/main"]).0);
        with_cwd(&repo, || {
            let feature = Feature::read(&dir).unwrap();
            assert_eq!(feature.parent, "main");
            assert_eq!(feature.commits, ["penpen"]);
            let files = feature.before.changed(&feature.after).unwrap();
            assert_eq!(files, ["f.txt"]);
        });
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }
}
