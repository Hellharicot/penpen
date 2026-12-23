//! Git as agents run it without asking: only to read. A repository can name programs for Git
//! to run, in its settings, so these are turned off.
use super::dotfiles;
use crate::infra::storage::private_variables;
use crate::infra::sys::git_command;

use anyhow::{Result, bail};

use std::path::Path;
use std::process::{Command, Stdio};

const SETTINGS: [&str; 10] = [
    "core.hooksPath=/dev/null",
    "diff.submodule=short",
    "status.submoduleSummary=false",
    "submodule.recurse=false",
    // `remerge` runs merge drivers.
    "log.diffMerges=separate",
    "log.showSignature=false",
    "gpg.program=false",
    "gpg.openpgp.program=false",
    "gpg.x509.program=false",
    "gpg.ssh.program=false",
];

/// `git` with `args`, a subcommand that reads, to run in `cwd`. `hides_dotfiles` is for what
/// an agent asked: the checks of PenPen see all that changed.
pub fn reading_git(cwd: &Path, args: &[&str], hides_dotfiles: bool) -> Result<Command> {
    let at = usize::from(args.first() == Some(&"--no-pager"));
    let (head, rest) = args.split_at((at + 1).min(args.len()));
    let subcommand = head.get(at).copied().unwrap_or_default();
    if hides_dotfiles && matches!(subcommand, "show" | "diff" | "diff-tree") {
        check_named_files(cwd, rest)?;
    }

    let mut command = isolated_git(cwd);
    for setting in without_its_programs(cwd)? {
        command.args(["-c", setting.as_str()]);
    }
    let options: &[&str] = match subcommand {
        "diff" | "diff-tree" | "log" | "show" => &[
            "--no-ext-diff",
            "--no-textconv",
            // Looking into a submodule would run the programs of its own settings.
            "--ignore-submodules=dirty",
        ],
        "status" => &["--ignore-submodules=dirty"],
        // An empty `blame.ignoreRevsFile` would not stop Git from quoting that file.
        "blame" => &["--no-textconv", "--no-ignore-revs-file"],
        "grep" => &["--no-textconv"],
        _ => &[],
    };
    command.args(head).args(options).args(rest);
    let shows_diffs = match subcommand {
        "diff" | "diff-tree" | "show" | "grep" => true,
        // Only with a patch: with paths, `git log` leaves out commits, such as merges.
        "log" => rest.iter().any(|v| is_patch_option(v)),
        _ => false,
    };
    if shows_diffs {
        if hides_dotfiles {
            command.args(dotfiles::GIT);
        } else {
            command.args(dotfiles::PRIVATE_GIT);
        }
    }
    Ok(command)
}

fn is_patch_option(arg: &str) -> bool {
    let long = [
        "--patch",
        "--unified",
        "--word-diff",
        "--color-words",
        "--function-context",
        "--binary",
    ];
    let short = ["-p", "-u", "-U", "-W", "-c", "-m"];
    long.iter().chain(&short).any(|v| arg.starts_with(v))
}

/// A file or a folder given by its id has no name, so it could be a dotfile.
fn check_named_files(cwd: &Path, args: &[&str]) -> Result<()> {
    for arg in args.iter().filter(|v| !v.starts_with('-')) {
        let object = arg.split(':').next().unwrap_or_default();
        if object.is_empty() {
            continue;
        }
        let kind = query(cwd, &["cat-file", "-t", &format!("{object}^{{}}")]);
        if kind.is_some_and(|v| matches!(v.trim(), "blob" | "tree")) {
            bail!("`{arg}` has no name to check: give it as `<commit>:<path>`");
        }
    }
    Ok(())
}

fn isolated_git(cwd: &Path) -> Command {
    let mut command = git_command();
    for setting in SETTINGS {
        command.args(["-c", setting]);
    }
    for name in private_variables() {
        command.env_remove(name);
    }
    command
        // A partial clone fetches what it misses, with the programs of its settings.
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("GIT_NO_LAZY_FETCH", "1")
        // Reading does not write the index, which also runs hooks.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(cwd)
        .stdin(Stdio::null());
    command
}

fn query(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = isolated_git(cwd).args(args).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    output.status.success().then_some(text)
}

/// Settings that turn off the filters and hooks that the repository names. Those of the user,
/// such as Git LFS, stay.
fn without_its_programs(cwd: &Path) -> Result<Vec<String>> {
    let list = ["config", "--list", "--name-only", "-z"];
    let keys: Vec<String> = match query(cwd, &[&list[..], &["--show-scope"]].concat()) {
        Some(listed) => {
            let fields: Vec<&str> = listed.split('\0').collect();
            let (pairs, _) = fields.as_chunks::<2>();
            let own = pairs
                .iter()
                .filter(|v| matches!(v[0], "local" | "worktree"));
            own.map(|v| v[1].to_string()).collect()
        }
        // Before Git 2.26, which does not say whose they are: all of them.
        None => {
            let listed = query(cwd, &list).unwrap_or_default();
            listed.split('\0').map(String::from).collect()
        }
    };
    let mut settings = vec![];
    for key in keys {
        let Some((driver, _)) = key.rsplit_once('.') else {
            continue;
        };
        let off: &[&str] = if driver.starts_with("filter.") {
            &["clean=", "smudge=", "process=", "required=false"]
        } else if driver.starts_with("hook.") {
            &["enabled=false"]
        } else {
            continue;
        };
        if driver.contains('=') {
            bail!("`{driver}` cannot be turned off, so Git does not run here without asking");
        }
        settings.extend(off.iter().map(|v| format!("{driver}.{v}")));
    }
    settings.sort();
    settings.dedup();
    Ok(settings)
}

#[cfg(all(test, unix))]
mod tests {
    use super::reading_git;
    use crate::infra::sys::git_command;

    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    struct Repo(PathBuf);

    impl Repo {
        fn new(tag: &str) -> Self {
            let name = format!("penpen-reading-{tag}-{}", std::process::id());
            let repo = Self(std::env::temp_dir().join(name));
            let _ = fs::remove_dir_all(&repo.0);
            fs::create_dir_all(repo.0.join("sub")).unwrap();
            repo.git(&["init", "-q"]);
            repo.write(".gitattributes", "a diff=x filter=x\n");
            for file in ["a", ".env", "sub/.env"] {
                repo.write(file, "first\n");
            }
            repo.git(&["add", "-A", "-f"]);
            repo.git(&["commit", "-qm", "first"]);
            repo
        }

        fn write(&self, file: &str, text: &str) {
            fs::write(self.0.join(file), text).unwrap();
        }

        fn git(&self, args: &[&str]) -> String {
            let output = git_command()
                .args(["-c", "user.name=a", "-c", "user.email=a@b"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(&self.0)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        }

        fn read(&self, cwd: &Path, args: &[&str], hides: bool) -> String {
            match reading_git(&self.0.join(cwd), args, hides) {
                Ok(mut command) => {
                    let output = command.output().unwrap();
                    String::from_utf8([output.stdout, output.stderr].concat()).unwrap()
                }
                Err(err) => format!("{err:#}"),
            }
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn no_setting_of_the_repository_runs_a_program() {
        for key in [
            "core.fsmonitor",
            "diff.external",
            "diff.x.command",
            "diff.x.textconv",
            "filter.x.clean",
            "filter.x.process",
        ] {
            let repo = Repo::new("programs");
            let program = repo.0.join("program.sh");
            let ran = repo.0.join("ran");
            repo.write(
                "program.sh",
                &format!("#!/bin/sh\ntouch '{}'\n", ran.display()),
            );
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            repo.write("a", "changed\n");
            repo.git(&["config", key, &program.display().to_string()]);
            for args in [
                &["status"][..],
                &["diff"],
                &["log", "-p"],
                &["show"],
                &["blame", "a"],
            ] {
                repo.read(Path::new(""), args, true);
            }
            assert!(!ran.exists(), "{key} ran");
        }
    }

    #[test]
    fn diffs_leave_out_dotfiles() {
        let repo = Repo::new("dotfiles");
        for file in ["a", ".env", "sub/.env"] {
            repo.write(file, "secret\n");
        }
        repo.git(&["commit", "-qam", "second"]);
        for file in ["a", ".env", "sub/.env"] {
            repo.write(file, "secret, changed\n");
        }
        for cwd in ["", "sub"] {
            for args in [
                &["diff"][..],
                &["log", "-p"],
                &["show"],
                &["diff", "HEAD~1"],
            ] {
                let shown = repo.read(Path::new(cwd), args, true);
                assert!(shown.contains("a/a"), "{cwd} {args:?}: {shown}");
                assert!(!shown.contains(".env"), "{cwd} {args:?}: {shown}");
                // As the checks of PenPen run them.
                assert!(repo.read(Path::new(cwd), args, false).contains(".env"));
            }
        }
        assert!(
            repo.read(Path::new(""), &["log", "--oneline"], true)
                .contains("second")
        );
        assert_eq!(
            repo.read(Path::new(""), &["show", "HEAD:a"], true),
            "secret\n"
        );
        for args in [&["show", "HEAD", "HEAD:a"][..], &["show", ":/second"]] {
            let shown = repo.read(Path::new(""), args, true);
            assert!(!shown.contains(".env"), "{args:?}: {shown}");
        }
        let (blob, tree) = (
            repo.git(&["rev-parse", "HEAD:.env"]),
            repo.git(&["rev-parse", "HEAD:sub"]),
        );
        let (blob, tree) = (blob.trim(), tree.trim());
        let by_tree = format!("{tree}:.env");
        for args in [
            &["show", blob][..],
            &["show", &by_tree],
            &["diff", blob, blob],
        ] {
            let shown = repo.read(Path::new(""), args, true);
            assert!(shown.contains("no name"), "{args:?}: {shown}");
        }
    }
}
