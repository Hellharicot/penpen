//! Git, as CODE mode uses it: the work branch, commit subjects, and what an agent must not move.
use crate::base::IS_STDIN_TERMINAL;
use crate::domain::ui_port::choose;
use crate::infra::sys::{current_branch, git};

use anyhow::{Context, Result, bail};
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

pub(in crate::infra::harness) fn git_ok(args: &[&str]) -> Result<bool> {
    Ok(git(args)?.0)
}

/// Empty when there is no commit.
pub fn head_commit() -> String {
    match git(&["rev-parse", "-q", "--verify", "HEAD"]) {
        Ok((true, commit, _)) => commit.trim().to_string(),
        _ => String::new(),
    }
}

pub fn is_git_repo() -> bool {
    git_ok(&["rev-parse", "--is-inside-work-tree"]).unwrap_or(false)
}

/// `"{branch}|{HEAD}|{sha256(git status)}"`: what the harness left behind.
///
/// New commits on the base branch do not change it; any change in the working tree
/// does, untracked files included.
pub fn repo_fingerprint() -> Result<String> {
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
        crate::base::sha256(&status)
    ))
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

pub(in crate::infra::harness) const GITIGNORE: &str =
    "/target/\nnode_modules/\n__pycache__/\n.venv/\n.env\n";

/// Without one, what a build produces would be committed with the tasks. Nothing is done
/// without the user: `ask` gets the question. Returns whether the file was created.
pub(in crate::infra::harness) fn ensure_gitignore(
    repo: &Path,
    ask: &dyn Fn(&str) -> bool,
) -> Result<bool> {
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

pub(in crate::infra::harness) fn repo_root() -> Result<PathBuf> {
    let (ok, root, stderr) = git(&["rev-parse", "--show-toplevel"])?;
    if !ok {
        bail!("Not in a Git repository: {}", stderr.trim());
    }
    Ok(PathBuf::from(root.trim()))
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

pub(in crate::infra::harness) fn branch_of(repo: &str) -> Option<String> {
    let (ok, name, _) = git(&["-C", repo, "symbolic-ref", "-q", "--short", "HEAD"]).ok()?;
    ok.then(|| name.trim().to_string())
}

pub(in crate::infra::harness) fn commit_of(repo: &str, branch: &str) -> Option<String> {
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
        _ => choose(
            "Which branch does the work start from, and go back to?",
            &names,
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

pub fn checkout_workbench(parent: &str) -> Result<()> {
    let workbench = workbench_branch(parent);
    let (ok, _, stderr) = git(&["checkout", &workbench])?;
    if !ok {
        bail!("Unable to switch to `{workbench}`: {}", stderr.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::timestamp;
    use crate::infra::harness::test_support::CWD_TEST_LOCK;
    use crate::infra::sys::run_command_with_output;
    use std::env;
    use std::fs::{create_dir_all, write};
    use std::path::{Path, PathBuf};

    const PENPEN_BRANCH: &str = "penpen/main";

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
            let fp1 = repo_fingerprint().unwrap();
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
            let fp2 = repo_fingerprint().unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp1, fp2)
        };

        assert_eq!(
            fp1, fp2,
            "base-branch commit must not change the fingerprint"
        );
        assert!(!crate::infra::harness::board::state::repo_changed(
            Some(&fp1),
            &fp2
        ));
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
            let fp_a = repo_fingerprint().unwrap();
            env::set_current_dir(&repo_b).unwrap();
            let fp_b = repo_fingerprint().unwrap();
            env::set_current_dir(cwd).unwrap();
            (fp_a, fp_b)
        };

        assert_ne!(
            fp_a, fp_b,
            "different repo dirs must yield different fingerprints"
        );
        assert!(crate::infra::harness::board::state::repo_changed(
            Some(&fp_a),
            &fp_b
        ));
        let _ = std::fs::remove_dir_all(&root);
    }
}
