//! Where `_tester` works: a copy of the branch, which is thrown away with the tests it added.
//! Only its report goes back, with those tests as text and what the harness saw it run.
//!
//! The copy is a repository of its own, rather than a worktree: that would share the branches,
//! the settings and the hooks of the user.
use crate::chat::AppContext;
use crate::config::paths::tester_dir;
use crate::function::truncate_tool_output_with;
use crate::harness::flow::dev_state::{dev_state, dev_state_mut};
use crate::harness::sandbox::lsp::real_path;
use crate::harness::sandbox::snapshot::{Snapshot, git_in};
use crate::harness::workspace::project::project_root;
use crate::utils::ui::say;
use crate::utils::{new_uuid_v4, sha256, temp_file};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

const COMMIT: [&str; 15] = [
    "-c",
    "user.name=PenPen",
    "-c",
    "user.email=penpen@localhost",
    "-c",
    "commit.gpgsign=false",
    "-c",
    "core.hooksPath=/dev/null",
    "commit",
    "-q",
    "--allow-empty",
    "--no-verify",
    "--cleanup=verbatim",
    "-m",
    "the branch to test",
];

/// Deleted when dropped, however the tester ends.
#[derive(Debug)]
pub struct TesterCopy {
    root: PathBuf,
    /// The branch as the tester got it: what it may only add to.
    original: Snapshot,
    /// Kept from one copy to the next, or each would build all the dependencies again.
    build_dir: PathBuf,
    runs: Mutex<Vec<Value>>,
}

impl TesterCopy {
    /// With what is not committed yet, but not what Git ignores.
    pub fn create(project: &Path) -> Result<Self> {
        let base = tester_dir();
        fs::create_dir_all(&base)
            .with_context(|| format!("Unable to create `{}`", base.display()))?;
        let (base, project) = (base.canonicalize()?, project.canonicalize()?);
        if base.starts_with(&project) {
            bail!("The cache of PenPen is in the project: the tester needs a folder outside of it");
        }
        let root = base.join(format!("copy-{}", new_uuid_v4()));
        let id: String = sha256(&project.to_string_lossy())
            .chars()
            .take(12)
            .collect();
        let build_dir = base.join(format!("build-{id}"));
        fs::create_dir(&root)?;
        let filled = Self::fill(&project, &root);
        let original = match filled {
            Ok(original) => original,
            Err(err) => {
                let _ = fs::remove_dir_all(&root);
                return Err(err.context("Unable to copy the branch for the tester"));
            }
        };
        Ok(Self {
            root,
            original,
            build_dir,
            runs: Default::default(),
        })
    }

    fn fill(project: &Path, root: &Path) -> Result<Snapshot> {
        let branch = Snapshot::take(project)?;
        // Not `git archive`: its `export-ignore` often leaves the tests out.
        let index = temp_file("-tester-index-", "");
        // Git adds names with `/`, which the `\\?\` paths of Windows do not take.
        let prefix = format!("--prefix={}/", real_path(root)?.display());
        let exported = git_in(project, &["read-tree", &branch.tree], Some(&index))
            .and_then(|_| git_in(project, &["checkout-index", "-a", &prefix], Some(&index)));
        let _ = fs::remove_file(&index);
        exported?;
        git_in(root, &["init", "-q", "--template="], None)?;
        // Forced, as files can be both tracked and ignored.
        git_in(root, &["add", "-A", "-f"], None)?;
        git_in(root, &COMMIT, None)?;
        Snapshot::of_commit(root, "HEAD")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn original(&self) -> &Snapshot {
        &self.original
    }

    /// Also keeps builds of changed code out of a build folder that the user shares between
    /// projects.
    pub fn env(&self) -> Vec<(String, String)> {
        let build_dir = self.build_dir.to_string_lossy().into_owned();
        vec![("CARGO_TARGET_DIR".to_string(), build_dir)]
    }

    pub fn record_run(&self, command: &str, output: &Value) {
        let run = json!({"command": command, "exit_code": output["exit_code"]});
        self.runs
            .lock()
            .unwrap_or_else(|v| v.into_inner())
            .push(run);
    }

    /// For the reviewer, who would otherwise only have what the tester says.
    fn evidence(&self, max_chars: usize) -> Result<(Value, String)> {
        let now = Snapshot::take(&self.root)?;
        let diff = self.original.diff(&now)?.join("\n");
        let runs = self.runs.lock().unwrap_or_else(|v| v.into_inner()).clone();
        Ok((runs.into(), truncate_tool_output_with(diff, max_chars)))
    }
}

impl Drop for TesterCopy {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.root) {
            let root = self.root.display();
            say!(
                Warning,
                "The copy of the tester is still in `{root}`: {err}"
            );
        }
    }
}

/// The copy, while it is the tester's turn.
pub struct TesterTurn {
    config: AppContext,
    copy: Arc<TesterCopy>,
    project: PathBuf,
    before: String,
}

impl TesterTurn {
    pub fn start(config: &AppContext) -> Result<Self> {
        let project = project_root()?;
        let copy = Arc::new(TesterCopy::create(&project)?);
        let before = state_of(&project)?;
        dev_state_mut(&mut config.conversation.write()).tester_copy = Some(copy.clone());
        Ok(Self {
            config: config.clone(),
            copy,
            project,
            before,
        })
    }

    /// Adds to the output of `ask_tester` what the harness saw.
    pub fn report(&self, output: &mut Value) -> Result<()> {
        let max_chars = self.config.settings.tools.read().max_tool_output_chars;
        let (runs, tests) = self.copy.evidence(max_chars)?;
        output["tests_run"] = runs;
        output["tests_added"] = tests.into();
        output["thrown_away"] =
            "These tests are not on the branch: quote in `review.md` those that show a defect"
                .into();
        // Nothing stops a program from writing elsewhere with an absolute path.
        if state_of(&self.project)? != self.before {
            let warning = "the project changed while the tester worked in its copy";
            say!(Warning, "Check `git status`: {warning}.");
            output["warning"] = warning.into();
        }
        Ok(())
    }
}

impl Drop for TesterTurn {
    fn drop(&mut self) {
        dev_state_mut(&mut self.config.conversation.write()).tester_copy = None;
    }
}

/// A tester that asked the reviewer, with its copy and its conversation, until the answer.
struct Waiting {
    session: String,
    turn: TesterTurn,
}

static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

fn waiting() -> MutexGuard<'static, Option<Waiting>> {
    WAITING.lock().unwrap_or_else(|err| err.into_inner())
}

/// Keeps the tester until the reviewer answers its question.
pub fn wait(session: &str, turn: TesterTurn) {
    let session = session.to_string();
    *waiting() = Some(Waiting { session, turn });
}

/// The tester that waits for an answer, and the name of its conversation.
pub fn resume() -> Option<(String, TesterTurn)> {
    waiting().take().map(|v| (v.session, v.turn))
}

/// Deletes its copy: the reviewer asked something else, or the phase changed.
pub fn forget_waiting() {
    waiting().take();
}

/// Its files, commit and branch.
fn state_of(project: &Path) -> Result<String> {
    let tree = Snapshot::take(project)?.tree;
    let head = git_in(
        project,
        &["rev-parse", "HEAD", "--abbrev-ref", "HEAD"],
        None,
    )?;
    Ok(format!("{tree}\n{head}"))
}

/// `None` for the other agents. The tester never falls back on the project.
pub fn current_copy(config: &AppContext) -> Result<Option<Arc<TesterCopy>>> {
    let conversation = config.conversation.read();
    let state = dev_state(&conversation);
    if state.pilot.as_deref() != Some("_tester") {
        return Ok(None);
    }
    let copy = state.tester_copy.clone();
    copy.map(Some)
        .context("_tester has no copy of the branch to work in, so nothing was done")
}

#[cfg(all(test, unix))]
mod tests {
    use super::TesterCopy;
    use crate::harness::sandbox::snapshot::git_in;

    use std::fs;

    #[test]
    fn the_copy_has_the_branch_as_it_is_and_nothing_of_the_repository() {
        let project = std::env::temp_dir().join(format!("penpen-copy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&project);
        fs::create_dir_all(project.join("tests")).unwrap();
        let git = |args: &[&str]| git_in(&project, args, None).unwrap();
        git(&["init", "-q", "-b", "main"]);
        for (file, text) in [
            (".gitignore", "secret.env\n"),
            (".gitattributes", "tests export-ignore\n"),
            ("tests/kept.txt", "a test\n"),
            ("secret.env", "KEY=x\n"),
            ("notes.txt", "committed\n"),
        ] {
            fs::write(project.join(file), text).unwrap();
        }
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
        ]);
        git(&["remote", "add", "origin", "https://example.invalid/x"]);
        fs::write(project.join("notes.txt"), "not committed\n").unwrap();
        let status = git(&["status", "--porcelain"]);

        let copy = TesterCopy::create(&project).unwrap();
        let root = copy.root().to_path_buf();
        let read = |file: &str| fs::read_to_string(root.join(file)).ok();
        assert_eq!(read("notes.txt").as_deref(), Some("not committed\n"));
        assert_eq!(read("tests/kept.txt").as_deref(), Some("a test\n"));
        assert_eq!(read("secret.env"), None);
        assert_eq!(git_in(&root, &["remote"], None).unwrap(), "");
        assert_eq!(git_in(&root, &["status", "--porcelain"], None).unwrap(), "");
        assert_eq!(git(&["worktree", "list"]).lines().count(), 1);
        assert_eq!(git(&["status", "--porcelain"]), status);

        drop(copy);
        assert!(!root.exists());
        fs::remove_dir_all(project).unwrap();
    }
}
