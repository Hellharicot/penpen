//! Runs a command where it can harm nothing, then gives what it changed in the project, for the
//! user to accept.
//!
//! Made with Bubblewrap (Linux only). The command sees the system, the toolchains of the user
//! and the project. It has no network, no keys, and nothing else of the home folder. What it
//! writes in the project goes to a folder of its own, put over the real one. `.git` is
//! read-only: its hooks and its settings run programs.
use super::command_policy::Plan;
use super::command_runner::shell_plan;
use crate::config::paths::sandbox_dir;
use crate::utils::{git_command, new_uuid_v4};

use anyhow::{Context, Result, bail};
use fancy_regex::Regex;

use std::collections::HashSet;
use std::env;
use std::fs::{self, Metadata};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::SystemTime;

pub mod checks;

const BWRAP: &str = "bwrap";

/// Of the system. `/etc` is where programs look for their settings and certificates.
const SYSTEM: [&str; 9] = [
    "/usr", "/etc", "/opt", "/nix", "/bin", "/sbin", "/lib", "/lib32", "/lib64",
];

/// Of the home folder, besides what is in the `PATH`. Never a file with credentials: see also
/// `HIDDEN` and `public_settings`.
const TOOLCHAINS: [&str; 15] = [
    ".bun",
    ".cargo/bin",
    ".cargo/git",
    ".cargo/registry",
    ".config/git/ignore",
    ".deno",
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

/// Folders with credentials, in those above.
const HIDDEN: [&str; 1] = [".local/share/uv/credentials"];

/// What tests that use Git need of the user's settings. The rest may hold keys.
const GIT_SETTINGS: [&str; 4] = [
    "core.autocrlf",
    "init.defaultBranch",
    "user.email",
    "user.name",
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

/// Why this machine has no sandbox, if so.
static PROBLEM: LazyLock<Option<String>> = LazyLock::new(|| {
    if !cfg!(target_os = "linux") {
        return Some("it only exists on Linux".into());
    }
    if which::which(BWRAP).is_err() {
        return Some(format!("`{BWRAP}` is not installed"));
    }
    remove_leftovers();
    let dir = sandbox_dir().join(format!("{}-check", std::process::id()));
    let check = || -> Result<Option<String>> {
        fs::create_dir_all(&dir)?;
        let sandbox = Sandbox::over(dir.canonicalize()?)?;
        let wrapper = sandbox.wrapper(&sandbox.root, Access::Write);
        let mut command = Command::new(&wrapper[0]);
        command.args(&wrapper[1..]).arg("true");
        let output = command.stdin(Stdio::null()).output()?;
        let error = String::from_utf8_lossy(&output.stderr);
        Ok((!output.status.success()).then(|| describe_failure(&error)))
    };
    let problem = check().unwrap_or_else(|err| Some(err.to_string()));
    let _ = fs::remove_dir_all(&dir);
    problem
});

fn describe_failure(error: &str) -> String {
    match error.contains("nknown option") {
        true => format!("`{BWRAP}` is too old: it needs version 0.11 or later"),
        false => {
            let line = error.lines().next().unwrap_or("no reason given");
            format!("`{BWRAP}` does not work here ({line})")
        }
    }
}

/// Of a PenPen that was killed.
fn remove_leftovers() {
    for entry in fs::read_dir(sandbox_dir()).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let pid = name.split('-').next().and_then(|v| v.parse::<u32>().ok());
        if pid.is_some_and(|v| !Path::new("/proc").join(v.to_string()).exists()) {
            remove_tree(&entry.path());
        }
        checks::remove_unused(&entry.path());
    }
}

/// Also when a command, or the system, left folders there that cannot be listed.
fn remove_tree(folder: &Path) {
    if fs::remove_dir_all(folder).is_err() {
        make_readable(folder);
        let _ = fs::remove_dir_all(folder);
    }
}

fn make_readable(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(folder, fs::Permissions::from_mode(0o700));
    }
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|v| v.is_dir()) {
            make_readable(&entry.path());
        }
    }
}

/// Whether this machine can run commands this way.
pub fn is_available() -> bool {
    problem().is_none()
}

pub fn problem() -> Option<&'static str> {
    PROBLEM.as_deref()
}

/// Settings of the home folder that may hold keys: only what is safe of them.
static PUBLIC_SETTINGS: LazyLock<Vec<(&str, String)>> = LazyLock::new(|| {
    let mut files = vec![];
    if let Some(home) = dirs::home_dir()
        && let Ok(text) = fs::read_to_string(home.join(".cargo/config.toml"))
    {
        files.push((".cargo/config.toml", without_secrets(&text)));
    }
    let mut lines = String::new();
    for name in GIT_SETTINGS {
        let output = git_command()
            .args(["config", "--global", "--get", name])
            .output();
        let Some(output) = output.ok().filter(|v| v.status.success()) else {
            continue;
        };
        let value = String::from_utf8_lossy(&output.stdout);
        let value = value.trim_end_matches('\n').replace('\\', "\\\\");
        let value = value.replace('"', "\\\"").replace('\n', "\\n");
        let (section, key) = name.split_once('.').unwrap_or((name, ""));
        lines += &format!("[{section}]\n\t{key} = \"{value}\"\n");
    }
    files.push((".gitconfig", lines));
    files
});

/// The settings of Cargo, without the tokens of registries.
fn without_secrets(toml: &str) -> String {
    let pattern = r#"(?i)((?:token|secret-key|password)["']?\s*=\s*)("[^"\n]*"|'[^'\n]*')"#;
    let secret = Regex::new(pattern).expect("a valid pattern");
    secret.replace_all(toml, "$1\"\"").into_owned()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Access {
    Write,
    /// What others wrote. Several can read at once.
    Read,
}

/// What one command may write to, deleted with it unless it is kept.
pub struct Sandbox {
    root: PathBuf,
    /// Has `upper`, with what changed, and `work`, which the system needs.
    store: PathBuf,
    /// Then it also has `cache`, for the `~/.cache` of the commands.
    is_kept: bool,
    started: SystemTime,
}

impl Sandbox {
    /// `None` where there is none.
    pub fn new(cwd: &Path) -> Result<Option<Self>> {
        Self::root_of(cwd)?.map(Self::over).transpose()
    }

    /// The folder to put it over. `None` where there is no sandbox, or when it would show the
    /// home folder, or its own files.
    fn root_of(cwd: &Path) -> Result<Option<PathBuf>> {
        if !is_available() {
            return Ok(None);
        }
        let cwd = cwd.canonicalize()?;
        let root = git_path(&cwd, "--show-toplevel").unwrap_or(cwd);
        let home = dirs::home_dir().and_then(|v| v.canonicalize().ok());
        let store = sandbox_dir().canonicalize()?;
        let is_too_wide = root.parent().is_none()
            || home.is_none_or(|v| v.starts_with(&root))
            || store.starts_with(&root);
        Ok((!is_too_wide).then_some(root))
    }

    fn over(root: PathBuf) -> Result<Self> {
        let store = sandbox_dir().join(format!("{}-{}", std::process::id(), new_uuid_v4()));
        Self::make(root, store, false)
    }

    /// Keeps what is written there for the next one.
    fn kept_in(root: PathBuf, store: PathBuf) -> Result<Self> {
        // Not `work`, which the system wants empty.
        remove_tree(&store.join("work"));
        fs::create_dir_all(store.join("cache"))?;
        Self::make(root, store, true)
    }

    fn make(root: PathBuf, store: PathBuf, is_kept: bool) -> Result<Self> {
        for name in ["upper", "work"] {
            fs::create_dir_all(store.join(name))
                .with_context(|| format!("Unable to create {store:?}"))?;
        }
        for (i, (_, text)) in PUBLIC_SETTINGS.iter().enumerate() {
            fs::write(store.join(format!("settings-{i}")), text)?;
        }
        Ok(Self {
            root,
            store,
            is_kept,
            started: SystemTime::now(),
        })
    }

    fn upper(&self) -> PathBuf {
        self.store.join("upper")
    }

    pub fn plan(&self, line: &str, cwd: &Path) -> Plan {
        let wrapper = self.wrapper(cwd, Access::Write);
        shell_plan(line.to_string(), self.root.clone(), wrapper)
    }

    /// What to put before a program and its arguments.
    fn wrapper(&self, cwd: &Path, access: Access) -> Vec<String> {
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
            if self.is_kept {
                let cache = self.store.join("cache");
                let shown = home.join(".cache");
                add(&["--bind", &cache.to_string_lossy(), &shown.to_string_lossy()]);
            }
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
            for path in HIDDEN.iter().map(|v| home.join(v)).filter(|v| v.exists()) {
                add(&["--tmpfs", &path.to_string_lossy()]);
            }
            for (i, (name, _)) in PUBLIC_SETTINGS.iter().enumerate() {
                let path = self.store.join(format!("settings-{i}"));
                let shown = home.join(name);
                add(&[
                    "--ro-bind",
                    &path.to_string_lossy(),
                    &shown.to_string_lossy(),
                ]);
            }
        }
        let root = self.root.to_string_lossy();
        let upper = self.upper().to_string_lossy().into_owned();
        let work = self.store.join("work").to_string_lossy().into_owned();
        add(&["--overlay-src", &root]);
        match access {
            Access::Write => add(&["--overlay", &upper, &work, &root]),
            Access::Read => add(&["--overlay-src", &upper, "--ro-overlay", &root]),
        }
        for name in ["--git-common-dir", "--absolute-git-dir"] {
            if let Some(path) = git_path(&self.root, name) {
                let path = path.to_string_lossy();
                add(&["--ro-bind", &path, &path]);
            }
        }
        add(&["--chdir", &cwd.to_string_lossy(), "--"]);
        argv
    }

    /// What the command changed in the project.
    pub fn changes(self) -> Result<Changes> {
        let mut list = vec![];
        make_readable(&self.upper());
        self.collect(Path::new(""), &mut list)?;
        let names = list.iter().map(|v| (v.path.as_path(), v.is_folder));
        let ignored = ignored_files(&self.root, names)?;
        let (ignored, list) = list.into_iter().partition(|v| ignored.contains(&v.path));
        Ok(Changes {
            sandbox: self,
            list,
            ignored,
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
            let was_folder = before.as_ref().is_some_and(|v| v.is_dir());
            let mut push = |kind| {
                let is_folder = kind == Kind::Folder || kind == Kind::Deleted && was_folder;
                list.push(Change {
                    path: path.clone(),
                    kind,
                    is_folder,
                });
            };
            if is_whiteout(&meta) {
                if before.is_some() {
                    push(Kind::Deleted);
                }
            } else if meta.is_dir() {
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
                let meta = fs::symlink_metadata(self.root.join(&path));
                list.push(Change {
                    path,
                    kind: Kind::Deleted,
                    is_folder: meta.is_ok_and(|v| v.is_dir()),
                });
            }
        }
        Ok(())
    }

    /// Writes nothing if one of these files changed since.
    fn apply(&self, list: &[&Change]) -> Result<()> {
        for change in list {
            let real = self.root.join(&change.path);
            if let Some(path) = changed_since(&real, self.started) {
                let path = path.strip_prefix(&self.root).unwrap_or(&path);
                bail!(
                    "`{}` changed meanwhile: nothing was written",
                    path.display()
                );
            }
        }
        for change in list {
            self.apply_one(change)
                .with_context(|| format!("Unable to write `{}`", change.path.display()))?;
        }
        Ok(())
    }

    /// Never through a link, which could lead out of the project.
    fn apply_one(&self, change: &Change) -> Result<()> {
        let real = self.root.join(&change.path);
        let new = self.upper().join(&change.path);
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

impl Drop for Sandbox {
    fn drop(&mut self) {
        if !self.is_kept {
            remove_tree(&self.store);
        }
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
    /// Now, or before it was deleted.
    is_folder: bool,
}

pub struct Changes {
    sandbox: Sandbox,
    list: Vec<Change>,
    /// By Git: what tools generate, which would bury the rest, but also files such as `.env`.
    ignored: Vec<Change>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty() && self.ignored.is_empty()
    }

    /// Whether there is something that Git does not ignore.
    pub fn has_shown(&self) -> bool {
        !self.list.is_empty()
    }

    pub fn files(&self) -> Vec<String> {
        file_names(&self.list)
    }

    pub fn ignored_files(&self) -> Vec<String> {
        file_names(&self.ignored)
    }

    /// As `git diff` shows it, one title per file.
    pub fn diff(&self) -> Result<Vec<String>> {
        self.diff_of(&self.list)
    }

    pub fn ignored_diff(&self) -> Result<Vec<String>> {
        self.diff_of(&self.ignored)
    }

    fn diff_of(&self, list: &[Change]) -> Result<Vec<String>> {
        let mut lines = vec![];
        for change in list {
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
        Ok(lines)
    }

    /// Does the same in the project. What Git ignores is left out, unless the user wants it.
    pub fn apply(&self, with_ignored: bool) -> Result<()> {
        let ignored = self.ignored.iter().filter(|_| with_ignored);
        // Folders still come before what they have.
        let mut list: Vec<_> = self.list.iter().chain(ignored).collect();
        list.sort_by(|a, b| a.path.cmp(&b.path));
        self.sandbox.apply(&list)
    }
}

fn file_names(list: &[Change]) -> Vec<String> {
    let files = list.iter().filter(|v| v.kind != Kind::Folder);
    files.map(|v| v.path.display().to_string()).collect()
}

/// The first file that changed there since then, or was put there. Also looks in folders, as
/// they are deleted with all they have.
fn changed_since(path: &Path, time: SystemTime) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    if changed_at(&meta).is_some_and(|v| v > time) {
        return Some(path.to_path_buf());
    }
    if !meta.is_dir() {
        return None;
    }
    let mut entries = fs::read_dir(path).into_iter().flatten().flatten();
    entries.find_map(|v| changed_since(&v.path(), time))
}

/// Unlike the time it was modified, a file keeps no older one when it is moved or copied.
#[cfg(unix)]
fn changed_at(meta: &Metadata) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    let (secs, nanos) = (meta.ctime().try_into().ok()?, meta.ctime_nsec() as u32);
    Some(SystemTime::UNIX_EPOCH + std::time::Duration::new(secs, nanos))
}

#[cfg(not(unix))]
fn changed_at(meta: &Metadata) -> Option<SystemTime> {
    meta.modified().ok()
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
    let output = git_command()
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

/// Each file comes with whether it is a folder: it may no longer be there for Git to know.
fn ignored_files<'a>(
    root: &Path,
    files: impl Iterator<Item = (&'a Path, bool)>,
) -> Result<HashSet<PathBuf>> {
    let name = |(path, is_folder): (&Path, bool)| match is_folder {
        true => format!("{}/", path.display()),
        false => path.display().to_string(),
    };
    let names: Vec<_> = files.map(name).collect();
    if names.is_empty() {
        return Ok(Default::default());
    }
    let mut child = git_command()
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
    Ok(found
        .map(|v| PathBuf::from(v.trim_end_matches('/')))
        .collect())
}

/// `None` outside of a repository.
fn git_path(folder: &Path, name: &str) -> Option<PathBuf> {
    let mut command = git_command();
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
    pub fn project(tag: &str) -> Option<PathBuf> {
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
        let step = &plan.pipelines[0].commands[0];
        let mut command = Command::new(&step.wrapper[0]);
        command.args(&step.wrapper[1..]).args(&step.argv);
        let output = command.output().unwrap();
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
        assert!(!diff.iter().any(|v| v.contains("target")), "{diff:#?}");
        assert_eq!(changes.ignored_files(), ["target/y"]);
        let ignored = changes.ignored_diff().unwrap();
        assert!(ignored.iter().any(|v| v == "+y"), "{ignored:#?}");

        changes.apply(false).unwrap();
        assert!(!dir.join("target").exists());
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "one\n2\n");
        assert!(!dir.join("b.txt").exists());
        assert_eq!(fs::read_to_string(dir.join("new/x.txt")).unwrap(), "x\n");
        let (_, generated) = run(&dir, "mkdir target && echo y > target/y");
        assert!(!generated.has_shown() && !generated.is_empty());
        generated.apply(true).unwrap();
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
        changes.apply(true).unwrap();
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
        let error = changes.apply(true).unwrap_err().to_string();
        assert!(error.contains("`b.txt` changed meanwhile"), "{error}");
        assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap(), "one\ntwo\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn work_done_meanwhile_in_a_deleted_folder_is_not_lost() {
        let Some(dir) = project("nested") else {
            return;
        };
        let older = dir.with_extension("older");
        fs::write(&older, "older\n").unwrap();
        for is_moved in [false, true] {
            let (_, changes) = run(&dir, "rm -r folder");
            std::thread::sleep(std::time::Duration::from_millis(20));
            match is_moved {
                // It keeps the time it was modified.
                true => fs::rename(&older, dir.join("folder/c.txt")).unwrap(),
                false => fs::write(dir.join("folder/c.txt"), "user\n").unwrap(),
            }
            let error = changes.apply(false).unwrap_err().to_string();
            assert!(error.contains("`folder"), "{error}");
            assert!(dir.join("folder/c.txt").exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_is_left_of_folders_that_cannot_be_listed() {
        let Some(dir) = project("unlisted") else {
            return;
        };
        let (_, changes) = run(&dir, "mkdir -p x/y && echo z > x/y/z && chmod 000 x/y x");
        assert_eq!(changes.files(), ["x/y/z"]);
        let store = changes.sandbox.store.clone();
        drop(changes);
        assert!(!store.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_are_shown_without_their_secrets() {
        let toml = "[registries.mine]\nindex = \"sparse+https://x\"\ntoken = \"abc\"\n\
                    [registry]\nother = { token='abc', index = \"y\" }\n\
                    [build]\nrustflags = [\"-C\", \"link-arg=-fuse-ld=mold\"]\n";
        let shown = super::without_secrets(toml);
        assert!(!shown.contains("abc"), "{shown}");
        assert!(shown.contains("token=\"\", index = \"y\""), "{shown}");
        assert!(shown.contains("mold") && shown.contains("sparse+https://x"));
    }

    #[test]
    fn the_user_is_told_why_there_is_no_sandbox() {
        let old = super::describe_failure("bwrap: Unknown option --overlay-src\n");
        assert!(old.contains("0.11"), "{old}");
        let other = super::describe_failure("bwrap: setting up uid map: Permission denied\n");
        assert!(other.contains("uid map"), "{other}");
    }
}
