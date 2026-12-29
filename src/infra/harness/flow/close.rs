//! The end of a feature: its branch is merged, sent back to the specs or abandoned. The next
//! feature then starts from the branch of the user.

use crate::base::timestamp;
use crate::domain::config::settings::History;
use crate::infra::chat::AppContext;
use crate::infra::harness::board::state::{Verdict, simple_state, spec_state};
use crate::infra::harness::board::transitions::update_state_typed;
use crate::infra::harness::workspace::archive::archive_session;
use crate::infra::harness::workspace::git::{
    checkout_workbench, create_workbench, is_git_dirty, repo_root, workbench_branch,
};
use crate::infra::harness::workspace::setup::{init_blackboard, remember_repo};
use crate::infra::harness::workspace::stamp::{Stamp, deliverable_stamp};
use crate::infra::sys::git;
use crate::infra::tools::snapshot::Snapshot;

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
        let integrated = crate::infra::harness::board::run::integrated(dir)?;
        let base = match !integrated.is_empty()
            && matches!(
                git(&["merge-base", "--is-ancestor", &integrated, &workbench]),
                Ok((true, _, _))
            ) {
            true => integrated.as_str(),
            false => parent.as_str(),
        };
        let range = format!("{base}..{workbench}");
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

/// `final_review` is what the final review of the branch said, if there was one: `true`
/// when it approved it.
pub fn apply_close_action(
    dir: &Path,
    action: CloseAction,
    history: History,
    final_review: Option<bool>,
    usage_config: Option<&AppContext>,
) -> Result<CloseOutcome> {
    if action == CloseAction::BackToSpecs {
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "specs.yaml",
            &[("status", "DRAFT")],
        )?;
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "audit.md",
            &[("verdict", "PENDING"), ("gate", "PENDING")],
        )?;
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "backlog.yaml",
            &[("status", "DRAFT")],
        )?;
        crate::infra::harness::board::final_checks::forget_rounds(dir)?;
        // An approved review would still mean the end of the pipeline.
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "review.md",
            &[("verdict", "PENDING")],
        )?;
        return Ok(CloseOutcome::BackToPhase1);
    }
    let parent = parent_branch(dir)?;
    if is_git_dirty()? {
        bail!("There are changes that are not committed: commit, stash or remove them first");
    }
    remember_repo(dir)?;
    match action {
        CloseAction::Merge => {
            integrate(dir, history, true, false, final_review)?;
        }
        _ => {
            run(&["checkout", &parent])?;
        }
    }
    // Wait for any in-flight save, then stop old lane clones before the archive moves `usage.yaml`
    // and a new blackboard takes its place. This also covers closing and quitting from Build.
    let retirement = usage_config.map(crate::infra::harness::runtime::dev_state::retire_usage);
    let result = (|| -> Result<CloseOutcome> {
        let archive = archive_session(dir, &timestamp())?;
        keep_workbench(&archive, &parent);
        // Merged, or given up.
        run(&["branch", "-D", &workbench_branch(&parent)])?;
        create_workbench(&parent)?;
        init_blackboard(dir, &parent)?;
        remember_repo(dir)?;
        Ok(CloseOutcome::NewFeature { archive })
    })();
    if result.is_ok()
        && let Some(retirement) = retirement
    {
        retirement.commit();
    }
    // On error, the retirement guard restores the previous generation as it drops.
    result
}

/// The file of an archive that keeps the commits of its tasks.
pub const WORKBENCH_BUNDLE: &str = "workbench.bundle";

/// Keeps what the work branch has and the branch of the user does not, such as the commits
/// of the tasks, in a bundle with the archive: no ref in the repository, never pushed, and
/// deleted with the archive. `git fetch <bundle> <branch>:<name>` brings it back. Nothing is
/// kept when all is on the branch of the user already.
fn keep_workbench(archive: &Path, parent: &str) {
    let path = archive.join(WORKBENCH_BUNDLE);
    let range = format!("{parent}..{}", workbench_branch(parent));
    let path = path.to_string_lossy();
    // An empty range is refused, which is fine.
    let _ = git(&["bundle", "create", "-q", &path, &range]);
}

/// Brings what the work branch has into the branch of the user: one commit for each
/// reviewed deliverable not there yet, or the commits of the tasks with a merge commit.
/// `merge_approved` says whether the user approved it. With `keep_working`, the work goes on
/// on the work branch. Returns the deliverables it brought. A conflict leaves all as before.
pub fn integrate(
    dir: &Path,
    history: History,
    merge_approved: bool,
    keep_working: bool,
    final_review: Option<bool>,
) -> Result<Vec<String>> {
    let parent = parent_branch(dir)?;
    if is_git_dirty()? {
        bail!("There are changes that are not committed: commit, stash or remove them first");
    }
    let workbench = workbench_branch(&parent);
    let parent_ref = format!("refs/heads/{parent}");
    let workbench_ref = format!("refs/heads/{workbench}");
    let parent_head = run(&["rev-parse", &parent])?;
    let workbench_head = run(&["rev-parse", &workbench])?;
    let original_branch = run(&["branch", "--show-current"])?;
    let original_head = run(&["rev-parse", "HEAD"])?;
    let run_before = crate::infra::harness::board::run::backup_integration(dir)?;
    let result = integrate_inner(dir, history, merge_approved, keep_working, final_review);
    let err = match result {
        Ok(merged) => return Ok(merged),
        Err(err) => err,
    };
    let restored = (|| -> Result<()> {
        // A failed cherry-pick or merge can leave either branch checked out. The caller
        // holds WORKTREE in production, so resetting to the clean backups is safe.
        let _ = git(&["merge", "--abort"]);
        let _ = git(&["cherry-pick", "--abort"]);
        run(&["update-ref", &workbench_ref, workbench_head.trim()])?;
        run(&["update-ref", &parent_ref, parent_head.trim()])?;
        if original_branch.trim().is_empty() {
            run(&["checkout", "-f", original_head.trim()])?;
        } else {
            run(&["checkout", "-f", original_branch.trim()])?;
        }
        run(&["reset", "--hard", original_head.trim()])?;
        crate::infra::harness::board::run::restore_integration(dir, &run_before)?;
        Ok(())
    })();
    match restored {
        Ok(()) => Err(err),
        Err(restore) => Err(err.context(format!(
            "Unable to restore the repository after the failed merge: {restore:#}"
        ))),
    }
}

fn integrate_inner(
    dir: &Path,
    history: History,
    merge_approved: bool,
    keep_working: bool,
    final_review: Option<bool>,
) -> Result<Vec<String>> {
    let parent = parent_branch(dir)?;
    let workbench = workbench_branch(&parent);
    let ids = deliverables_to_bring(dir)?;
    match history {
        History::Tasks => {
            let stamp = merge_stamp(dir, &ids, merge_approved, final_review)?;
            let mut body = ids
                .iter()
                .map(|id| format!("- {}", describe(dir, id)))
                .collect::<Vec<_>>();
            body.sort();
            let message = format!(
                "Merge branch '{workbench}'\n\n{}",
                stamp.sign(&body.join("\n"))
            );
            merge_workbench(&parent, &message)?;
        }
        History::Deliverables => squash(dir, &parent, &ids, merge_approved, final_review)?,
    }
    if keep_working {
        checkout_workbench(&parent)?;
        if history == History::Deliverables {
            merge_parent_into_workbench(&parent, &workbench)?;
        }
        let head = run(&["rev-parse", "HEAD"])?;
        crate::infra::harness::board::run::set_integrated(dir, head.trim())?;
    }
    crate::infra::harness::board::run::mark_merged(dir)
}

/// The reviewed deliverables not on the branch of the user yet, in the order they were built.
fn deliverables_to_bring(dir: &Path) -> Result<Vec<String>> {
    let runs = crate::infra::harness::board::run::load_deliverable_runs(dir)?;
    let mut found: Vec<(u64, String)> = vec![];
    for (id, run) in runs {
        if !run.status.is_finished() || run.merged {
            continue;
        }
        let depth = run_count(&run.base);
        found.push((depth, id));
    }
    found.sort();
    Ok(found.into_iter().map(|(_, id)| id).collect())
}

/// How far a commit is from the first one: what comes later is deeper.
fn run_count(commit: &str) -> u64 {
    let count = run(&["rev-list", "--count", commit]).unwrap_or_default();
    count.trim().parse().unwrap_or(0)
}

fn merge_parent_into_workbench(parent: &str, workbench: &str) -> Result<()> {
    // So that the next deliverable is taken from here.
    let message = format!("Merge branch '{parent}' into {workbench}");
    let Err(err) = run(&["merge", "--no-edit", "-m", &message, parent]) else {
        return Ok(());
    };
    let files = run(&["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    let _ = git(&["merge", "--abort"]);
    if !files.trim().is_empty() {
        let files = files
            .lines()
            .map(|v| format!("  {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        bail!("`{workbench}` and `{parent}` change the same lines. In conflict:\n{files}");
    }
    Err(err)
}

/// `D-2: totals with discounts`, for a body.
fn describe(dir: &Path, id: &str) -> String {
    let deliverables =
        crate::infra::harness::board::backlog::load_deliverables(dir).unwrap_or_default();
    match deliverables.iter().find(|d| d.id == id) {
        Some(d) => format!("{id}: {}", d.title),
        None => id.to_string(),
    }
}

/// What the merge commit of several deliverables is signed with.
fn merge_stamp(
    dir: &Path,
    ids: &[String],
    merge_approved: bool,
    final_review: Option<bool>,
) -> Result<Stamp> {
    let mut stamps = vec![];
    for id in ids {
        stamps.push((id, deliverable_stamp(dir, id, false, final_review)?));
    }
    let join = |pick: &dyn Fn(&Stamp) -> &str| -> String {
        let first = stamps
            .first()
            .map(|(_, v)| pick(v).to_string())
            .unwrap_or_default();
        match stamps.iter().all(|(_, v)| pick(v) == first) {
            true => first,
            false => {
                let each = stamps.iter().map(|(id, v)| format!("{id} {}", pick(v)));
                each.collect::<Vec<_>>().join("; ")
            }
        }
    };
    let ai = join(&|v: &Stamp| v.ai.as_str());
    let mut human = join(&|v: &Stamp| v.human.as_str());
    if merge_approved {
        human = format!("{human}; approved the merge");
    }
    // No review happened: an empty `ai` omits the review line from the commit entirely.
    Ok(Stamp { ai, human })
}

/// One commit on the branch of the user for each deliverable, from its tasks. What the
/// work branch has outside of them, such as the `.gitignore` of PenPen, comes as it is.
fn squash(
    dir: &Path,
    parent: &str,
    ids: &[String],
    merge_approved: bool,
    final_review: Option<bool>,
) -> Result<()> {
    let workbench = workbench_branch(parent);
    let before = run(&["rev-parse", parent])?;
    let integrated = crate::infra::harness::board::run::integrated(dir)?;
    let mut done_up_to = match integrated.is_empty() {
        true => run(&["merge-base", parent, &workbench])?.trim().to_string(),
        false => integrated,
    };
    run(&["checkout", parent])?;
    let result = (|| -> Result<()> {
        for id in ids {
            let deliverable_run = crate::infra::harness::board::run::deliverable_run(dir, id)?;
            let (base, head) = (deliverable_run.base, deliverable_run.head);
            pick_each(&done_up_to, &base)?;
            if base != head && !base.is_empty() && !head.is_empty() {
                run(&["cherry-pick", "--no-commit", &format!("{base}..{head}")])?;
                let (subject, body) = deliverable_message(dir, id, merge_approved, final_review)?;
                run(&["commit", "--allow-empty", "-m", &subject, "-m", &body])?;
            }
            done_up_to = head;
        }
        pick_each(&done_up_to, &workbench)
    })();
    let Err(err) = result else {
        return Ok(());
    };
    let files = run(&["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    let _ = git(&["cherry-pick", "--abort"]);
    let _ = git(&["reset", "-q", "--hard", before.trim()]);
    checkout_workbench(parent)?;
    if files.trim().is_empty() {
        return Err(err);
    }
    let files: Vec<_> = files.lines().map(|v| format!("  {v}")).collect();
    bail!(
        "`{workbench}` and `{parent}` change the same lines: nothing was brought. Merge \
         `{parent}` into `{workbench}` yourself, then try again. In conflict:\n{}",
        files.join("\n")
    )
}

/// The commits after `from` up to `to`, one by one, as they are. Merges are left out: what
/// they bring is on the branch of the user already.
fn pick_each(from: &str, to: &str) -> Result<()> {
    if from.is_empty() || from == to {
        return Ok(());
    }
    let commits = run(&[
        "rev-list",
        "--reverse",
        "--no-merges",
        &format!("{from}..{to}"),
    ])?;
    for commit in commits.lines().filter(|v| !v.is_empty()) {
        run(&[
            "cherry-pick",
            "--allow-empty",
            "--keep-redundant-commits",
            commit,
        ])?;
    }
    Ok(())
}

/// `feat(cart): totals with discounts`, then what it delivers, and the signature.
fn deliverable_message(
    dir: &Path,
    id: &str,
    merge_approved: bool,
    final_review: Option<bool>,
) -> Result<(String, String)> {
    let deliverables = crate::infra::harness::board::backlog::load_deliverables(dir)?;
    let Some(deliverable) = deliverables.iter().find(|d| d.id == id) else {
        bail!("Deliverable `{id}` not found in `backlog.yaml`");
    };
    let kind =
        crate::infra::harness::workspace::git::CommitType::parse(deliverable.commit_type.trim())
            .unwrap_or(crate::infra::harness::workspace::git::CommitType::Feat);
    let subject = crate::infra::harness::workspace::git::conventional_subject(
        kind,
        &deliverable.scope,
        &deliverable.title,
    );
    let specs = crate::infra::harness::board::increments::specs_for(
        &crate::infra::harness::runtime::actor::capture(),
        dir,
        &deliverable.increment,
    )?;
    let delivered: Vec<String> = deliverable
        .covers
        .iter()
        .map(|objective| {
            let found = specs.objectives.iter().find(|v| v.id == *objective);
            match found {
                Some(v) if !v.title.trim().is_empty() => {
                    format!("- {} ({objective})", v.title.trim())
                }
                _ => format!("- {objective}"),
            }
        })
        .collect();
    let stamp = deliverable_stamp(dir, id, merge_approved, final_review)?;
    Ok((subject, stamp.sign(&delivered.join("\n"))))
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
        CloseAction, CloseOutcome, Feature, History, Path, apply_close_action, integrate,
        update_state_typed, workbench_branch,
    };
    use crate::infra::harness::board::state::{Phase, current_phase, read_state_file};
    use crate::infra::harness::board::transitions::write_blackboard_file;
    use std::env;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "penpen-close-{tag}-{}-{}",
            std::process::id(),
            crate::base::timestamp()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_bb(dir: &Path, base_branch: &str) {
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "specs.yaml",
            &format!("status: LOCKED\nbase_branch: {base_branch}"),
            "objectives: []\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "audit.md",
            "verdict: GO\ngate: APPROVED",
            "# Audit\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "backlog.yaml",
            "status: APPROVED",
            "deliverables: []\n",
        )
        .unwrap();
        write_blackboard_file(
            &crate::infra::harness::runtime::actor::capture(),
            dir,
            "review.md",
            "verdict: PENDING",
            "# Review\n",
        )
        .unwrap();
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
        let _guard = crate::infra::harness::test_support::CWD_TEST_LOCK
            .lock()
            .unwrap();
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
            update_state_typed(
                &crate::infra::harness::runtime::actor::capture(),
                &dir,
                "review.md",
                &[("verdict", verdict)],
            )
            .unwrap();
            let out = apply_close_action(
                &dir,
                CloseAction::BackToSpecs,
                History::default(),
                None,
                None,
            )
            .unwrap();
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

    #[test]
    fn closing_retires_usage_before_archiving() {
        use crate::domain::conversation::dev_mode::DevMode;
        use crate::domain::conversation::usage::TokenUsage;
        use crate::infra::chat::AppContext;
        use crate::infra::harness::runtime::dev_state::dev_state_mut;

        let (repo, dir) = feature("retire-usage", "main");
        let config = AppContext::default();
        let spent = TokenUsage {
            input_tokens: 10,
            requests: 1,
            ..Default::default()
        };
        dev_state_mut(&mut config.conversation.write()).usage_dir = Some(dir.clone());
        dev_state_mut(&mut config.conversation.write()).record_usage(&spent);
        let late = crate::infra::harness::runtime::lanes::lane_context(&config);

        let outcome = with_cwd(&repo, || {
            apply_close_action(
                &dir,
                CloseAction::Abandon,
                History::default(),
                None,
                Some(&config),
            )
        })
        .unwrap();
        let CloseOutcome::NewFeature { archive } = outcome else {
            panic!("expected a new feature");
        };
        dev_state_mut(&mut late.conversation.write()).record_usage(&TokenUsage {
            input_tokens: 999,
            requests: 1,
            ..Default::default()
        });

        assert!(
            !dir.join(crate::infra::harness::workspace::usage::USAGE_FILE)
                .exists()
        );
        let archived = crate::infra::harness::workspace::usage::load(&archive)
            .unwrap()
            .unwrap();
        assert_eq!((archived.input_tokens, archived.requests), (10, 1));
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_close_reactivates_usage_without_losing_the_total() {
        use crate::domain::conversation::dev_mode::DevMode;
        use crate::domain::conversation::usage::TokenUsage;
        use crate::infra::chat::AppContext;
        use crate::infra::harness::runtime::dev_state::dev_state_mut;

        let (repo, dir) = feature("retire-usage-error", "main");
        let config = AppContext::default();
        let spent = TokenUsage {
            input_tokens: 10,
            requests: 1,
            ..Default::default()
        };
        dev_state_mut(&mut config.conversation.write()).usage_dir = Some(dir.clone());
        dev_state_mut(&mut config.conversation.write()).record_usage(&spent);
        fs::write(dir.join("archive"), "not a directory").unwrap();

        let result = with_cwd(&repo, || {
            apply_close_action(
                &dir,
                CloseAction::Abandon,
                History::default(),
                None,
                Some(&config),
            )
        });
        assert!(result.is_err());
        dev_state_mut(&mut config.conversation.write()).record_usage(&spent);

        let saved = crate::infra::harness::workspace::usage::load(&dir)
            .unwrap()
            .unwrap();
        assert_eq!((saved.input_tokens, saved.requests), (20, 2));
        assert!(dir.join("specs.yaml").exists());
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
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
        update_state_typed(
            &crate::infra::harness::runtime::actor::capture(),
            &dir,
            "review.md",
            &[("verdict", "APPROVED")],
        )
        .unwrap();
        (repo, dir)
    }

    fn commit(repo: &Path, file: &str, text: &str) {
        fs::write(repo.join(file), text).unwrap();
        assert!(git_in(repo, &["add", "-A"]).0);
        assert!(git_in(repo, &["commit", "-q", "-m", text.trim()]).0);
    }

    fn close(repo: &Path, dir: &Path, action: CloseAction) -> anyhow::Result<CloseOutcome> {
        with_cwd(repo, || {
            apply_close_action(dir, action, History::default(), Some(true), None)
        })
    }

    /// A deliverable built on the work branch of `repo`, then reviewed.
    fn build(
        repo: &Path,
        dir: &Path,
        deliverable: crate::infra::harness::board::backlog::Deliverable,
        file: &str,
    ) {
        use crate::infra::harness::board::run;
        let head = |repo: &Path| git_in(repo, &["rev-parse", "HEAD"]).1;
        let mut deliverables =
            crate::infra::harness::board::backlog::load_deliverables(dir).unwrap();
        let id = format!("D-{}", deliverables.len() + 1);
        deliverables.push(crate::infra::harness::board::backlog::Deliverable {
            id: id.clone(),
            ..deliverable
        });
        crate::infra::harness::board::backlog::save_deliverables(dir, &deliverables).unwrap();
        run::start_deliverable(dir, &id, &head(repo)).unwrap();
        commit(repo, file, "one\n");
        commit(repo, file, "two\n");
        run::finish_deliverable(dir, &id, false, &head(repo)).unwrap();
        run::start_review(dir, &id).unwrap();
        run::approve_deliverable(dir, &id).unwrap();
    }

    fn deliverable(
        title: &str,
        kind: &str,
        scope: &str,
    ) -> crate::infra::harness::board::backlog::Deliverable {
        crate::infra::harness::board::backlog::Deliverable {
            title: title.into(),
            commit_type: kind.into(),
            scope: scope.into(),
            covers: vec!["OBJ-1".into()],
            acceptance: "true".into(),
            ..Default::default()
        }
    }

    #[test]
    fn each_deliverable_becomes_one_commit_on_the_branch_of_the_user() {
        let (repo, dir) = feature("squash", "main");
        crate::infra::harness::board::specs::add_spec(&dir, "Log in", "g", "w", "t", &[], &[])
            .unwrap();
        build(
            &repo,
            &dir,
            deliverable("the login", "feat", "auth"),
            "a.txt",
        );
        build(&repo, &dir, deliverable("the logout", "fix", ""), "b.txt");
        let brought = with_cwd(&repo, || {
            integrate(&dir, History::Deliverables, true, false, None)
        });
        assert_eq!(brought.unwrap(), ["D-1", "D-2"]);
        let log = git_in(&repo, &["log", "--format=%s", "main"]).1;
        let subjects: Vec<&str> = log.lines().collect();
        // What the work branch has outside of the deliverables comes as it is.
        assert_eq!(
            subjects[..3],
            ["fix: the logout", "feat(auth): the login", "penpen"]
        );
        assert_eq!(git_in(&repo, &["show", "main:a.txt"]).1, "two");
        let body = git_in(&repo, &["log", "-1", "--format=%b", "main~1"]).1;
        assert!(body.contains("- Log in (OBJ-1)"), "{body}");
        assert!(body.contains("( ^ >    Built with PenPen"), "{body}");
        // What the user did is theirs to share: not by default.
        assert!(!body.contains("Human"), "{body}");
        assert!(body.contains("AI review: approved"), "{body}");
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_deliverable_comes_once_when_the_work_goes_on() {
        let (repo, dir) = feature("squash-each", "work/login");
        build(
            &repo,
            &dir,
            deliverable("the login", "feat", "auth"),
            "a.txt",
        );
        let specs_before = fs::read_to_string(dir.join("specs.yaml")).unwrap();
        let brought = with_cwd(&repo, || {
            integrate(&dir, History::Deliverables, false, true, None)
        });
        assert_eq!(brought.unwrap(), ["D-1"]);
        assert_eq!(
            git_in(&repo, &["branch", "--show-current"]).1,
            workbench_branch("work/login")
        );
        assert_eq!(
            fs::read_to_string(dir.join("specs.yaml")).unwrap(),
            specs_before,
            "a partial merge keeps the live session"
        );
        assert!(dir.join("backlog.yaml").exists());
        assert!(!dir.join("archive").exists());
        build(
            &repo,
            &dir,
            deliverable("the logout", "feat", "auth"),
            "b.txt",
        );
        let brought = with_cwd(&repo, || {
            integrate(&dir, History::Deliverables, false, true, None)
        });
        assert_eq!(brought.unwrap(), ["D-2"]);
        let log = git_in(&repo, &["log", "--format=%s", "work/login"]).1;
        let subjects: Vec<&str> = log.lines().collect();
        assert_eq!(
            subjects[..3],
            ["feat(auth): the logout", "feat(auth): the login", "penpen"]
        );
        let body = git_in(&repo, &["log", "-1", "--format=%b", "work/login"]).1;
        assert!(!body.contains("Human"), "{body}");
        assert!(body.contains("AI review: approved"), "{body}");
        // Nothing is left to bring, and the feature closes as usual.
        let feature = with_cwd(&repo, || Feature::read(&dir)).unwrap();
        assert!(feature.commits.is_empty(), "{:?}", feature.commits);
        assert!(close(&repo, &dir, CloseAction::Merge).is_ok());
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn feature_read_ignores_already_integrated_commits_across_timestamps() {
        let (repo, dir) = feature("integrated-ts", "work/login");
        // Backdate `penpen` so cherry-picking it during `integrate` produces a distinct SHA.
        assert!(
            Command::new("git")
                .args(["commit", "--amend", "--no-edit"])
                .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
                .env("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z")
                .current_dir(&repo)
                .output()
                .expect("git must be runnable")
                .status
                .success()
        );
        build(
            &repo,
            &dir,
            deliverable("the login", "feat", "auth"),
            "a.txt",
        );
        with_cwd(&repo, || {
            integrate(&dir, History::Deliverables, false, true, None).unwrap();
            let feature = Feature::read(&dir).unwrap();
            assert!(feature.commits.is_empty(), "{:?}", feature.commits);
            commit(&repo, "c.txt", "three\n");
            let feature = Feature::read(&dir).unwrap();
            assert_eq!(feature.commits, ["three"]);
        });
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn feature_read_errors_on_malformed_run_yaml() {
        let (repo, dir) = feature("malformed-run", "main");
        fs::write(
            dir.join(crate::infra::harness::board::run::RUN_FILE),
            "not: [valid",
        )
        .unwrap();
        let err = with_cwd(&repo, || Feature::read(&dir)).err().unwrap();
        assert!(err.to_string().contains("Malformed"), "{err:#}");
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_commits_of_the_tasks_stay_with_the_archive() {
        let (repo, dir) = feature("bundle", "main");
        build(
            &repo,
            &dir,
            deliverable("the login", "feat", "auth"),
            "a.txt",
        );
        let out = close(&repo, &dir, CloseAction::Merge).unwrap();
        let CloseOutcome::NewFeature { archive } = out else {
            panic!("{out:?}");
        };
        let bundle = archive.join(super::WORKBENCH_BUNDLE);
        assert!(bundle.exists());
        let listed = git_in(&repo, &["bundle", "list-heads", &bundle.to_string_lossy()]).1;
        assert!(listed.contains("refs/heads/penpen/main"), "{listed}");
        // Never a ref of the repository.
        let refs = git_in(&repo, &["for-each-ref", "--format=%(refname)"]).1;
        assert!(!refs.contains("archive"), "{refs}");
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
    fn a_failed_return_merge_restores_refs_worktree_and_run() {
        let (repo, dir) = feature("return-conflict", "main");
        crate::infra::harness::board::specs::add_spec(&dir, "Log in", "g", "w", "t", &[], &[])
            .unwrap();
        build(
            &repo,
            &dir,
            deliverable("the login", "feat", "auth"),
            "a.txt",
        );
        let base = crate::infra::harness::board::run::deliverable_run(&dir, "D-1")
            .unwrap()
            .base;
        crate::infra::harness::board::run::set_integrated(&dir, &base).unwrap();
        assert!(git_in(&repo, &["checkout", "-q", "main"]).0);
        commit(&repo, "f.txt", "user\n");
        assert!(git_in(&repo, &["checkout", "-q", "penpen/main"]).0);
        let parent_before = git_in(&repo, &["rev-parse", "main"]).1;
        let workbench_before = git_in(&repo, &["rev-parse", "penpen/main"]).1;

        let err = with_cwd(&repo, || {
            integrate(&dir, History::Deliverables, true, true, None)
        })
        .unwrap_err();
        assert!(err.to_string().contains("f.txt"), "{err}");
        assert_eq!(
            git_in(&repo, &["branch", "--show-current"]).1,
            "penpen/main"
        );
        assert_eq!(git_in(&repo, &["status", "--porcelain"]).1, "");
        assert_eq!(git_in(&repo, &["rev-parse", "main"]).1, parent_before);
        assert_eq!(
            git_in(&repo, &["rev-parse", "penpen/main"]).1,
            workbench_before
        );
        assert!(!git_in(&repo, &["show", "main:a.txt"]).0);
        assert_eq!(git_in(&repo, &["show", "penpen/main:a.txt"]).1, "two");
        assert_eq!(
            crate::infra::harness::board::run::integrated(&dir).unwrap(),
            base
        );
        assert!(
            !crate::infra::harness::board::run::deliverable_run(&dir, "D-1")
                .unwrap()
                .merged
        );
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_before_checkout_restores_the_original_branch() {
        let (repo, dir) = feature("before-checkout", "main");
        build(
            &repo,
            &dir,
            deliverable("the login", "feat", "auth"),
            "a.txt",
        );
        fs::write(dir.join("backlog.yaml"), "not: [valid").unwrap();
        assert!(git_in(&repo, &["checkout", "-q", "main"]).0);
        let parent_before = git_in(&repo, &["rev-parse", "HEAD"]).1;
        let workbench_before = git_in(&repo, &["rev-parse", "penpen/main"]).1;

        let err =
            with_cwd(&repo, || integrate(&dir, History::Tasks, true, false, None)).unwrap_err();
        assert!(!err.to_string().is_empty());
        assert_eq!(git_in(&repo, &["branch", "--show-current"]).1, "main");
        assert_eq!(git_in(&repo, &["rev-parse", "HEAD"]).1, parent_before);
        assert_eq!(
            git_in(&repo, &["rev-parse", "penpen/main"]).1,
            workbench_before
        );
        assert_eq!(git_in(&repo, &["status", "--porcelain"]).1, "");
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

    #[test]
    fn without_a_review_the_commit_has_the_penguin_but_no_review_line() {
        let (repo, dir) = feature("noreview", "main");
        crate::infra::harness::board::specs::add_spec(&dir, "Log in", "g", "w", "t", &[], &[])
            .unwrap();
        let head = |repo: &Path| git_in(repo, &["rev-parse", "HEAD"]).1;
        let mut deliverables =
            crate::infra::harness::board::backlog::load_deliverables(&dir).unwrap();
        deliverables.push(crate::infra::harness::board::backlog::Deliverable {
            id: "D-1".into(),
            ..deliverable("the login", "feat", "auth")
        });
        crate::infra::harness::board::backlog::save_deliverables(&dir, &deliverables).unwrap();
        crate::infra::harness::board::run::start_deliverable(&dir, "D-1", &head(&repo)).unwrap();
        commit(&repo, "a.txt", "one\n");
        crate::infra::harness::board::run::finish_deliverable(&dir, "D-1", false, &head(&repo))
            .unwrap();
        crate::infra::harness::board::run::finish_without_review(&dir, "D-1").unwrap();
        let brought = with_cwd(&repo, || {
            integrate(&dir, History::Deliverables, true, false, None)
        });
        assert_eq!(brought.unwrap(), ["D-1"]);
        let body = git_in(&repo, &["log", "-1", "--format=%b", "main"]).1;
        assert!(
            body.contains("( ^ >    Built with PenPen"),
            "the penguin signs: {body}"
        );
        assert!(
            !body.contains("AI review"),
            "no review happened, none is claimed: {body}"
        );
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&dir);
    }
}
