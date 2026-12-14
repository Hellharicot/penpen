//! The sandbox of the `test_commands`. What they write to the project is thrown away, but for
//! lock files. What they generate, in folders that Git ignores, stays for the next ones: they
//! would build everything again each time.
use super::{
    Access, Change, Kind, Sandbox, ignored_files, is_opaque, is_same_file, is_whiteout,
    make_readable, remove_tree, sorted_names,
};
use crate::config::paths::sandbox_dir;
use crate::harness::command_policy::Plan;
use crate::harness::outline::is_lock_file;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const PREFIX: &str = "checks-";
const UNUSED_AFTER: Duration = Duration::from_secs(30 * 24 * 3600);

pub struct Checks {
    sandbox: Sandbox,
    /// For the tests that run at the same time as another, in a pipe: two cannot write to the
    /// same place.
    others: Vec<Sandbox>,
    /// While it is held, no other PenPen uses what is kept. `None` when one does: nothing is
    /// kept then.
    _lock: Option<File>,
}

/// What became of what the commands wrote, besides what they generated.
#[derive(Debug, Default)]
pub struct Outcome {
    pub written: Vec<String>,
    pub thrown_away: Vec<String>,
}

#[derive(Default)]
struct Found {
    /// Ignored by Git.
    generated: Vec<PathBuf>,
    /// The other folders that are also in the project, each before what it has.
    folders: Vec<PathBuf>,
    /// All the rest, and whether Git ignores it.
    entries: Vec<(PathBuf, bool)>,
}

impl Checks {
    /// `None` when there is no sandbox for this project.
    pub fn new(cwd: &Path) -> Result<Option<Self>> {
        let Some(root) = Sandbox::root_of(cwd)? else {
            return Ok(None);
        };
        let hash = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
        let store = sandbox_dir().join(format!("{PREFIX}{}", &hash[..16]));
        let Some(lock) = lock(&store)? else {
            return Ok(Some(Self {
                sandbox: Sandbox::over(root)?,
                others: vec![],
                _lock: None,
            }));
        };
        lock.set_modified(SystemTime::now())?;
        let sandbox = Sandbox::kept_in(root, store)?;
        let checks = Self {
            sandbox,
            others: vec![],
            _lock: Some(lock),
        };
        // Of a command that was interrupted.
        checks.settle(false)?;
        Ok(Some(checks))
    }

    /// What reads after a test sees what it generated, as in `npm run build && grep x dist/y`.
    pub fn wrap(&mut self, plan: &mut Plan) -> Result<()> {
        let cwd = plan.cwd.clone();
        let mut has_run = false;
        for pipeline in &mut plan.pipelines {
            let has_tests = pipeline.commands.iter().any(|v| v.needs_sandbox());
            let mut is_first = true;
            for step in &mut pipeline.commands {
                if step.needs_sandbox() {
                    step.wrapper = match is_first {
                        true => self.sandbox.wrapper(&cwd, Access::Write),
                        false => {
                            let other = Sandbox::over(self.sandbox.root.clone())?;
                            let wrapper = other.wrapper(&cwd, Access::Write);
                            self.others.push(other);
                            wrapper
                        }
                    };
                    is_first = false;
                } else if has_run && !has_tests && !step.is_oracle {
                    step.wrapper = self.sandbox.wrapper(&cwd, Access::Read);
                }
            }
            has_run |= has_tests;
        }
        Ok(())
    }

    /// To call once the commands are done.
    pub fn finish(self, is_complete: bool) -> Result<Outcome> {
        self.settle(is_complete)
    }

    /// Leaves only what was generated, and is not older than what the project has.
    fn settle(&self, with_locks: bool) -> Result<Outcome> {
        let upper = self.sandbox.upper();
        make_readable(&upper);
        let found = self.find()?;
        let mut outcome = Outcome::default();
        let mut has_changed_sources = false;
        for (path, is_ignored) in &found.entries {
            let (new, real) = (upper.join(path), self.sandbox.root.join(path));
            let meta = fs::symlink_metadata(&new)?;
            let before = fs::symlink_metadata(&real).ok();
            let is_unchanged = match &before {
                None => is_whiteout(&meta),
                Some(_) => meta.is_file() && is_same_file(&meta, &new, before.as_ref(), &real)?,
            };
            if *is_ignored || is_unchanged {
                continue;
            }
            let name = path.display().to_string();
            if meta.is_file() && is_lock_file(&name) {
                let change = Change {
                    path: path.clone(),
                    kind: Kind::File,
                    is_folder: false,
                };
                match with_locks && self.sandbox.apply(&[&change]).is_ok() {
                    true => outcome.written.push(name),
                    false => outcome.thrown_away.push(name),
                }
                continue;
            }
            has_changed_sources |= before.is_some();
            outcome.thrown_away.push(name);
        }
        if has_changed_sources {
            // What was built from them would pass for what is built from the real ones, which
            // are older.
            remove_tree(&upper);
            fs::create_dir_all(&upper)?;
            return Ok(outcome);
        }
        for (path, _) in &found.entries {
            remove(&upper.join(path))?;
        }
        for folder in &found.generated {
            self.remove_outdated(folder)?;
        }
        for folder in found.folders.iter().rev() {
            // Fails on those that still have something.
            let _ = fs::remove_dir(upper.join(folder));
        }
        Ok(outcome)
    }

    /// Does not look in what was generated, which can be large.
    fn find(&self) -> Result<Found> {
        let (upper, root) = (self.sandbox.upper(), &self.sandbox.root);
        let mut found = Found::default();
        let mut level = vec![PathBuf::new()];
        while !level.is_empty() {
            let mut entries = vec![];
            for folder in level.drain(..) {
                for name in sorted_names(&upper.join(&folder))? {
                    let path = folder.join(name);
                    let is_folder = fs::symlink_metadata(upper.join(&path))?.is_dir();
                    entries.push((path, is_folder));
                }
            }
            let names = entries.iter().map(|(path, v)| (path.as_path(), *v));
            let ignored = ignored_files(root, names)?;
            for (path, is_folder) in entries {
                // Where the real one is mounted.
                if path.ends_with(".git") {
                    found.entries.push((path, true));
                    continue;
                }
                let is_ignored = ignored.contains(&path);
                let is_in_project =
                    fs::symlink_metadata(root.join(&path)).is_ok_and(|v| v.is_dir());
                if is_folder && is_ignored {
                    found.generated.push(path);
                } else if is_folder && is_in_project && !is_opaque(&upper.join(&path)) {
                    level.push(path.clone());
                    found.folders.push(path);
                } else {
                    found.entries.push((path, is_ignored));
                }
            }
        }
        Ok(found)
    }

    /// What is kept only adds files to the project, or newer ones: it must not hide what the
    /// user built since.
    fn remove_outdated(&self, folder: &Path) -> Result<()> {
        let (new, real) = (
            self.sandbox.upper().join(folder),
            self.sandbox.root.join(folder),
        );
        let before = fs::symlink_metadata(&real).ok();
        if before.is_some_and(|v| !v.is_dir() || is_opaque(&new)) {
            return remove(&new);
        }
        for name in sorted_names(&new)? {
            let path = folder.join(name);
            let new = self.sandbox.upper().join(&path);
            let meta = fs::symlink_metadata(&new)?;
            if meta.is_dir() {
                self.remove_outdated(&path)?;
                continue;
            }
            let before = fs::symlink_metadata(self.sandbox.root.join(&path)).ok();
            let is_outdated = match before {
                Some(before) => before.is_dir() || before.modified()? > meta.modified()?,
                None => false,
            };
            if is_outdated || is_whiteout(&meta) {
                fs::remove_file(&new)?;
            }
        }
        Ok(())
    }
}

fn remove(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path)?.is_dir() {
        true => remove_tree(path),
        false => fs::remove_file(path)?,
    }
    Ok(())
}

/// `None` when another command holds it.
fn lock(store: &Path) -> Result<Option<File>> {
    fs::create_dir_all(store).with_context(|| format!("Unable to create {store:?}"))?;
    let mut options = File::options();
    let file = options.create(true).truncate(false).write(true);
    let file = file.open(store.join("lock"))?;
    Ok(file.try_lock().is_ok().then_some(file))
}

/// Of projects that are no longer worked on.
pub fn remove_unused(store: &Path) {
    let name = store.file_name().unwrap_or_default().to_string_lossy();
    let used = fs::metadata(store.join("lock")).and_then(|v| v.modified());
    let is_unused = used.is_ok_and(|v| v.elapsed().is_ok_and(|v| v > UNUSED_AFTER));
    if name.starts_with(PREFIX) && is_unused && matches!(lock(store), Ok(Some(_))) {
        remove_tree(store);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::tests::project;
    use super::{Checks, Outcome};
    use crate::config::settings::HarnessSettings;
    use crate::harness::command_policy::CommandPolicy;
    use crate::harness::command_runner::{Job, run};

    use serde_json::Value;

    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    async fn check(dir: &Path, line: &str) -> (Value, Outcome) {
        check_for(dir, line, 20).await
    }

    async fn check_for(dir: &Path, line: &str, secs: u64) -> (Value, Outcome) {
        let settings = HarnessSettings {
            test_commands: vec!["sh -c".into()],
            ..Default::default()
        };
        let policy = CommandPolicy::new(&settings, dir).unwrap();
        let mut plan = policy.check(line).unwrap();
        let mut checks = Checks::new(dir).unwrap().unwrap();
        checks.wrap(&mut plan).unwrap();
        let timeout = Duration::from_secs(secs);
        let output = run(Job::Plan(plan), timeout, 1000, None).await.unwrap();
        let is_complete = output["timed_out"] == false;
        (output, checks.finish(is_complete).unwrap())
    }

    #[tokio::test]
    async fn only_what_is_generated_stays_and_only_for_the_tests() {
        let Some(dir) = project("checks") else { return };
        let line = "sh -c 'mkdir -p target new && echo 1 > target/built && echo x > new/x.txt'";
        let (output, outcome) = check(&dir, line).await;
        assert_eq!(output["exit_code"], 0, "{output}");
        assert_eq!(outcome.thrown_away, ["new"]);
        assert!(!dir.join("target").exists() && !dir.join("new").exists());

        let (output, _) = check(&dir, "sh -c 'cat target/built; ls -d new 2>&1 | wc -c'").await;
        let text = output["output"].as_str().unwrap();
        assert!(text.starts_with("1\n"), "{output}");
        let (output, _) = check(&dir, "sh -c 'test -e new'").await;
        assert_eq!(output["exit_code"], 1, "{output}");

        // What the user built since wins, also over what a test deleted.
        std::thread::sleep(Duration::from_millis(20));
        fs::create_dir(dir.join("target")).unwrap();
        fs::write(dir.join("target/built"), "2\n").unwrap();
        for line in ["cat target/built", "cat target/built; rm target/built"] {
            let (output, _) = check(&dir, &format!("sh -c '{line}'")).await;
            assert_eq!(output["output"], "2\n", "{line}");
        }
        let (output, _) = check(&dir, "sh -c 'cat target/built'").await;
        assert_eq!(output["output"], "2\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn nothing_stays_that_was_built_from_changed_sources() {
        let Some(dir) = project("sources") else {
            return;
        };
        for change in [
            "echo fixed > a.txt",
            "rm a.txt",
            "rm -r folder; mkdir folder",
        ] {
            let line = format!("sh -c 'mkdir -p target; echo x > target/built; {change}'");
            let (_, outcome) = check(&dir, &line).await;
            assert_eq!(outcome.thrown_away.len(), 1, "{change}: {outcome:?}");
            let (output, _) = check(&dir, "sh -c 'test -e target/built'").await;
            assert_eq!(output["exit_code"], 1, "{change}");
        }
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "one\ntwo\n");
        assert!(dir.join("folder/c.txt").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn lock_files_are_written_to_the_project() {
        let Some(dir) = project("locks") else { return };
        let line = "sh -c 'echo v > Cargo.lock; echo v > folder/go.sum'";
        let (_, outcome) = check(&dir, line).await;
        assert_eq!(outcome.written, ["Cargo.lock", "folder/go.sum"]);
        assert_eq!(fs::read_to_string(dir.join("Cargo.lock")).unwrap(), "v\n");
        // Through a link, it could be any file.
        let outside = dir.with_extension("outside");
        let line = format!("sh -c 'ln -s {} yarn.lock'", outside.display());
        let (_, outcome) = check(&dir, &line).await;
        assert_eq!(outcome.thrown_away, ["yarn.lock"]);
        let (output, outcome) = check_for(&dir, "sh -c 'echo w > Cargo.lock; sleep 9'", 1).await;
        assert_eq!(output["timed_out"], true);
        assert!(outcome.written.is_empty(), "{outcome:?}");
        assert_eq!(fs::read_to_string(dir.join("Cargo.lock")).unwrap(), "v\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn what_follows_a_test_sees_what_it_generated() {
        let Some(dir) = project("follow") else { return };
        for (line, code, text) in [
            (
                "sh -c 'mkdir target; echo a > target/x' && cat target/x | grep a",
                0,
                "a\n",
            ),
            ("sh -c 'echo b > target/x' && ! grep a target/x", 0, ""),
            (
                "sh -c 'echo c >> target/x' && sh -c 'cat target/x'",
                0,
                "b\nc\n",
            ),
            // Both at once, then one that failed.
            ("sh -c 'echo d' | sh -c 'cat; echo e > new'", 0, "d\n"),
            ("sh -c 'exit 3' | tail -5", 3, ""),
        ] {
            let (output, _) = check(&dir, line).await;
            assert_eq!(output["exit_code"], code, "{line}: {output}");
            assert_eq!(output["output"], text, "{line}");
        }
        // The agent sees its command, not what runs it.
        let (output, _) = check(&dir, "sh -c 'exit 0' && echo a").await;
        assert_eq!(output["commands"][0]["command"], "sh -c exit 0");
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn two_at_once_do_not_share_what_they_write() {
        let Some(dir) = project("twice") else { return };
        let first = Checks::new(&dir).unwrap().unwrap();
        let (output, _) = check(&dir, "sh -c 'mkdir target; echo a > target/x'").await;
        assert_eq!(output["exit_code"], 0, "{output}");
        first.finish(true).unwrap();
        let (output, _) = check(&dir, "sh -c 'test -e target/x'").await;
        assert_eq!(output["exit_code"], 1, "{output}");
        fs::remove_dir_all(dir).unwrap();
    }
}
