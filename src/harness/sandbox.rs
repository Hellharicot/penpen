//! Runs a command where it can only harm the project, which Git can put back: see `snapshot`.
//!
//! Made with Bubblewrap (Linux only). The command sees the system, the toolchains of the user
//! and the project. It has no network, no keys, and nothing else of the home folder. `.git` is
//! read-only: its hooks and its settings run programs.
use super::command_policy::Plan;
use super::command_runner::shell_plan;
use crate::config::paths::sandbox_dir;
use crate::utils::{git_command, new_uuid_v4};

use anyhow::{Context, Result};
use fancy_regex::Regex;
use ignore::WalkBuilder;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

const BWRAP: &str = "bwrap";

/// Of the system. `/etc` is where programs look for their settings and certificates.
const SYSTEM: [&str; 9] = [
    "/usr", "/etc", "/opt", "/nix", "/bin", "/sbin", "/lib", "/lib32", "/lib64",
];

/// Of the home folder, besides what is in the `PATH`. Never a file with credentials: see also
/// `HIDDEN` and `SETTINGS`.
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
    let check = || -> Result<Option<String>> {
        let root = env::temp_dir().canonicalize()?;
        let sandbox = Sandbox {
            cwd: root.clone(),
            root,
            is_repo: false,
            nested: vec![],
        };
        let wrapper = sandbox.wrapper(&sandbox.cwd, Access::Read)?;
        let mut command = Command::new(&wrapper[0]);
        command.args(&wrapper[1..]).arg("true");
        let output = command.stdin(Stdio::null()).output()?;
        let error = String::from_utf8_lossy(&output.stderr);
        Ok((!output.status.success()).then(|| describe_failure(&error)))
    };
    check().unwrap_or_else(|err| Some(err.to_string()))
});

fn describe_failure(error: &str) -> String {
    match error.contains("nknown option") {
        true => format!("`{BWRAP}` is too old: it needs version 0.5 or later"),
        false => {
            let line = error.lines().next().unwrap_or("no reason given");
            format!("`{BWRAP}` does not work here ({line})")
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

/// Settings of the home folder that may hold keys, and a copy with only what is safe of them.
static SETTINGS: LazyLock<Vec<(&str, PathBuf)>> = LazyLock::new(|| {
    let mut files = vec![(".gitconfig", public_git_settings())];
    if let Some(home) = dirs::home_dir()
        && let Ok(text) = fs::read_to_string(home.join(".cargo/config.toml"))
    {
        files.push((".cargo/config.toml", without_secrets(&text)));
    }
    let _ = fs::create_dir_all(sandbox_dir());
    let copies = files.into_iter().map(|(name, text)| {
        let copy = sandbox_dir().join(name.replace('/', "-"));
        let _ = fs::write(&copy, text);
        (name, copy)
    });
    copies.collect()
});

fn public_git_settings() -> String {
    let mut lines = String::new();
    for name in GIT_SETTINGS {
        let args = ["config", "--global", "--get", name];
        let output = git_command().args(args).output();
        let Some(output) = output.ok().filter(|v| v.status.success()) else {
            continue;
        };
        let value = String::from_utf8_lossy(&output.stdout);
        let value = value.trim_end_matches('\n').replace('\\', "\\\\");
        let value = value.replace('"', "\\\"").replace('\n', "\\n");
        let (section, key) = name.split_once('.').unwrap_or((name, ""));
        lines += &format!("[{section}]\n\t{key} = \"{value}\"\n");
    }
    lines
}

/// The settings of Cargo, without the tokens of registries.
fn without_secrets(toml: &str) -> String {
    let pattern = r#"(?i)((?:token|secret-key|password)["']?\s*=\s*)("[^"\n]*"|'[^'\n]*')"#;
    let secret = Regex::new(pattern).expect("a valid pattern");
    secret.replace_all(toml, "$1\"\"").into_owned()
}

/// What a command may write in the project.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Access {
    Read,
    /// Only folders that Git ignores, such as `target`: no one is asked, and nothing is undone.
    Generated,
    /// All that Git can put back, and what it ignores.
    Write,
    /// Also what other repositories in the project have, as submodules.
    Test,
}

pub struct Sandbox {
    pub root: PathBuf,
    cwd: PathBuf,
    /// Otherwise, nothing can be undone.
    pub is_repo: bool,
    /// The `.git` of other repositories in the project.
    nested: Vec<PathBuf>,
}

impl Sandbox {
    /// `None` where there is none, or when it would show the home folder.
    pub fn new(cwd: &Path) -> Result<Option<Self>> {
        if !is_available() {
            return Ok(None);
        }
        let cwd = cwd.canonicalize()?;
        let repo = git_path(&cwd, &["--show-toplevel"]);
        let is_repo = repo.is_some();
        let root = repo.unwrap_or_else(|| cwd.clone());
        let home = dirs::home_dir().and_then(|v| v.canonicalize().ok());
        if root.parent().is_none() || home.is_none_or(|v| v.starts_with(&root)) {
            return Ok(None);
        }
        let mut sandbox = Self {
            root,
            cwd,
            is_repo,
            nested: vec![],
        };
        sandbox.nested = sandbox.find_nested();
        Ok(Some(sandbox))
    }

    /// A line that only a shell can read.
    pub fn plan(&self, line: &str, access: Access) -> Result<Plan> {
        let wrapper = self.wrapper(&self.cwd, access)?;
        Ok(shell_plan(line.to_string(), self.cwd.clone(), wrapper))
    }

    /// Only what needs it. The others see what it wrote.
    pub fn wrap(&self, plan: &mut Plan) -> Result<()> {
        let access = match plan.has_oracle() {
            true => Access::Test,
            false => Access::Read,
        };
        let wrapper = self.wrapper(&plan.cwd, access)?;
        let steps = plan.pipelines.iter_mut().flat_map(|v| &mut v.commands);
        for step in steps.filter(|v| v.needs_sandbox()) {
            step.wrapper = wrapper.clone();
        }
        Ok(())
    }

    /// To call once the command is done. Git on this machine would run what the settings of a new
    /// repository say: this one is put aside. Returns where they were.
    pub fn finish(&self) -> Result<Vec<String>> {
        let found = self.find_nested();
        let mut names = vec![];
        for path in found.iter().filter(|v| !self.nested.contains(v)) {
            let aside = path.with_file_name(format!(".git-disabled-{}", new_uuid_v4()));
            fs::rename(path, aside).with_context(|| format!("Unable to disable {path:?}"))?;
            let name = path.strip_prefix(&self.root).unwrap_or(path);
            names.push(name.display().to_string());
        }
        Ok(names)
    }

    fn find_nested(&self) -> Vec<PathBuf> {
        let own = self.root.join(".git");
        let is_git = |v: &Path| v.file_name().is_some_and(|v| v == ".git");
        let mut builder = WalkBuilder::new(&self.root);
        // It does not go in the folders that Git ignores, as Git does not either.
        builder.hidden(false).ignore(false);
        builder.filter_entry(move |v| !v.path().parent().is_some_and(is_git));
        let entries = builder.build().flatten().map(|v| v.into_path());
        let mut found: Vec<_> = entries.filter(|v| is_git(v)).collect();
        // PenPen runs Git there, ignored or not.
        let above = self.cwd.ancestors().take_while(|v| *v != self.root);
        found.extend(above.map(|v| v.join(".git")).filter(|v| v.exists()));
        found.retain(|v| !self.is_repo || *v != own);
        found.sort();
        found.dedup();
        found
    }

    /// What to put before a program and its arguments.
    fn wrapper(&self, cwd: &Path, access: Access) -> Result<Vec<String>> {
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
            let shown = TOOLCHAINS.iter().map(|v| home.join(v));
            let in_path = programs().filter(|v| v.starts_with(&home) && *v != home);
            for path in shown.chain(in_path) {
                let path = path.to_string_lossy();
                add(&["--ro-bind-try", &path, &path]);
            }
            for path in HIDDEN.iter().map(|v| home.join(v)).filter(|v| v.exists()) {
                add(&["--tmpfs", &path.to_string_lossy()]);
            }
            for (name, copy) in SETTINGS.iter() {
                let shown = home.join(name);
                add(&[
                    "--ro-bind",
                    &copy.to_string_lossy(),
                    &shown.to_string_lossy(),
                ]);
            }
        }
        let is_writable = matches!(access, Access::Write | Access::Test);
        let root = self.root.to_string_lossy();
        add(&[
            if is_writable { "--bind" } else { "--ro-bind" },
            &root,
            &root,
        ]);
        if access == Access::Generated {
            for path in self.generated()? {
                let path = path.to_string_lossy();
                add(&["--bind", &path, &path]);
            }
        }
        for path in self.protected(access) {
            let path = path.to_string_lossy();
            add(&["--ro-bind", &path, &path]);
        }
        add(&["--chdir", &cwd.to_string_lossy(), "--"]);
        Ok(argv)
    }

    /// The folders that Git ignores.
    fn generated(&self) -> Result<Vec<PathBuf>> {
        let output = git_command()
            .args(["ls-files", "-z", "--others", "--ignored"])
            .args(["--exclude-standard", "--directory"])
            .current_dir(&self.root)
            .output()
            .context("Unable to run `git ls-files`")?;
        let names = String::from_utf8_lossy(&output.stdout);
        let folders = names.split('\0').filter(|v| v.ends_with('/'));
        let paths = folders.map(|v| self.root.join(v.trim_end_matches('/')));
        Ok(paths.filter(|v| v.is_dir() && !v.is_symlink()).collect())
    }

    /// What is read-only in the project: what this machine runs on its own, and what Git could
    /// not put back.
    fn protected(&self, access: Access) -> Vec<PathBuf> {
        let mut paths = vec![];
        if self.is_repo {
            paths.push(self.root.join(".git"));
            // Elsewhere for a worktree, and for hooks that are in the project.
            let others = [
                &["--git-common-dir"][..],
                &["--absolute-git-dir"],
                &["--git-path", "hooks"],
            ];
            paths.extend(others.iter().filter_map(|v| git_path(&self.root, v)));
        }
        paths.extend(self.nested.iter().map(|git| match access {
            Access::Write => git.parent().unwrap_or(git).to_path_buf(),
            _ => git.clone(),
        }));
        paths.extend(programs().filter(|v| v.starts_with(&self.root) && *v != self.root));
        for folder in [&self.root, &self.cwd] {
            let entries = fs::read_dir(folder).into_iter().flatten().flatten();
            let files = entries.filter(|v| is_env_file(&v.file_name().to_string_lossy()));
            paths.extend(files.map(|v| v.path()));
        }
        paths.retain(|v| v.exists() && !v.is_symlink());
        paths
    }
}

/// The folders of the `PATH`.
fn programs() -> impl Iterator<Item = PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path).collect::<Vec<_>>().into_iter()
}

/// With secrets, so Git ignores it.
fn is_env_file(name: &str) -> bool {
    let is_example = ["example", "sample", "template", "dist"];
    name == ".env" || name.starts_with(".env.") && !is_example.iter().any(|v| name.ends_with(v))
}

/// `None` outside of a repository.
fn git_path(folder: &Path, args: &[&str]) -> Option<PathBuf> {
    let mut command = git_command();
    command.arg("rev-parse").args(args).current_dir(folder);
    let output = command.output().ok().filter(|v| v.status.success())?;
    let path = String::from_utf8(output.stdout).ok()?;
    folder.join(path.trim_end_matches('\n')).canonicalize().ok()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{Access, Sandbox, is_available};
    use crate::utils::git_command;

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
        fs::create_dir_all(dir.join("target")).unwrap();
        for (name, text) in [
            ("a.txt", "a\n"),
            (".env", "KEY=x\n"),
            (".gitignore", "target\n.env\n"),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        let status = git_command()
            .args(["init", "-q"])
            .current_dir(&dir)
            .status();
        assert!(status.unwrap().success());
        Some(dir.canonicalize().unwrap())
    }

    fn run(dir: &Path, line: &str, access: Access) -> (String, Vec<String>) {
        let sandbox = Sandbox::new(dir).unwrap().unwrap();
        let plan = sandbox.plan(line, access).unwrap();
        let step = &plan.pipelines[0].commands[0];
        let mut command = Command::new(&step.wrapper[0]);
        command.args(&step.wrapper[1..]).args(&step.argv);
        let output = command.output().unwrap();
        let output = [output.stdout, output.stderr].concat();
        let output = String::from_utf8_lossy(&output).into_owned();
        (output, sandbox.finish().unwrap())
    }

    #[test]
    fn each_access_writes_what_it_should() {
        let Some(dir) = project("access") else { return };
        fs::create_dir_all(dir.join("module/.git")).unwrap();
        let files = [
            "b.txt",
            "target/b",
            "module/b",
            ".env",
            ".git/b",
            "module/.git/b",
        ];
        for (access, expected) in [
            (Access::Read, &[][..]),
            (Access::Generated, &["target/b"]),
            (Access::Write, &["b.txt", "target/b"]),
            (Access::Test, &["b.txt", "target/b", "module/b"]),
        ] {
            let line = format!(
                "for v in {}; do (echo x >> $v) 2>/dev/null && echo $v; done",
                files.join(" ")
            );
            let (output, planted) = run(&dir, &line, access);
            assert_eq!(output.lines().collect::<Vec<_>>(), expected, "{access:?}");
            assert!(planted.is_empty(), "{planted:?}");
        }
        assert_eq!(fs::read_to_string(dir.join(".env")).unwrap(), "KEY=x\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_rest_of_the_machine_is_out_of_reach() {
        let Some(dir) = project("reach") else { return };
        // SAFETY: tests run on a single thread.
        unsafe { std::env::set_var("PENPEN_TEST_API_KEY", "secret") };
        let line = "env | grep -c secret; ls -A ~ | grep -c -e ssh -e zsh; \
                    touch /usr/x ~/x /tmp/x 2>&1 | grep -c 'usr/x'; \
                    cat /proc/net/dev | grep -c -e eth -e wl -e enp; \
                    git status --short | grep -c a.txt";
        let (output, _) = run(&dir, line, Access::Write);
        // SAFETY: as above.
        unsafe { std::env::remove_var("PENPEN_TEST_API_KEY") };
        let lines: Vec<_> = output.lines().filter(|v| v.len() < 4).collect();
        assert_eq!(lines, ["0", "0", "1", "0", "1"], "{output}");
        let home = dirs::home_dir().unwrap();
        assert!(!home.join("x").exists());
        assert!(Sandbox::new(&home).unwrap().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn new_repositories_are_put_aside() {
        let Some(dir) = project("planted") else {
            return;
        };
        let line = "git init -q sub 2>/dev/null; mkdir -p x/y; echo 'gitdir: /x' > x/y/.git";
        let (_, planted) = run(&dir, line, Access::Test);
        assert_eq!(planted, ["sub/.git", "x/y/.git"]);
        assert!(!dir.join("sub/.git").exists() && !dir.join("x/y/.git").exists());
        assert!(dir.join(".git").exists());
        fs::remove_dir_all(dir.join(".git")).unwrap();
        let (_, planted) = run(&dir, "git init -q .", Access::Write);
        assert_eq!(planted, [".git"]);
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
        let old = super::describe_failure("bwrap: Unknown option --clearenv\n");
        assert!(old.contains("0.5"), "{old}");
        let other = super::describe_failure("bwrap: setting up uid map: Permission denied\n");
        assert!(other.contains("uid map"), "{other}");
    }
}
