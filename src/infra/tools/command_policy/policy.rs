use super::allowlist::{
    FILE, HARMLESS, IGNORES_PATHS, ONLY_NAMES, RG, Reason, SORT, UNIQ, check_find, check_git,
    check_grep, check_sed, refused_program_message,
};
use super::parse::{Joint, Pipeline, RawCommand, Stream, parse_entries, parse_line};
use crate::base::is_private;
use crate::domain::config::settings::HarnessSettings;
use crate::infra::tools::dotfiles;

use std::path::{Path, PathBuf};

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about one step of a command"
)]
pub struct Step {
    pub argv: Vec<String>,
    pub stdout: Stream,
    pub stderr: Stream,
    /// From the user's `test_commands`: its exit code is the result of the line.
    pub is_oracle: bool,
    /// It may run tests: whether it ran any is then read in what it prints.
    pub counts_tests: bool,
    /// Git that runs without asking, so only to read: see `reading_git`.
    pub is_reading_git: bool,
    /// An agent reads with it: see `dotfiles`.
    pub hides_dotfiles: bool,
}

#[derive(Debug)]
pub struct Plan {
    pub cwd: PathBuf,
    /// Besides those of PenPen.
    pub env: Vec<(String, String)>,
    pub pipelines: Vec<Pipeline<Step>>,
}

impl Plan {
    pub fn has_oracle(&self) -> bool {
        self.pipelines.iter().any(Pipeline::has_oracle)
    }
}

impl Pipeline<Step> {
    pub fn has_oracle(&self) -> bool {
        self.commands.iter().any(|v| v.is_oracle)
    }
}

pub struct CommandPolicy {
    root: PathBuf,
    hides_dotfiles: bool,
    read: Vec<Vec<String>>,
    oracle: Vec<Vec<String>>,
    max_command_length: usize,
}

impl CommandPolicy {
    pub fn new(settings: &HarnessSettings, project: &Path) -> Result<Self, Reason> {
        let root = project
            .canonicalize()
            .map_err(|err| format!("the project folder is unreadable: {err}"))?;
        Ok(Self {
            hides_dotfiles: !settings.read_dotfiles,
            root,
            read: parse_entries("read_commands", &settings.read_commands)?,
            oracle: [
                parse_entries("test_commands", &settings.test_commands)?,
                parse_entries("final_checks", &settings.final_checks)?,
            ]
            .concat(),
            max_command_length: settings.max_command_length,
        })
    }

    /// For what PenPen checks by itself, such as the success command of a task: they are a
    /// part of the work.
    pub fn with_dotfiles(self) -> Self {
        Self {
            hides_dotfiles: false,
            ..self
        }
    }

    pub fn check(&self, line: &str) -> Result<Plan, Reason> {
        let len = line.chars().count();
        if len > self.max_command_length {
            return Err(format!(
                "the command is {len} characters, over the limit of {}. Split it into smaller commands.",
                self.max_command_length
            ));
        }
        let mut raw = parse_line(line)?;
        let cwd = self.leading_cd(&mut raw)?;
        let mut pipelines = vec![];
        for pipeline in raw {
            let mut steps = vec![];
            for command in pipeline.commands {
                steps.push(self.build_step(command, &cwd)?);
            }
            let pipeline = Pipeline {
                joint: pipeline.joint,
                is_negated: pipeline.is_negated,
                commands: steps,
            };
            if pipeline.is_negated && pipeline.has_oracle() {
                return Err("`!` would turn the failure of a test into a success".into());
            }
            pipelines.push(pipeline);
        }
        Ok(Plan {
            cwd,
            env: vec![],
            pipelines,
        })
    }

    fn build_step(&self, command: RawCommand, cwd: &Path) -> Result<Step, Reason> {
        let mut argv = vec![];
        for word in &command.words {
            argv.extend(word.expand(cwd)?);
        }
        let is_oracle = self.check_program(&argv, cwd)?;
        if argv[0].contains('/') {
            argv[0] = cwd.join(&argv[0]).to_string_lossy().into_owned();
        }
        let is_reading_git = !is_oracle && argv[0] == "git" && check_git(&argv[1..]).is_ok();
        Ok(Step {
            hides_dotfiles: self.hides_dotfiles && !is_oracle,
            is_reading_git,
            argv,
            stdout: command.stdout,
            stderr: command.stderr,
            is_oracle,
            counts_tests: is_oracle,
        })
    }

    /// Only at the start, as later on it might not run, and the paths that follow could
    /// not be checked.
    fn leading_cd(&self, raw: &mut Vec<Pipeline<RawCommand>>) -> Result<PathBuf, Reason> {
        let is_cd = |v: &[RawCommand]| v[0].words[0].text() == "cd";
        if !is_cd(&raw[0].commands) {
            return Ok(self.root.clone());
        }
        let first = raw.remove(0);
        let followed_by_and = raw.first().is_some_and(|v| v.joint == Joint::IfOk);
        let [command] = &first.commands[..] else {
            return Err("`cd` cannot be part of a pipe".into());
        };
        if !followed_by_and || first.is_negated || command.words.len() != 2 {
            return Err("`cd` is only accepted as `cd <folder> && ...`".into());
        }
        let folder = command.words[1].text();
        let path = self
            .root
            .join(&folder)
            .canonicalize()
            .map_err(|err| format!("cannot enter `{folder}`: {err}"))?;
        if !path.starts_with(&self.root) {
            return Err(format!("`{folder}` is outside the project"));
        }
        if self.is_private(&path) {
            return Err(format!("`{folder}` belongs to PenPen"));
        }
        if self.hides_dotfiles && dotfiles::is_blacklisted(&self.root, &path) {
            return Err(format!("`{folder}` {}", dotfiles::REFUSED));
        }
        raw[0].joint = Joint::Always;
        Ok(path)
    }

    /// Returns whether the program is one of the user's oracle commands.
    fn check_program(&self, argv: &[String], cwd: &Path) -> Result<bool, Reason> {
        let is_listed = |entries: &[Vec<String>]| {
            // `./test.sh` names another file once in a subfolder.
            let same_program = !argv[0].contains('/') || cwd == self.root;
            same_program && entries.iter().any(|entry| argv.starts_with(entry))
        };
        if is_listed(&self.read) {
            self.check_dotfiles(argv, cwd)?;
            return Ok(false);
        }
        let checked = self
            .check_built_in(argv, cwd)
            .and_then(|()| self.check_dotfiles(argv, cwd));
        match checked {
            Ok(()) => Ok(is_listed(&self.oracle)),
            Err(_) if is_listed(&self.oracle) => Ok(true),
            Err(reason) => Err(reason),
        }
    }

    fn check_built_in(&self, argv: &[String], cwd: &Path) -> Result<(), Reason> {
        let (program, args) = (argv[0].as_str(), &argv[1..]);
        match program {
            "cd" => return Err("`cd` is only accepted at the start of the line".into()),
            "file" => FILE.check("file", args)?,
            "find" => check_find(args)?,
            "git" => check_git(args)?,
            "grep" => check_grep(args)?,
            "rg" => RG.check("rg", args)?,
            "sed" => {
                let files = check_sed(args)?;
                self.check_program_paths("sed", &files, cwd)?;
                return Ok(());
            }
            "sort" => SORT.check("sort", args)?,
            "uniq" => {
                UNIQ.check("uniq", args)?;
                if args.iter().filter(|v| !v.starts_with('-')).count() > 1 {
                    return Err("`uniq` writes to its second file".into());
                }
            }
            _ if HARMLESS.contains(&program) => {}
            _ if program.contains('=') => {
                return Err(format!(
                    "`{program}` sets a variable, which is not allowed in `run_read`. Pass options directly instead."
                ));
            }
            _ => {
                return Err(refused_program_message(program));
            }
        }
        if !IGNORES_PATHS.contains(&program) {
            self.check_program_paths(program, args, cwd)?;
        }
        Ok(())
    }

    fn check_program_paths(
        &self,
        program: &str,
        args: &[String],
        cwd: &Path,
    ) -> Result<(), Reason> {
        if program == "find" {
            return self.check_find_args(args, cwd);
        }
        for arg in args {
            self.check_path(arg, cwd)?;
            if program == "git" && dotfiles::is_private_git_arg(arg) {
                return Err(format!(
                    "`{arg}` belongs to PenPen: use the tools that read its documents"
                ));
            }
        }
        Ok(())
    }

    fn check_find_args(&self, args: &[String], cwd: &Path) -> Result<(), Reason> {
        let mut skip_pattern = false;
        for arg in args {
            if skip_pattern {
                skip_pattern = false;
                continue;
            }
            if matches!(
                arg.as_str(),
                "-path" | "-ipath" | "-wholename" | "-name" | "-iname" | "-regex" | "-iregex"
            ) {
                skip_pattern = true;
                continue;
            }
            self.check_path(arg, cwd)?;
        }
        Ok(())
    }

    fn check_dotfiles(&self, argv: &[String], cwd: &Path) -> Result<(), Reason> {
        let (program, args) = (argv[0].as_str(), &argv[1..]);
        if !self.hides_dotfiles || IGNORES_PATHS.contains(&program) || ONLY_NAMES.contains(&program)
        {
            return Ok(());
        }
        for arg in args {
            let is_left_out = program == "grep"
                && (arg.starts_with("--exclude=") || arg.starts_with("--exclude-dir="));
            if is_left_out {
                continue;
            }
            let is_named = candidates(arg).into_iter().any(|candidate| {
                cwd.join(candidate)
                    .canonicalize()
                    .is_ok_and(|v| dotfiles::is_blacklisted(&self.root, &v))
            });
            if is_named || program == "git" && dotfiles::is_named_to_git(arg) {
                return Err(format!("`{arg}` {}", dotfiles::REFUSED));
            }
        }
        Ok(())
    }

    /// Text that names no existing file is fine: it may be a pattern, such as `/api`.
    fn check_path(&self, arg: &str, cwd: &Path) -> Result<(), Reason> {
        for candidate in candidates(arg) {
            let Ok(path) = cwd.join(candidate).canonicalize() else {
                continue;
            };
            if !path.starts_with(&self.root) {
                return Err(format!("`{candidate}` is outside the project"));
            }
            if self.is_private(&path) {
                return Err(format!(
                    "`{candidate}` belongs to PenPen: use the tools that read its documents (note: `find` skips `.penpen/` automatically)"
                ));
            }
            if dotfiles::is_penpen_env(&path) {
                return Err(format!(
                    "`{candidate}` is PenPen's own `.env` and cannot be read even with `read_dotfiles: true`"
                ));
            }
        }
        Ok(())
    }

    fn is_private(&self, path: &Path) -> bool {
        path.strip_prefix(&self.root).is_ok_and(is_private)
    }
}

/// What can be a path in an argument.
fn candidates(arg: &str) -> Vec<&str> {
    let mut candidates = vec![arg];
    if let Some((_, value)) = arg.split_once('=') {
        candidates.push(value);
    }
    if arg.starts_with('-') && !arg.starts_with("--") {
        // The value of `-f` in `-nf../file` can start anywhere.
        candidates.extend(arg.char_indices().skip(2).map(|(i, _)| &arg[i..]));
    }
    candidates
}
