//! Runs a command where it can harm nothing, then gives what it changed in the project, for the
//! user to accept.
//!
//! Made with Bubblewrap (Linux only). The command sees the system, the toolchains of the user
//! and the project. It has no network, no keys, and nothing else of the home folder. What it
//! writes in the project goes to a folder of its own, put over the real one. `.git` is
//! read-only: its hooks and its settings run programs.
use super::command_policy::{Joint, Pipeline, Plan, Step, Stream};
use crate::config::paths::sandbox_dir;
use crate::utils::{SHELL, new_uuid_v4};

use anyhow::{Context, Result, bail};

use std::collections::HashSet;
use std::env;
use std::fs::{self, Metadata};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::SystemTime;

const BWRAP: &str = "bwrap";

/// Of the system. `/etc` is where programs look for their settings and certificates.
const SYSTEM: [&str; 9] = [
    "/usr", "/etc", "/opt", "/nix", "/bin", "/sbin", "/lib", "/lib32", "/lib64",
];

/// Of the home folder, besides what is in the `PATH`. Never a folder with credentials.
const TOOLCHAINS: [&str; 17] = [
    ".bun",
    ".cargo/bin",
    ".cargo/config.toml",
    ".cargo/git",
    ".cargo/registry",
    ".config/git/ignore",
    ".deno",
    ".gitconfig",
    ".local/bin",
    ".local/lib",
    ".local/share/mise",
    ".local/share/pnpm",
    ".local/share/uv",
    ".nvm",
    ".pyenv",
    ".rustup",
    "go",
];

/// The others may hold keys.
const VARIABLES: [&str; 15] = [
    "CARGO_HOME",
    "GOPATH",
    "HOME",
    "JAVA_HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LOGNAME",
    "NVM_DIR",
    "PATH",
    "PYENV_ROOT",
    "RUSTUP_HOME",
    "SHELL",
    "TZ",
    "USER",
];

static IS_AVAILABLE: LazyLock<bool> = LazyLock::new(|| {
    let dir = sandbox_dir().join(format!("{}-check", std::process::id()));
    let check = || -> Result<bool> {
        fs::create_dir_all(&dir)?;
        let sandbox = Sandbox::over(dir.canonicalize()?)?;
        let plan = sandbox.plan("true", &sandbox.root);
        let argv = &plan.pipelines[0].commands[0].argv;
        let mut command = Command::new(&argv[0]);
        command.args(&argv[1..]).stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        Ok(command.status()?.success())
    };
    let is_available = cfg!(target_os = "linux") && check().unwrap_or(false);
    let _ = fs::remove_dir_all(&dir);
    is_available
});

/// Whether this machine can run commands this way.
pub fn is_available() -> bool {
    *IS_AVAILABLE
}

/// What one command may write to, deleted with it.
pub struct Sandbox {
    root: PathBuf,
    /// Has `upper`, with what changed, and `work`, which the system needs.
    store: PathBuf,
    started: SystemTime,
}

impl Sandbox {
    /// `None` where there is none, or when it would show the home folder.
    pub fn new(cwd: &Path) -> Result<Option<Self>> {
        if !is_available() {
            return Ok(None);
        }
        let cwd = cwd.canonicalize()?;
        let root = git_path(&cwd, "--show-toplevel").unwrap_or_else(|| cwd.clone());
        let home = dirs::home_dir().and_then(|v| v.canonicalize().ok());
        if root.parent().is_none() || home.is_none_or(|v| v.starts_with(&root)) {
            return Ok(None);
        }
        Self::over(root).map(Some)
    }

    fn over(root: PathBuf) -> Result<Self> {
        let store = sandbox_dir().join(format!("{}-{}", std::process::id(), new_uuid_v4()));
        for name in ["upper", "work"] {
            fs::create_dir_all(store.join(name))
                .with_context(|| format!("Unable to create {store:?}"))?;
        }
        Ok(Self {
            root,
            store,
            started: SystemTime::now(),
        })
    }

    fn upper(&self) -> PathBuf {
        self.store.join("upper")
    }

    pub fn plan(&self, line: &str, cwd: &Path) -> Plan {
        let mut argv = vec![BWRAP.to_string()];
        let mut add = |args: &[&str]| argv.extend(args.iter().map(|v| v.to_string()));
        add(&["--unshare-all", "--die-with-parent", "--new-session"]);
        add(&["--clearenv"]);
        for name in VARIABLES {
            if let Ok(value) = env::var(name) {
                add(&["--setenv", name, &value]);
            }
        }
        for path in SYSTEM {
            match fs::read_link(path) {
                Ok(target) => add(&["--symlink", &target.to_string_lossy(), path]),
                Err(_) => add(&["--ro-bind-try", path, path]),
            }
        }
        add(&["--proc", "/proc", "--dev", "/dev"]);
        // Empty: the sockets there lead out.
        for path in ["/tmp", "/var/tmp", "/run"] {
            add(&["--tmpfs", path]);
        }
        if let Some(home) = dirs::home_dir() {
            add(&["--tmpfs", &home.to_string_lossy()]);
            let in_path = env::var_os("PATH").unwrap_or_default();
            let in_path = env::split_paths(&in_path).filter(|v| v.starts_with(&home) && *v != home);
            let shown: Vec<_> = TOOLCHAINS.iter().map(|v| home.join(v)).collect();
            let others: Vec<_> = in_path
                .filter(|v| !shown.iter().any(|shown| v.starts_with(shown)))
                .collect();
            for path in shown.iter().chain(&others) {
                let path = path.to_string_lossy();
                add(&["--ro-bind-try", &path, &path]);
            }
        }
        let root = self.root.to_string_lossy();
        let upper = self.upper().to_string_lossy().into_owned();
        let work = self.store.join("work").to_string_lossy().into_owned();
        add(&["--overlay-src", &root, "--overlay", &upper, &work, &root]);
        for name in ["--git-common-dir", "--absolute-git-dir"] {
            if let Some(path) = git_path(&self.root, name) {
                let path = path.to_string_lossy();
                add(&["--ro-bind", &path, &path]);
            }
        }
        add(&["--chdir", &cwd.to_string_lossy(), "--"]);
        add(&[&SHELL.cmd, &SHELL.arg, line]);

        let step = Step {
            argv,
            stdout: Stream::Out,
            stderr: Stream::Err,
            is_oracle: false,
        };
        Plan {
            cwd: self.root.clone(),
            pipelines: vec![Pipeline {
                joint: Joint::Always,
                is_negated: false,
                commands: vec![step],
            }],
        }
    }

    /// What the command changed in the project.
    pub fn changes(self) -> Result<Changes> {
        let mut list = vec![];
        self.collect(Path::new(""), &mut list)?;
        let names = list.iter().map(|v| v.path.as_path());
        let ignored = ignored_files(&self.root, names)?;
        for change in &mut list {
            change.is_ignored = ignored.contains(&change.path);
        }
        Ok(Changes {
            sandbox: self,
            list,
        })
    }

    /// Folders come before what they have.
    fn collect(&self, folder: &Path, list: &mut Vec<Change>) -> Result<()> {
        for name in sorted_names(&self.upper().join(folder))? {
            let path = folder.join(&name);
            if path.ends_with(".git") {
                continue;
            }
            let (new, real) = (self.upper().join(&path), self.root.join(&path));
            let meta = fs::symlink_metadata(&new)?;
            let before = fs::symlink_metadata(&real).ok();
            let mut push = |kind| list.push(Change::new(path.clone(), kind));
            if is_whiteout(&meta) {
                if before.is_some() {
                    push(Kind::Deleted);
                }
            } else if meta.is_dir() {
                let was_folder = before.is_some_and(|v| v.is_dir());
                if !was_folder {
                    push(Kind::Folder);
                } else if is_opaque(&new) {
                    self.collect_hidden(&path, list)?;
                }
                self.collect(&path, list)?;
            } else if meta.is_symlink() {
                if fs::read_link(&real).ok() != Some(fs::read_link(&new)?) {
                    push(Kind::Link);
                }
            } else if meta.is_file() && !is_same_file(&meta, &new, before.as_ref(), &real)? {
                push(Kind::File);
            }
        }
        Ok(())
    }

    /// The folder was deleted, then made again: nothing remains of what it had.
    fn collect_hidden(&self, folder: &Path, list: &mut Vec<Change>) -> Result<()> {
        for name in sorted_names(&self.root.join(folder))? {
            let path = folder.join(&name);
            if !path.ends_with(".git") && fs::symlink_metadata(self.upper().join(&path)).is_err() {
                list.push(Change::new(path, Kind::Deleted));
            }
        }
        Ok(())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // The system leaves a folder there that cannot even be listed.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let left = self.store.join("work").join("work");
            let _ = fs::set_permissions(left, fs::Permissions::from_mode(0o700));
        }
        let _ = fs::remove_dir_all(&self.store);
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Deleted,
    Folder,
    File,
    Link,
}

#[derive(Debug)]
struct Change {
    /// From the root of the project.
    path: PathBuf,
    kind: Kind,
    /// By Git: what tools generate, which would bury the rest.
    is_ignored: bool,
}

impl Change {
    fn new(path: PathBuf, kind: Kind) -> Self {
        Self {
            path,
            kind,
            is_ignored: false,
        }
    }
}

pub struct Changes {
    sandbox: Sandbox,
    list: Vec<Change>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    pub fn files(&self) -> Vec<String> {
        let shown = self.list.iter().filter(|v| !v.is_ignored);
        let files = shown.filter(|v| v.kind != Kind::Folder);
        files.map(|v| v.path.display().to_string()).collect()
    }

    /// As `git diff` shows it, one title per file.
    pub fn diff(&self) -> Result<Vec<String>> {
        let mut lines = vec![];
        for change in self.list.iter().filter(|v| !v.is_ignored) {
            let name = change.path.display();
            let real = self.sandbox.root.join(&change.path);
            let new = self.sandbox.upper().join(&change.path);
            let before = fs::symlink_metadata(&real).ok();
            match change.kind {
                Kind::Folder if before.is_none() => {}
                Kind::Folder => lines.push(format!("● {name}: replaced by a folder")),
                Kind::Link => {
                    let target = fs::read_link(&new)?;
                    lines.push(format!("● {name}: link to {}", target.display()));
                }
                Kind::Deleted if before.as_ref().is_some_and(|v| v.is_dir()) => {
                    lines.push(format!("● {name}/: folder deleted, with all it has"));
                }
                Kind::Deleted => {
                    lines.push(format!("● {name}: deleted"));
                    lines.extend(diff_files(&real, Path::new("/dev/null"))?);
                }
                Kind::File => {
                    let is_changed = before.as_ref().is_some_and(|v| v.is_file());
                    lines.push(match is_changed {
                        true => format!("● {name}"),
                        false => format!("● {name}: new"),
                    });
                    if let Some(before) = before.filter(|_| is_changed) {
                        let modes = (mode(&before), mode(&fs::metadata(&new)?));
                        if modes.0 != modes.1 {
                            lines.push(format!("mode {:o} → {:o}", modes.0, modes.1));
                        }
                        lines.extend(diff_files(&real, &new)?);
                    } else {
                        lines.extend(diff_files(Path::new("/dev/null"), &new)?);
                    }
                }
            }
        }
        let ignored = self.list.iter().filter(|v| v.is_ignored);
        let ignored: Vec<_> = ignored.filter(|v| v.kind != Kind::Folder).collect();
        if let Some(first) = ignored.first() {
            lines.push(format!(
                "● {} files that Git ignores, such as {}",
                ignored.len(),
                first.path.display()
            ));
        }
        Ok(lines)
    }

    /// Does the same in the project. Nothing if one of these files changed since.
    pub fn apply(&self) -> Result<()> {
        for change in &self.list {
            let real = self.sandbox.root.join(&change.path);
            let modified = fs::symlink_metadata(&real).and_then(|v| v.modified());
            if modified.is_ok_and(|v| v > self.sandbox.started) {
                bail!(
                    "`{}` changed meanwhile: nothing was written",
                    change.path.display()
                );
            }
        }
        for change in &self.list {
            self.apply_one(change)
                .with_context(|| format!("Unable to write `{}`", change.path.display()))?;
        }
        Ok(())
    }

    /// Never through a link, which could lead out of the project.
    fn apply_one(&self, change: &Change) -> Result<()> {
        let real = self.sandbox.root.join(&change.path);
        let new = self.sandbox.upper().join(&change.path);
        let before = fs::symlink_metadata(&real).ok();
        let is_rewritten =
            change.kind == Kind::File && before.as_ref().is_some_and(|v| v.is_file());
        if let Some(before) = before.filter(|_| !is_rewritten) {
            match before.is_dir() {
                true => fs::remove_dir_all(&real)?,
                false => fs::remove_file(&real)?,
            }
        }
        match change.kind {
            Kind::Deleted => {}
            Kind::Folder => fs::create_dir(&real)?,
            Kind::File => {
                fs::copy(&new, &real)?;
            }
            Kind::Link => {
                #[cfg(unix)]
                std::os::unix::fs::symlink(fs::read_link(&new)?, &real)?;
            }
        }
        Ok(())
    }
}

fn sorted_names(folder: &Path) -> Result<Vec<std::ffi::OsString>> {
    let entries = fs::read_dir(folder).with_context(|| format!("Unable to read {folder:?}"))?;
    let names: std::io::Result<Vec<_>> = entries.map(|v| Ok(v?.file_name())).collect();
    let mut names = names?;
    names.sort();
    Ok(names)
}

fn is_same_file(
    meta: &Metadata,
    new: &Path,
    before: Option<&Metadata>,
    real: &Path,
) -> Result<bool> {
    let Some(before) = before.filter(|v| v.is_file()) else {
        return Ok(false);
    };
    Ok(before.len() == meta.len()
        && mode(before) == mode(meta)
        && fs::read(real)? == fs::read(new)?)
}

/// The lines of the changes, without what names the files.
fn diff_files(before: &Path, after: &Path) -> Result<Vec<String>> {
    let output = Command::new("git")
        .args([
            "diff",
            "--no-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--",
        ])
        .args([before, after])
        .output()
        .context("Unable to run `git diff`")?;
    let text = String::from_utf8_lossy(&output.stdout);
    if text.lines().any(|v| v.starts_with("Binary files ")) {
        return Ok(vec!["(not text)".to_string()]);
    }
    let lines = text.lines().skip_while(|v| !v.starts_with("@@"));
    Ok(lines.map(|v| v.to_string()).collect())
}

fn ignored_files<'a>(
    root: &Path,
    files: impl Iterator<Item = &'a Path>,
) -> Result<HashSet<PathBuf>> {
    let names: Vec<_> = files.map(|v| v.to_string_lossy()).collect();
    if names.is_empty() {
        return Ok(Default::default());
    }
    let mut child = Command::new("git")
        .args(["check-ignore", "-z", "--stdin"])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Unable to run `git check-ignore`")?;
    let mut stdin = child.stdin.take().context("No input for Git")?;
    let input = names.join("\0");
    // Git answers as it reads: both would wait for each other on a long list.
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let output = child.wait_with_output()?;
    let _ = writer.join();
    let found = String::from_utf8_lossy(&output.stdout);
    let found = found.split('\0').filter(|v| !v.is_empty());
    Ok(found.map(PathBuf::from).collect())
}

/// `None` outside of a repository.
fn git_path(folder: &Path, name: &str) -> Option<PathBuf> {
    let mut command = Command::new("git");
    command.args(["rev-parse", name]).current_dir(folder);
    let output = command.output().ok().filter(|v| v.status.success())?;
    let path = String::from_utf8(output.stdout).ok()?;
    folder.join(path.trim_end_matches('\n')).canonicalize().ok()
}

#[cfg(unix)]
fn mode(meta: &Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o7777
}

#[cfg(not(unix))]
fn mode(_meta: &Metadata) -> u32 {
    0
}

/// How the system marks what was deleted.
#[cfg(target_os = "linux")]
fn is_whiteout(meta: &Metadata) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    meta.file_type().is_char_device() && meta.rdev() == 0
}

#[cfg(not(target_os = "linux"))]
fn is_whiteout(_meta: &Metadata) -> bool {
    false
}

/// How the system marks a folder that hides the one it is put over.
#[cfg(target_os = "linux")]
fn is_opaque(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return false;
    };
    let mut value = [0u8; 1];
    // SAFETY: both strings end with a zero, and one byte at most is written in `value`.
    let length = unsafe {
        libc::lgetxattr(
            path.as_ptr(),
            c"user.overlay.opaque".as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
        )
    };
    length == 1 && value == *b"y"
}

#[cfg(not(target_os = "linux"))]
fn is_opaque(_folder: &Path) -> bool {
    false
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{Changes, Sandbox, is_available};

    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// A repository with a few files. `None` where there is no sandbox.
    fn project(tag: &str) -> Option<PathBuf> {
        if !is_available() {
            eprintln!("skipped: no sandbox here");
            return None;
        }
        let dir = std::env::temp_dir().join(format!("penpen-sandbox-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("folder")).unwrap();
        for (name, text) in [
            ("a.txt", "one\ntwo\n"),
            ("b.txt", "b\n"),
            ("folder/c.txt", "c\n"),
            ("folder/d.txt", "d\n"),
            (".gitignore", "target\n"),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        let mut git = Command::new("git");
        let status = git.args(["init", "-q"]).current_dir(&dir).status();
        assert!(status.unwrap().success());
        Some(dir.canonicalize().unwrap())
    }

    fn run(dir: &Path, line: &str) -> (String, Changes) {
        let sandbox = Sandbox::new(dir).unwrap().unwrap();
        let plan = sandbox.plan(line, dir);
        let argv = &plan.pipelines[0].commands[0].argv;
        let output = Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
        let output = [output.stdout, output.stderr].concat();
        let output = String::from_utf8_lossy(&output).into_owned();
        (output, sandbox.changes().unwrap())
    }

    #[test]
    fn nothing_changes_before_it_is_accepted() {
        let Some(dir) = project("accept") else { return };
        let line = "sed -i s/two/2/ a.txt && rm b.txt && mkdir new && echo x > new/x.txt \
                    && mkdir target && echo y > target/y && chmod +x folder/c.txt";
        let (output, changes) = run(&dir, line);
        assert_eq!(output, "");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "one\ntwo\n");
        assert!(dir.join("b.txt").exists() && !dir.join("new").exists());

        assert_eq!(
            changes.files(),
            ["a.txt", "b.txt", "folder/c.txt", "new/x.txt"]
        );
        let diff = changes.diff().unwrap();
        for line in [
            "● a.txt",
            "-two",
            "+2",
            "● b.txt: deleted",
            "-b",
            "● new/x.txt: new",
            "+x",
        ] {
            assert!(diff.iter().any(|v| v == line), "{line}: {diff:#?}");
        }
        assert!(
            diff.iter().any(|v| v.starts_with("mode 644 → ")),
            "{diff:#?}"
        );
        let last = diff.last().unwrap();
        assert_eq!(last, "● 1 files that Git ignores, such as target/y");

        changes.apply().unwrap();
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n2\n");
        assert!(!dir.join("b.txt").exists());
        assert_eq!(fs::read_to_string(dir.join("new/x.txt")).unwrap(), "x\n");
        assert!(dir.join("target/y").exists());
        let store = changes.sandbox.store.clone();
        drop(changes);
        assert!(!store.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_is_replaced_by_something_else_is_replaced() {
        let Some(dir) = project("replace") else {
            return;
        };
        let outside = dir.with_extension("outside");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
        // Made again, the folder has nothing of what it had.
        let line = "rm -r folder && mkdir folder && echo n > folder/d.txt && rm a.txt && mkdir a.txt \
                    && rm link && mkdir link && echo l > link/l.txt && rm b.txt && ln -s a.txt b.txt";
        let (output, changes) = run(&dir, line);
        assert_eq!(output, "");
        changes.apply().unwrap();
        assert!(!dir.join("folder/c.txt").exists());
        assert_eq!(fs::read_to_string(dir.join("folder/d.txt")).unwrap(), "n\n");
        assert!(dir.join("a.txt").is_dir());
        assert_eq!(fs::read_to_string(dir.join("link/l.txt")).unwrap(), "l\n");
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        assert_eq!(
            fs::read_link(dir.join("b.txt")).unwrap(),
            Path::new("a.txt")
        );
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn the_rest_of_the_machine_is_out_of_reach() {
        let Some(dir) = project("reach") else { return };
        // SAFETY: tests run on a single thread.
        unsafe { std::env::set_var("PENPEN_TEST_API_KEY", "secret") };
        let line = "env | grep -c secret; ls -A ~ | grep -c -e ssh -e zsh; \
                    touch /usr/x ~/x /tmp/x 2>&1 | grep -c 'usr/x'; \
                    cat /proc/net/dev | grep -c -e eth -e wl -e enp; \
                    echo x 2>/dev/null >> .git/config || echo no; git status --short | grep -c a.txt";
        let (output, changes) = run(&dir, line);
        // SAFETY: as above.
        unsafe { std::env::remove_var("PENPEN_TEST_API_KEY") };
        let lines: Vec<_> = output.lines().filter(|v| v.len() < 4).collect();
        assert_eq!(lines, ["0", "0", "1", "0", "no", "1"], "{output}");
        assert!(changes.is_empty());
        let home = dirs::home_dir().unwrap();
        assert!(!home.join("x").exists());
        assert!(Sandbox::new(&home).unwrap().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn work_done_meanwhile_is_not_lost() {
        let Some(dir) = project("meanwhile") else {
            return;
        };
        let (_, changes) = run(&dir, "echo agent > a.txt; echo agent > b.txt");
        fs::write(dir.join("b.txt"), "user\n").unwrap();
        let error = changes.apply().unwrap_err().to_string();
        assert!(error.contains("`b.txt` changed meanwhile"), "{error}");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "one\ntwo\n");
        fs::remove_dir_all(dir).unwrap();
    }
}
