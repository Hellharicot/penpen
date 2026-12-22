//! The tools that change the files of the project. Each change is checked before anything is
//! written: it stays in the project, out of Git's own files, and off links.
use crate::chat::Proposal;
use crate::harness::sandbox::dotfiles;
use crate::harness::sandbox::snapshot::Snapshot;
use crate::harness::sandbox::test_scope::adds_tests;
use crate::harness::workspace::project::is_private;
use crate::utils::git_command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;

pub const EDIT_TOOLS: [&str; 4] = ["edit_file", "write_file", "move_file", "delete_file"];

pub fn is_edit_tool(name: &str) -> bool {
    EDIT_TOOLS.contains(&name)
}

#[derive(Debug)]
enum Action {
    /// `before` is `None` for a new file.
    Write {
        before: Option<String>,
        after: String,
    },
    Move {
        to: Target,
    },
    Delete,
}

/// A file of the project, whether it exists or not.
#[derive(Debug)]
struct Target {
    path: PathBuf,
    /// From the root of the project.
    name: String,
}

/// One change, not yet made.
#[derive(Debug)]
pub struct Edit {
    root: PathBuf,
    target: Target,
    action: Action,
}

impl Edit {
    pub fn prepare(root: &Path, tool: &str, arguments: &Value) -> Result<Self> {
        let root = root.canonicalize()?;
        let text = |name: &str| {
            let value = arguments[name].as_str();
            value.with_context(|| format!("Missing required parameter `{name}`"))
        };
        let (target, action) = match tool {
            "edit_file" => {
                let target = Target::existing(&root, text("path")?)?;
                let before = target.read()?;
                let is_everywhere = arguments["replace_all"] == true;
                let after = replace(&before, text("old_text")?, text("new_text")?, is_everywhere)
                    .with_context(|| format!("`{}` was not changed", target.name))?;
                let before = Some(before);
                (target, Action::Write { before, after })
            }
            "write_file" => {
                let target = Target::new(&root, text("path")?)?;
                let before = match target.path.exists() {
                    true => Some(target.read()?),
                    false => None,
                };
                let after = text("content")?.to_string();
                (target, Action::Write { before, after })
            }
            "move_file" => {
                let target = Target::existing(&root, text("from")?)?;
                let to = Target::new(&root, text("to")?)?;
                if to.path.exists() {
                    bail!("`{}` already exists", to.name);
                }
                (target, Action::Move { to })
            }
            "delete_file" => (Target::existing(&root, text("path")?)?, Action::Delete),
            _ => bail!("Unknown tool `{tool}`"),
        };
        Ok(Self {
            root,
            target,
            action,
        })
    }

    /// Whether it only adds tests to the original, as `_tester` may. It can then change what
    /// it added.
    pub fn adds_tests(&self, original: &Snapshot) -> Result<bool> {
        let name = &self.target.name;
        Ok(match &self.action {
            Action::Write { after, .. } => adds_tests(name, original.read(name)?.as_deref(), after),
            Action::Move { .. } | Action::Delete => false,
        })
    }

    /// Why only the user can allow it, if so: Git could not undo it.
    pub fn danger(&self) -> Option<String> {
        let mut targets = vec![&self.target];
        if let Action::Move { to } = &self.action {
            targets.push(to);
        }
        let ignored = targets.iter().find(|v| is_ignored(&self.root, &v.path));
        if let Some(target) = ignored {
            return Some(format!(
                "Git does not track `{}`, and cannot undo this",
                target.name
            ));
        }
        // Otherwise, an agent could have Git track a file to change it freely, then commit it.
        let reveals = match &self.action {
            _ if !self.target.name.ends_with(".gitignore") => false,
            Action::Write { before, after } => {
                let before = before.as_deref().unwrap_or_default();
                let is_new = |v: &&str| !before.lines().any(|line| line == *v);
                before.lines().any(|v| !after.lines().any(|line| line == v))
                    || after.lines().filter(is_new).any(|v| v.starts_with('!'))
            }
            _ => true,
        };
        reveals.then(|| "Git may start to track files that it ignores".to_string())
    }

    /// Why this edit is sensitive (untracked/ignored, reveals ignored files, dotfile,
    /// or inside PenPen's config directory) so non-YOLO auto-modes still ask the user.
    pub fn sensitive_risk(&self) -> Option<String> {
        let mut paths = vec![self.target.path.as_path()];
        if let Action::Move { to } = &self.action {
            paths.push(&to.path);
        }
        self.danger().or_else(|| risk(&self.root, &paths))
    }

    /// For an editor to show and ask.
    pub fn proposal(&self) -> Proposal {
        let path = &self.target.path;
        let mut paths = vec![path.as_path()];
        if let Action::Move { to } = &self.action {
            paths.push(&to.path);
        }
        let risk = self.danger().or_else(|| risk(&self.root, &paths));
        let edit = |before, after| Proposal::Edit {
            path: path.clone(),
            before,
            after,
            risk: risk.clone(),
        };
        match &self.action {
            Action::Write { before, after } => edit(before.clone(), Some(after.clone())),
            Action::Delete => edit(fs::read_to_string(path).ok(), None),
            Action::Move { to } => Proposal::Move {
                from: path.clone(),
                to: to.path.clone(),
                risk,
            },
        }
    }

    /// One line, then the changes if there are some to show.
    pub fn describe(&self) -> Result<Vec<String>> {
        let name = &self.target.name;
        Ok(match &self.action {
            Action::Write { before, after } => {
                let mut lines = vec![match before {
                    Some(_) => format!("diff {name}"),
                    None => format!("diff {name} (new)"),
                }];
                let path = match before {
                    Some(_) => self.target.path.as_path(),
                    None => Path::new("/dev/null"),
                };
                lines.extend(diff(path, after)?);
                lines
            }
            Action::Move { to } => vec![format!("diff {name}: moved to {}", to.name)],
            Action::Delete => vec![format!("diff {name}: deleted")],
        })
    }

    /// Returns what was done.
    pub fn apply(&self) -> Result<String> {
        let Target { path, name } = &self.target;
        let make_folder = |path: &Path| match path.parent() {
            Some(folder) => fs::create_dir_all(folder)
                .with_context(|| format!("Unable to create the folder of `{name}`")),
            None => Ok(()),
        };
        match &self.action {
            Action::Write { before, after } => {
                // The user may have taken some time to accept.
                if fs::read_to_string(path).ok() != *before {
                    bail!("`{name}` changed meanwhile: read it again");
                }
                make_folder(path)?;
                fs::write(path, after).with_context(|| format!("Unable to write `{name}`"))?;
                Ok(format!("written: {name}"))
            }
            Action::Move { to } => {
                if to.path.exists() {
                    bail!("`{}` already exists", to.name);
                }
                make_folder(&to.path)?;
                fs::rename(path, &to.path).with_context(|| format!("Unable to move `{name}`"))?;
                Ok(format!("moved: {name} to {}", to.name))
            }
            Action::Delete => {
                fs::remove_file(path).with_context(|| format!("Unable to delete `{name}`"))?;
                Ok(format!("deleted: {name}"))
            }
        }
    }
}

impl Target {
    fn new(root: &Path, name: &str) -> Result<Self> {
        let relative = Path::new(name);
        let relative = relative.strip_prefix(root).unwrap_or(relative);
        let is_plain = |v: &Component| matches!(v, Component::Normal(_) | Component::CurDir);
        let has_name = relative.file_name().is_some();
        if !has_name || !relative.components().all(|v| is_plain(&v)) {
            bail!("`{name}` is not a file of the project: give its path from the root");
        }
        // A folder on the way may be a link.
        let path = root.join(relative);
        let mut known = path.parent().context("No folder")?;
        while !known.exists() {
            known = known.parent().context("No folder")?;
        }
        let rest = path.strip_prefix(known)?;
        let path = known.canonicalize()?.join(rest);
        let Ok(relative) = path.strip_prefix(root) else {
            bail!("`{name}` is outside the project");
        };
        let is_git = |v: Component| v.as_os_str().eq_ignore_ascii_case(".git");
        if relative.components().any(is_git) {
            bail!("`{name}` belongs to Git");
        }
        if is_private(relative) {
            bail!("`{name}` belongs to PenPen");
        }
        if path.is_symlink() {
            bail!("`{name}` is a link: change the file it leads to");
        }
        if path.is_dir() {
            bail!("`{name}` is a folder");
        }
        let name = relative.to_string_lossy().replace('\\', "/");
        Ok(Self { path, name })
    }

    fn existing(root: &Path, name: &str) -> Result<Self> {
        let target = Self::new(root, name)?;
        if !target.path.is_file() {
            bail!("`{}` does not exist", target.name);
        }
        Ok(target)
    }

    fn read(&self) -> Result<String> {
        fs::read_to_string(&self.path)
            .with_context(|| format!("`{}` cannot be read as text", self.name))
    }
}

fn replace(text: &str, old: &str, new: &str, is_everywhere: bool) -> Result<String> {
    if old.is_empty() {
        bail!("`old_text` is empty: use `write_file` to write a whole file");
    }
    if old == new {
        bail!("`old_text` and `new_text` are the same");
    }
    match text.matches(old).count() {
        0 => bail!("`old_text` is not in the file. Copy it exactly, with its spaces"),
        1 => {}
        count if !is_everywhere => bail!(
            "`old_text` is there {count} times: add the lines around it, or set `replace_all`"
        ),
        _ => {}
    }
    Ok(text.replace(old, new))
}

/// What a client must not accept by itself as one more edit.
pub fn risk(root: &Path, paths: &[&Path]) -> Option<String> {
    let config = crate::config::paths::config_dir().canonicalize().ok();
    // It can list the commands that then run without asking.
    if let Some(config) = &config
        && paths.iter().any(|v| v.starts_with(config))
    {
        return Some("It is the configuration of PenPen".to_string());
    }
    let is_dotfile = paths.iter().any(|v| dotfiles::is_blacklisted(root, v));
    is_dotfile.then(|| "It is a dotfile".to_string())
}

/// Outside of a repository, Git tracks nothing.
pub fn is_ignored(root: &Path, path: &Path) -> bool {
    let mut command = git_command();
    command.args(["check-ignore", "-q", "--"]).arg(path);
    let status = command.current_dir(root).stderr(Stdio::null()).status();
    status.map_or(true, |v| v.code() != Some(1))
}

/// The second text does not go through a file, as it may be a secret.
pub fn diff(before: &Path, after: &str) -> Result<Vec<String>> {
    let mut child = git_command()
        // Outside of the project: its filters would run, before the user is asked.
        .current_dir(std::env::temp_dir())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(["diff", "--no-index", "--no-color", "--no-ext-diff"])
        .args(["--no-textconv", "--text", "--"])
        .arg(before)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Unable to run `git diff`")?;
    let mut stdin = child.stdin.take().context("No input for Git")?;
    let text = after.to_string();
    let writer = std::thread::spawn(move || stdin.write_all(text.as_bytes()));
    let output = child.wait_with_output()?;
    let _ = writer.join();
    let text = String::from_utf8_lossy(&output.stdout);
    let lines = text.lines().skip_while(|v| !v.starts_with("@@"));
    Ok(lines.map(|v| v.to_string()).collect())
}

#[cfg(all(test, unix))]
mod tests {
    use super::Edit;
    use crate::utils::git_command;

    use serde_json::{Value, json};

    use std::fs;
    use std::path::{Path, PathBuf};

    fn project(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("penpen-edit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        for (name, text) in [
            ("src/a.rs", "fn a() {}\nfn b() {}\n"),
            (".env", "KEY=x\n"),
            (".gitignore", ".env\n"),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        let status = git_command()
            .args(["init", "-q"])
            .current_dir(&dir)
            .status();
        assert!(status.unwrap().success());
        dir.canonicalize().unwrap()
    }

    fn apply(dir: &Path, tool: &str, arguments: Value) -> Result<String, String> {
        let edit = Edit::prepare(dir, tool, &arguments).map_err(|v| format!("{v:#}"))?;
        edit.apply().map_err(|v| format!("{v:#}"))
    }

    #[test]
    fn showing_a_change_runs_no_program_of_the_project() {
        use std::os::unix::fs::PermissionsExt;
        let dir = project("preview");
        let program = dir.join("filter.sh");
        let ran = dir.join("ran");
        let script = format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display());
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join(".gitattributes"), "* filter=x\n").unwrap();
        for key in ["filter.x.clean", "core.fsmonitor"] {
            let status = git_command()
                .args(["config", key])
                .arg(&program)
                .current_dir(&dir)
                .status();
            assert!(status.unwrap().success());
        }
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let arguments = json!({"path": "src/a.rs", "old_text": "fn a", "new_text": "fn c"});
        let edit = Edit::prepare(&dir, "edit_file", &arguments).unwrap();
        let shown = edit.describe().unwrap().join("\n");
        let _ = edit.danger();
        std::env::set_current_dir(previous).unwrap();
        assert!(shown.contains("+fn c() {}"), "{shown}");
        assert!(!ran.exists());
    }

    #[test]
    fn files_are_changed_exactly() {
        let dir = project("exact");
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        let edit = |old: &str, new: &str, all: bool| {
            let arguments =
                json!({"path": "src/a.rs", "old_text": old, "new_text": new, "replace_all": all});
            apply(&dir, "edit_file", arguments)
        };
        edit("fn a()", "fn c()", false).unwrap();
        assert_eq!(read("src/a.rs"), "fn c() {}\nfn b() {}\n");
        assert!(edit("fn z()", "", false).unwrap_err().contains("not in"));
        assert!(edit("fn ", "", false).unwrap_err().contains("2 times"));
        assert!(edit("", "x", false).unwrap_err().contains("empty"));
        let arguments = json!({"path": ".penpen/harness/state.yaml", "content": "x"});
        let error = apply(&dir, "write_file", arguments).unwrap_err();
        assert!(error.contains("belongs to PenPen"), "{error}");
        edit("fn ", "pub fn ", true).unwrap();
        assert_eq!(read("src/a.rs"), "pub fn c() {}\npub fn b() {}\n");

        let content = json!({"path": "src/new/b.rs", "content": "b\n"});
        apply(&dir, "write_file", content).unwrap();
        assert_eq!(read("src/new/b.rs"), "b\n");
        let paths = json!({"from": "src/new/b.rs", "to": "src/c.rs"});
        apply(&dir, "move_file", paths.clone()).unwrap();
        assert!(!dir.join("src/new/b.rs").exists());
        assert!(apply(&dir, "move_file", paths).is_err());
        let onto = json!({"from": "src/c.rs", "to": "src/a.rs"});
        assert!(
            apply(&dir, "move_file", onto)
                .unwrap_err()
                .contains("already")
        );
        apply(&dir, "delete_file", json!({"path": "src/c.rs"})).unwrap();
        assert!(!dir.join("src/c.rs").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_is_changed_elsewhere() {
        let dir = project("elsewhere");
        let outside = dir.with_extension("outside");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("folder")).unwrap();
        std::os::unix::fs::symlink(dir.join(".git"), dir.join("git")).unwrap();
        std::os::unix::fs::symlink(outside.join("x"), dir.join("link")).unwrap();
        for path in [
            "../x",
            "src/../../x",
            "/tmp/x",
            "folder/x",
            "folder/new/x",
            "link",
            ".git/config",
            ".GIT/x",
            "sub/.git/config",
            "git/config",
            "src",
            "",
            ".",
        ] {
            let result = apply(&dir, "write_file", json!({"path": path, "content": "x"}));
            assert!(result.is_err(), "{path}: {result:?}");
        }
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        // Agents also give whole paths.
        let path = dir.join("src/whole.rs");
        apply(&dir, "write_file", json!({"path": path, "content": "x"})).unwrap();
        assert!(path.exists());
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn only_the_user_allows_what_git_cannot_undo() {
        let dir = project("danger");
        let write = |path: &str, content: &str| {
            let arguments = json!({"path": path, "content": content});
            Edit::prepare(&dir, "write_file", &arguments)
                .unwrap()
                .danger()
        };
        assert!(write(".env", "KEY=y\n").unwrap().contains("`.env`"));
        assert_eq!(write("src/a.rs", "x"), None);
        assert_eq!(write("src/new.rs", "x"), None);
        assert_eq!(write(".gitignore", ".env\ntarget\n"), None);
        for content in ["", ".env\n!.env\n", "target\n"] {
            assert!(write(".gitignore", content).is_some(), "{content:?}");
        }
        let paths = json!({"from": ".env", "to": "src/env"});
        assert!(
            Edit::prepare(&dir, "move_file", &paths)
                .unwrap()
                .danger()
                .is_some()
        );
        fs::remove_dir_all(dir.join(".git")).unwrap();
        assert!(write("src/a.rs", "x").is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_changes_are_shown_before_they_are_made() {
        let dir = project("shown");
        let arguments = json!({"path": "src/a.rs", "old_text": "fn b()", "new_text": "fn c()"});
        let edit = Edit::prepare(&dir, "edit_file", &arguments).unwrap();
        let lines = edit.describe().unwrap();
        for line in ["diff src/a.rs", "-fn b() {}", "+fn c() {}"] {
            assert!(lines.iter().any(|v| v == line), "{line}: {lines:#?}");
        }
        // The user changed it while they were asked.
        fs::write(dir.join("src/a.rs"), "user\n").unwrap();
        assert!(edit.apply().unwrap_err().to_string().contains("meanwhile"));
        assert_eq!(fs::read_to_string(dir.join("src/a.rs")).unwrap(), "user\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_tester_can_change_what_it_added_and_nothing_else() {
        let dir = project("tests");
        let git =
            |args: &[&str]| crate::harness::sandbox::snapshot::git_in(&dir, args, None).unwrap();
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
        let original =
            crate::harness::sandbox::snapshot::Snapshot::of_commit(&dir, "HEAD").unwrap();
        let code = "fn a() {}\nfn b() {}\n";
        let tests = "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n";
        for (path, content, expected) in [
            ("tests/a.rs", "x".to_string(), true),
            ("src/a.rs", format!("{code}{tests}"), true),
            ("src/a.rs", format!("fn c() {{}}\n{tests}"), false),
            ("src/new.rs", "fn c() {}".to_string(), false),
        ] {
            let arguments = json!({"path": path, "content": content});
            let edit = Edit::prepare(&dir, "write_file", &arguments).unwrap();
            let found = edit.adds_tests(&original).unwrap();
            assert_eq!(found, expected, "{path}: {content}");
        }
        fs::create_dir_all(dir.join("tests")).unwrap();
        fs::write(dir.join("tests/mine.rs"), "first try").unwrap();
        let arguments = json!({"path": "tests/mine.rs", "content": "second try"});
        let edit = Edit::prepare(&dir, "write_file", &arguments).unwrap();
        assert!(edit.adds_tests(&original).unwrap(), "it is its own");
        let paths = json!({"from": "src/a.rs", "to": "tests/a.rs"});
        let edit = Edit::prepare(&dir, "move_file", &paths).unwrap();
        assert!(!edit.adds_tests(&original).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }
}
