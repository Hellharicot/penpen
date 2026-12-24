//! Which commands may run without asking the user.
//!
//! A line is only accepted when all of it is understood and every program in it is
//! listed, here or in the user's config. The result is a [`Plan`]: programs and their
//! exact arguments, run without a shell, so nothing can read the line differently.
use super::dotfiles;
use crate::base::is_private;
use crate::domain::config::settings::HarnessSettings;

use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::str::Chars;

/// For an agent that chooses among commands: one that waits for the user has nothing to retry.
pub const TRY_LISTED: &str = " Try again with the commands listed in the tool description.";

const MAX_GLOB_MATCHES: usize = 5000;

/// They give the names of files, not what is in them.
const ONLY_NAMES: [&str; 3] = ["find", "ls", "test"];

/// Nothing here can write a file or run another program, whatever the arguments.
const HARMLESS: [&str; 15] = [
    "cat", "du", "echo", "false", "head", "ls", "nl", "printf", "pwd", "stat", "tail", "test",
    "true", "wc", "which",
];

/// These only print or compare their arguments.
const IGNORES_PATHS: [&str; 5] = ["echo", "false", "printf", "pwd", "true"];

/// The only options accepted for a program that has dangerous ones.
struct Options {
    /// One-letter options, which can be grouped: `-la`.
    short: &'static str,
    /// One-letter options that take the rest of the group as their value: `-n5`.
    short_with_value: &'static str,
    long: &'static [&'static str],
}

#[rustfmt::skip]
const GREP: Options = Options {
    short: "0123456789EFGHILPTUZabchilnoqrsvwxz",
    short_with_value: "ABCefm",
    long: &[
        "after-context", "basic-regexp", "before-context", "binary-files", "byte-offset", "color",
        "colour", "context", "count", "exclude", "exclude-dir", "extended-regexp", "file",
        "files-with-matches", "files-without-match", "fixed-strings", "ignore-case", "include",
        "initial-tab", "invert-match", "line-number", "line-regexp", "max-count", "no-filename",
        "no-messages", "null", "null-data", "only-matching", "perl-regexp", "quiet", "recursive",
        "regexp", "silent", "text", "with-filename", "word-regexp",
    ],
};

/// Not `--pre` and `--hostname-bin`, which run a program, nor `-L`, which follows links
/// out of the project.
#[rustfmt::skip]
const RG: Options = Options {
    short: ".0FHINPSUVabchilnopqsuvwx",
    short_with_value: "ABCEMTdefgjmrt",
    long: &[
        "after-context", "before-context", "byte-offset", "case-sensitive", "color", "colors",
        "column", "context", "count", "count-matches", "crlf", "encoding", "file", "files",
        "files-with-matches", "files-without-match", "fixed-strings", "glob",
        "glob-case-insensitive", "heading", "hidden", "iglob", "ignore-case", "invert-match",
        "json", "line-number", "line-regexp", "max-columns", "max-count", "max-depth",
        "max-filesize", "multiline", "multiline-dotall", "no-config", "no-filename", "no-heading",
        "no-ignore", "no-ignore-parent", "no-ignore-vcs", "no-line-number", "no-messages", "null",
        "only-matching", "passthru", "pcre2", "pretty", "quiet", "regexp", "replace", "smart-case",
        "sort", "sortr", "stats", "text", "threads", "trim", "type", "type-list", "type-not",
        "unrestricted", "vimgrep", "with-filename", "word-regexp",
    ],
};

/// Not `-o`, which writes a file, nor `--compress-program`, which runs one.
#[rustfmt::skip]
const SORT: Options = Options {
    short: "MVbcdfghinrsuz",
    short_with_value: "kt",
    long: &[
        "check", "dictionary-order", "field-separator", "general-numeric-sort",
        "human-numeric-sort", "ignore-case", "ignore-leading-blanks", "key", "month-sort",
        "numeric-sort", "reverse", "stable", "unique", "version-sort", "zero-terminated",
    ],
};

const UNIQ: Options = Options {
    short: "cdiuz",
    short_with_value: "",
    long: &["count", "ignore-case", "repeated", "unique"],
};

/// `git log`, `diff` and `show`. Not `--output`, which writes a file, nor `--ext-diff`,
/// which runs a program.
#[rustfmt::skip]
const GIT_HISTORY: Options = Options {
    short: "0123456789BCDEFMPRWabcgimpqrstuwz",
    short_with_value: "GLSUln",
    long: &[
        "abbrev", "abbrev-commit", "all", "all-match", "author", "author-date-order", "before",
        "binary", "branches", "cached", "check", "cherry-mark", "cherry-pick", "color",
        "color-words", "committer", "compact-summary", "date", "date-order", "decorate",
        "diff-algorithm", "diff-filter", "dirstat", "exit-code", "extended-regexp",
        "find-copies", "find-renames", "first-parent", "fixed-strings", "follow", "format",
        "full-history", "full-index", "function-context", "graph", "grep", "histogram",
        "ignore-all-space", "ignore-blank-lines", "ignore-space-at-eol", "ignore-space-change",
        "invert-grep", "left-right", "max-count", "merge-base", "merges", "minimal", "name-only",
        "name-status", "no-color", "no-decorate", "no-ext-diff", "no-merges", "no-patch",
        "no-prefix", "no-renames", "no-textconv", "numstat", "oneline", "patch", "patience",
        "perl-regexp", "pickaxe-all", "pickaxe-regex", "pretty", "quiet", "raw",
        "regexp-ignore-case", "relative", "remotes", "reverse", "shortstat", "since", "skip",
        "staged", "stat", "summary", "tags", "text", "topo-order", "unified", "until",
        "word-diff", "word-diff-regex",
    ],
};

/// Not `-v`: the diff it shows runs text conversions, which `git status` cannot turn off.
#[rustfmt::skip]
const GIT_STATUS: Options = Options {
    short: "bsz",
    short_with_value: "u",
    long: &[
        "ahead-behind", "branch", "ignored", "long", "no-renames", "porcelain", "short",
        "show-stash", "untracked-files",
    ],
};

#[rustfmt::skip]
const GIT_BLAME: Options = Options {
    short: "0123456789CMbceflnpstw",
    short_with_value: "L",
    long: &[
        "abbrev", "date", "line-porcelain", "porcelain", "root", "show-email", "show-name",
        "show-number", "since",
    ],
};

#[rustfmt::skip]
const GIT_LS_FILES: Options = Options {
    short: "cdikmostuvz",
    short_with_value: "x",
    long: &[
        "cached", "deleted", "eol", "error-unmatch", "exclude", "exclude-standard", "full-name",
        "ignored", "modified", "others", "stage", "unmerged",
    ],
};

const GIT_LS_TREE: Options = Options {
    short: "dlrtz",
    short_with_value: "",
    long: &[
        "abbrev",
        "full-name",
        "full-tree",
        "long",
        "name-only",
        "name-status",
    ],
};

/// Not `-C` (compiles magic files), `-m` (loads arbitrary magic files), nor `-L` (follows links).
#[rustfmt::skip]
const FILE: Options = Options {
    short: "bEIkNnrsvz",
    short_with_value: "F",
    long: &[
        "brief", "dereference-no", "extension", "keep-going", "mime", "mime-encoding",
        "mime-type", "no-pad", "print0", "separator", "version",
    ],
};

/// Not `-O`/`--open-files-in-pager`, which runs a program.
#[rustfmt::skip]
const GIT_GREP: Options = Options {
    short: "0123456789EFGHILPacfhilnoqsvwxz",
    short_with_value: "ABCem",
    long: &[
        "after-context", "all-match", "and", "basic-regexp", "before-context", "break",
        "cached", "color", "column", "context", "count", "extended-regexp", "files-with-matches",
        "files-without-match", "fixed-strings", "full-name", "function-context", "heading",
        "ignore-case", "invert-match", "line-number", "max-count", "max-depth", "no-color",
        "no-index", "no-line-number", "no-recursive", "not", "null", "only-matching", "or",
        "perl-regexp", "quiet", "recursive", "show-function", "text", "threads", "untracked",
        "word-regexp",
    ],
};

/// Only to list tags (never create or delete them).
#[rustfmt::skip]
const GIT_TAG: Options = Options {
    short: "iln",
    short_with_value: "",
    long: &[
        "color", "contains", "format", "ignore-case", "list", "merged", "no-color",
        "no-contains", "no-merged", "points-at", "sort",
    ],
};

#[rustfmt::skip]
const GIT_REV_LIST: Options = Options {
    short: "0123456789q",
    short_with_value: "n",
    long: &[
        "abbrev", "abbrev-commit", "after", "all", "author", "before", "boundary", "branches",
        "cherry-mark", "cherry-pick", "committer", "count", "date-order", "first-parent",
        "format", "grep", "invert-grep", "left-right", "max-count", "merges", "no-merges",
        "objects", "oneline", "pretty", "quiet", "remotes", "reverse", "since", "skip", "tags",
        "topo-order", "until",
    ],
};

#[rustfmt::skip]
const GIT_DIFF_TREE: Options = Options {
    short: "0123456789BCDEFMPWabcfgimpqrstuwz",
    short_with_value: "GLSUln",
    long: &[
        "abbrev", "abbrev-commit", "binary", "cc", "check", "color", "color-words",
        "compact-summary", "diff-algorithm", "diff-filter", "dirstat", "exit-code",
        "find-copies", "find-renames", "format", "full-index", "function-context",
        "histogram", "ignore-all-space", "ignore-blank-lines", "ignore-space-at-eol",
        "ignore-space-change", "minimal", "name-only", "name-status", "no-color",
        "no-commit-id", "no-ext-diff", "no-patch", "no-prefix", "no-renames", "no-textconv",
        "numstat", "oneline", "patch", "patience", "pretty", "quiet", "raw", "recursive",
        "relative", "root", "shortstat", "stat", "summary", "text", "unified", "word-diff",
    ],
};

/// Without any name, or it would create a branch.
const GIT_BRANCH: Options = Options {
    short: "arv",
    short_with_value: "",
    long: &["all", "list", "remotes", "show-current", "verbose"],
};

#[rustfmt::skip]
const GIT_REV_PARSE: Options = Options {
    short: "q",
    short_with_value: "",
    long: &[
        "abbrev-ref", "git-dir", "is-inside-work-tree", "quiet", "short", "show-prefix",
        "show-toplevel", "symbolic-full-name", "verify",
    ],
};

/// Tests and actions are whole words here. Not `-delete`, `-exec`, `-ok` and `-fprint`,
/// nor `-L`, which follows links out of the project.
#[rustfmt::skip]
const FIND: &[&str] = &[
    "-a", "-and", "-depth", "-empty", "-executable", "-false", "-group", "-iname", "-ipath",
    "-iregex", "-links", "-ls", "-maxdepth", "-mindepth", "-mmin", "-mount", "-mtime", "-name",
    "-newer", "-not", "-o", "-or", "-path", "-perm", "-print", "-print0", "-printf", "-prune",
    "-quit", "-readable", "-regex", "-regextype", "-size", "-true", "-type", "-user",
    "-wholename", "-writable", "-xdev",
];

/// Where a stream of a program goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// The next program of the pipe, or the result.
    Out,
    /// The result.
    Err,
    Null,
}

#[derive(Debug)]
pub struct Step {
    pub argv: Vec<String>,
    pub stdout: Stream,
    pub stderr: Stream,
    /// From the user's `test_commands`: its exit code is the result of the line.
    pub is_oracle: bool,
    /// Git that runs without asking, so only to read: see `reading_git`.
    pub is_reading_git: bool,
    /// An agent reads with it: see `dotfiles`.
    pub hides_dotfiles: bool,
}

/// How a pipeline depends on what ran before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Joint {
    Always,
    IfOk,
    IfFailed,
}

/// Commands joined by `|`.
#[derive(Debug)]
pub struct Pipeline<T> {
    pub joint: Joint,
    /// After `!`: it succeeds when its last command fails.
    pub is_negated: bool,
    pub commands: Vec<T>,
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

/// Why a line cannot run on its own, for the user and for the agent.
type Reason = String;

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
            oracle: parse_entries("test_commands", &settings.test_commands)?,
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

impl Options {
    /// Also checks what follows `--`: it may be the value of the option before it, and
    /// the program would then still read options after it.
    fn check(&self, program: &str, args: &[String]) -> Result<(), Reason> {
        match args.iter().find(|v| !self.accepts(v)) {
            Some(arg) => Err(format!("`{arg}` is not an allowed option of `{program}`")),
            None => Ok(()),
        }
    }

    fn accepts(&self, arg: &str) -> bool {
        if let Some(name) = arg.strip_prefix("--") {
            let name = name.split('=').next().unwrap_or_default();
            return name.is_empty() && arg == "--" || self.long.contains(&name);
        }
        let Some(letters) = arg.strip_prefix('-') else {
            return true;
        };
        for letter in letters.chars() {
            if self.short_with_value.contains(letter) {
                return true;
            }
            if !self.short.contains(letter) {
                return false;
            }
        }
        true
    }
}

fn is_built_in_program(program: &str) -> bool {
    HARMLESS.contains(&program)
        || matches!(
            program,
            "file" | "find" | "git" | "grep" | "rg" | "sort" | "uniq"
        )
}

fn refused_program_message(program: &str) -> Reason {
    match program {
        "sed" => "`sed` is not allowed here. Use `head`, `tail`, `nl`, `grep`, or `rg` to inspect specific lines.".into(),
        "awk" => "`awk` is not allowed here. Use `grep`, `rg`, `head`, `tail`, `sort`, or `uniq` instead.".into(),
        _ => match program.strip_suffix(':') {
            Some(base) if is_built_in_program(base) => format!(
                "`{program}` is not allowed here. Remove the trailing `:` to run `{base}` (or use `echo`/`printf` to print text)."
            ),
            _ => format!("`{program}` is not allowed here.{TRY_LISTED}"),
        },
    }
}

fn check_grep(args: &[String]) -> Result<(), Reason> {
    let mut takes_value = false;
    for arg in args {
        if takes_value {
            takes_value = false;
            continue;
        }
        if arg == "--" {
            // Do not skip checking later args in case `--` is consumed or rejected by `grep`,
            // though here it is not preceded by a value option.
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            if !GREP.accepts(arg) {
                return Err(format!("`{arg}` is not an allowed option of `grep`"));
            }
            if matches!(
                long,
                "regexp" | "file" | "max-count" | "after-context" | "before-context" | "context"
            ) {
                takes_value = true;
            }
            continue;
        }
        if let Some(short) = arg.strip_prefix('-')
            && let Some(next_takes_value) = check_grep_short_flags(arg, short)?
        {
            takes_value = next_takes_value;
            continue;
        }
        if !GREP.accepts(arg) {
            return Err(format!("`{arg}` is not an allowed option of `grep`"));
        }
    }
    Ok(())
}

fn check_grep_short_flags(arg: &str, short: &str) -> Result<Option<bool>, Reason> {
    for (idx, ch) in short.char_indices() {
        if GREP.short_with_value.contains(ch) {
            return Ok(Some(idx + ch.len_utf8() == short.len()));
        }
        if ch == 'R' {
            return Err(format!(
                "`{arg}` is not an allowed option of `grep`: use `-r` instead of `-R` (symlinks are not followed)."
            ));
        }
    }
    Ok(None)
}

fn check_git_tag(args: &[String]) -> Result<(), Reason> {
    GIT_TAG.check("git tag", args)?;
    let mut has_list = false;
    let mut has_positional = false;
    let mut takes_value = false;
    for arg in args {
        if takes_value {
            takes_value = false;
            continue;
        }
        if matches!(
            arg.as_str(),
            "--contains"
                | "--no-contains"
                | "--merged"
                | "--no-merged"
                | "--points-at"
                | "--sort"
                | "--format"
                | "--color"
                | "-n"
        ) {
            takes_value = true;
            continue;
        }
        if arg == "--list"
            || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('l'))
        {
            has_list = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        has_positional = true;
    }
    if has_positional && !has_list {
        return Err(
            "`git tag` only lists tags here (use `git tag -l` or `git tag --list`).".into(),
        );
    }
    Ok(())
}

fn check_git(args: &[String]) -> Result<(), Reason> {
    let args = match args {
        [first, rest @ ..] if first == "--no-pager" => rest,
        _ => args,
    };
    let Some((subcommand, args)) = args.split_first() else {
        return Err("`git` needs a subcommand".into());
    };
    let options = match subcommand.as_str() {
        "log" | "diff" | "show" => GIT_HISTORY,
        "diff-tree" => GIT_DIFF_TREE,
        "grep" => GIT_GREP,
        "rev-list" => GIT_REV_LIST,
        "status" => GIT_STATUS,
        "blame" => GIT_BLAME,
        "ls-files" => GIT_LS_FILES,
        "ls-tree" => GIT_LS_TREE,
        "tag" => return check_git_tag(args),
        "branch" if args.iter().all(|v| v.starts_with('-')) => GIT_BRANCH,
        "branch" => {
            return Err(format!(
                "`git branch` only lists branches here (no branch names or write flags).{TRY_LISTED}"
            ));
        }
        "rev-parse" => GIT_REV_PARSE,
        _ => {
            return Err(format!(
                "`git {subcommand}` is not allowed here.{TRY_LISTED}"
            ));
        }
    };
    options.check(&format!("git {subcommand}"), args)
}

fn check_find(args: &[String]) -> Result<(), Reason> {
    let is_age = |v: &str| v[1..].starts_with(|c: char| c.is_ascii_digit());
    match args
        .iter()
        .find(|v| v.starts_with('-') && !FIND.contains(&v.as_str()) && !is_age(v))
    {
        Some(arg) if matches!(arg.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") => {
            Err(format!(
                "`{arg}` is not allowed in `find` because it runs commands. Pipe `find` into another read command instead."
            ))
        }
        Some(arg)
            if matches!(
                arg.as_str(),
                "-delete" | "-fprint" | "-fprint0" | "-fprintf" | "-fls"
            ) =>
        {
            Err(format!(
                "`{arg}` is not allowed in `find` because it modifies or writes files."
            ))
        }
        Some(arg) if arg == "-L" => Err(
            "`-L` is not allowed in `find` because it follows symlinks outside the project.".into(),
        ),
        Some(arg) => Err(format!("`{arg}` is not an allowed option of `find`")),
        None => Ok(()),
    }
}

pub fn parse_entries(setting: &str, entries: &[String]) -> Result<Vec<Vec<String>>, Reason> {
    let parse = |entry: &String| match &parse_line(entry).ok()?[..] {
        [pipeline] if !pipeline.is_negated => match &pipeline.commands[..] {
            [v] if !v.is_redirected() => Some(v.words.iter().map(Word::text).collect()),
            _ => None,
        },
        _ => None,
    };
    entries
        .iter()
        .map(|entry| {
            parse(entry).ok_or_else(|| {
                format!(
                    "`{entry}` in `{setting}` (config.yaml) must be the start of a single \
                     command, such as `cargo test`"
                )
            })
        })
        .collect()
}

struct RawCommand {
    words: Vec<Word>,
    stdout: Stream,
    stderr: Stream,
}

impl RawCommand {
    fn new() -> Self {
        Self {
            words: vec![],
            stdout: Stream::Out,
            stderr: Stream::Err,
        }
    }

    fn is_redirected(&self) -> bool {
        (self.stdout, self.stderr) != (Stream::Out, Stream::Err)
    }
}

/// Each character, and whether it was quoted: a quoted `*` is only a star.
#[derive(Default)]
struct Word(Vec<(char, bool)>);

impl Word {
    fn text(&self) -> String {
        self.0.iter().map(|(c, _)| c).collect()
    }

    /// The files a pattern such as `src/*.rs` stands for, or the word itself.
    fn expand(&self, cwd: &Path) -> Result<Vec<String>, Reason> {
        let is_pattern = |part: &[(char, bool)]| part.iter().any(|v| is_wildcard(*v));
        if !is_pattern(&self.0) {
            return Ok(vec![self.text()]);
        }
        let mut found = vec![String::new()];
        for (i, part) in self.0.split(|(c, _)| *c == '/').enumerate() {
            let mut next = vec![];
            for base in &found {
                self.expand_part(cwd, i, part, base, &mut next)?;
            }
            found = next;
        }
        if found.is_empty() {
            return Ok(vec![self.text()]);
        }
        found.sort();
        // A file named like an option must not become one.
        Ok(found
            .into_iter()
            .map(|v| {
                if v.starts_with('-') {
                    format!("./{v}")
                } else {
                    v
                }
            })
            .collect())
    }

    fn expand_part(
        &self,
        cwd: &Path,
        index: usize,
        part: &[(char, bool)],
        base: &str,
        next: &mut Vec<String>,
    ) -> Result<(), Reason> {
        let prefix = if index == 0 {
            String::new()
        } else {
            format!("{base}/")
        };
        if !part.iter().any(|v| is_wildcard(*v)) {
            let path = prefix + &part.iter().map(|(c, _)| c).collect::<String>();
            if path.is_empty() || cwd.join(&path).exists() {
                next.push(path);
            }
            return Ok(());
        }
        let Ok(entries) = std::fs::read_dir(cwd.join(&prefix)) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_hidden = name.starts_with('.') && part[0].0 != '.';
            if !is_hidden && matches_pattern(part, &name) {
                next.push(format!("{prefix}{name}"));
            }
        }
        if next.len() > MAX_GLOB_MATCHES {
            return Err(format!("`{}` matches too many files", self.text()));
        }
        Ok(())
    }
}

fn is_wildcard((c, quoted): (char, bool)) -> bool {
    !quoted && matches!(c, '*' | '?' | '[')
}

fn matches_pattern(pattern: &[(char, bool)], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut last_star = None;
    while n < name.len() {
        if pattern.get(p) == Some(&('*', false)) {
            p += 1;
            last_star = Some((p, n));
        } else if let Some(len) = matches_char(&pattern[p..], name[n]) {
            p += len;
            n += 1;
        } else if let Some((after_star, start)) = last_star {
            (p, n) = (after_star, start + 1);
            last_star = Some((after_star, start + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|v| *v == ('*', false))
}

/// The length of what matched `c` at the start of the pattern.
fn matches_char(pattern: &[(char, bool)], c: char) -> Option<usize> {
    match *pattern.first()? {
        ('?', false) => Some(1),
        ('[', false) => {
            let negated = matches!(pattern.get(1), Some(('!' | '^', false)));
            let start = if negated { 2 } else { 1 };
            let len = pattern.get(start + 1..)?.iter().position(|v| v.0 == ']')?;
            let set = &pattern[start..start + 1 + len];
            let mut found = false;
            let mut i = 0;
            while i < set.len() {
                if i + 2 < set.len() && set[i + 1] == ('-', false) {
                    found |= (set[i].0..=set[i + 2].0).contains(&c);
                    i += 3;
                } else {
                    found |= set[i].0 == c;
                    i += 1;
                }
            }
            (found != negated).then_some(start + set.len() + 1)
        }
        (expected, _) => (expected == c).then_some(1),
    }
}

/// Cuts a line into pipelines of commands. Refuses all it does not handle.
fn parse_line(line: &str) -> Result<Vec<Pipeline<RawCommand>>, Reason> {
    LineParser::new(line).parse()
}

struct LineParser<'a> {
    chars: Peekable<Chars<'a>>,
    pipelines: Vec<Pipeline<RawCommand>>,
    joint: Joint,
    is_negated: bool,
    commands: Vec<RawCommand>,
    command: RawCommand,
    word: Option<Word>,
}

impl<'a> LineParser<'a> {
    fn new(line: &'a str) -> Self {
        Self {
            chars: line.trim().chars().peekable(),
            pipelines: vec![],
            joint: Joint::Always,
            is_negated: false,
            commands: vec![],
            command: RawCommand::new(),
            word: None,
        }
    }

    fn incomplete() -> Reason {
        Reason::from("the command is incomplete")
    }

    fn parse(mut self) -> Result<Vec<Pipeline<RawCommand>>, Reason> {
        while let Some(c) = self.chars.next() {
            if self.step(c)? {
                return Ok(self.pipelines);
            }
        }
        self.command.words.extend(self.word);
        if self.command.words.is_empty() {
            return Err(Self::incomplete());
        }
        self.commands.push(self.command);
        self.pipelines.push(Pipeline {
            joint: self.joint,
            is_negated: self.is_negated,
            commands: self.commands,
        });
        Ok(self.pipelines)
    }

    /// Returns `true` when a trailing `;` terminates the line.
    fn step(&mut self, c: char) -> Result<bool, Reason> {
        match c {
            ' ' | '\t' => self.command.words.extend(self.word.take()),
            '\n' | '\r' => return Err("only one line is accepted: join commands with `&&`".into()),
            '\'' => self.read_single_quotes()?,
            '"' => read_double_quotes(&mut self.chars, self.word.get_or_insert_default())?,
            '\\' => match self.chars.next() {
                None | Some('\n' | '\r') => return Err(Self::incomplete()),
                Some(c) => self.word.get_or_insert_default().0.push((c, true)),
            },
            '`' => return Err(substitution()),
            '$' if !matches!(self.chars.peek(), None | Some(' ' | '\t')) => {
                return Err(dollar(self.chars.peek()));
            }
            '(' | ')' => return Err("parentheses are not accepted, quote them if needed".into()),
            '<' => return Err("`<` is not accepted: give the file as an argument".into()),
            '~' if self.word.is_none() => {
                return Err("`~` is not accepted: use a path inside the project".into());
            }
            '!' if !self.is_negated
                && self.word.is_none()
                && self.command.words.is_empty()
                && self.commands.is_empty()
                && matches!(self.chars.peek(), Some(' ' | '\t')) =>
            {
                self.is_negated = true;
            }
            '#' if self.word.is_none() => return Err("comments are not accepted".into()),
            '>' => self.handle_redirection()?,
            '&' if self.chars.next_if_eq(&'>').is_some() => self.handle_and_redirection()?,
            '|' | '&' | ';' => return self.handle_separator(c),
            c => self.word.get_or_insert_default().0.push((c, false)),
        }
        Ok(false)
    }

    fn read_single_quotes(&mut self) -> Result<(), Reason> {
        let word = self.word.get_or_insert_default();
        loop {
            match self.chars.next().ok_or_else(Self::incomplete)? {
                '\'' => return Ok(()),
                c => word.0.push((c, true)),
            }
        }
    }

    fn handle_redirection(&mut self) -> Result<(), Reason> {
        let from_stderr = matches!(self.word.as_ref().map(|v| &v.0[..]), Some([('2', false)]));
        let is_numbered =
            from_stderr || matches!(self.word.as_ref().map(|v| &v.0[..]), Some([('1', false)]));
        if is_numbered {
            self.word = None;
        }
        self.command.words.extend(self.word.take());
        let target = read_redirection(&mut self.chars, &self.command)?;
        if from_stderr {
            self.command.stderr = target;
        } else {
            self.command.stdout = target;
        }
        Ok(())
    }

    fn handle_and_redirection(&mut self) -> Result<(), Reason> {
        self.command.words.extend(self.word.take());
        if read_redirection(&mut self.chars, &self.command)? != Stream::Null {
            return Err(writes_file());
        }
        (self.command.stdout, self.command.stderr) = (Stream::Null, Stream::Null);
        Ok(())
    }

    fn handle_separator(&mut self, c: char) -> Result<bool, Reason> {
        self.command.words.extend(self.word.take());
        if self.command.words.is_empty() {
            return Err(Self::incomplete());
        }
        self.commands
            .push(std::mem::replace(&mut self.command, RawCommand::new()));
        let next_joint = match (c, self.chars.next_if_eq(&c).is_some()) {
            ('|', false) if self.chars.peek() == Some(&'&') => {
                return Err("`|&` is not accepted: use `2>&1 |`".into());
            }
            ('|', false) => return Ok(false),
            ('|', true) => Joint::IfFailed,
            ('&', true) => Joint::IfOk,
            ('&', false) => return Err("running in the background is not accepted".into()),
            _ => Joint::Always,
        };
        self.pipelines.push(Pipeline {
            joint: self.joint,
            is_negated: std::mem::take(&mut self.is_negated),
            commands: std::mem::take(&mut self.commands),
        });
        self.joint = next_joint;
        Ok(c == ';' && self.chars.peek().is_none())
    }
}

fn read_double_quotes(chars: &mut Peekable<Chars>, word: &mut Word) -> Result<(), Reason> {
    loop {
        match chars.next().ok_or("a quote is not closed")? {
            '"' => return Ok(()),
            '`' => return Err(substitution()),
            '\\' => match chars.next_if(|c| matches!(c, '$' | '`' | '"' | '\\')) {
                Some(c) => word.0.push((c, true)),
                None if chars.peek() == Some(&'\n') => {
                    return Err("only one line is accepted".into());
                }
                None => word.0.push(('\\', true)),
            },
            // The end of a pattern, as in `"foo$"`.
            '$' if !matches!(chars.peek(), Some('"' | ' ' | '|' | ')')) => {
                return Err(dollar(chars.peek()));
            }
            c => word.0.push((c, true)),
        }
    }
}

/// What follows `>`. Only `/dev/null` and the other stream are accepted.
fn read_redirection(chars: &mut Peekable<Chars>, command: &RawCommand) -> Result<Stream, Reason> {
    chars.next_if_eq(&'>');
    let is_stream = chars.next_if_eq(&'&').is_some();
    while !is_stream && chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
    let mut target = String::new();
    while let Some(c) = chars.next_if(|c| !matches!(c, ' ' | '\t' | '|' | '&' | ';' | '>' | '\n')) {
        target.push(c);
    }
    match (is_stream, target.as_str()) {
        (true, "1") => Ok(command.stdout),
        (true, "2") => Ok(command.stderr),
        (false, "/dev/null") => Ok(Stream::Null),
        _ => Err(writes_file()),
    }
}

fn writes_file() -> Reason {
    "it writes to a file: output can only go to `/dev/null`".into()
}

fn substitution() -> Reason {
    "it runs a command inside another one".into()
}

fn dollar(next: Option<&char>) -> Reason {
    match next {
        Some('(') => substitution(),
        Some('?') => "`$?` is not accepted: exit codes are part of the result".into(),
        _ => "variables are not accepted: use single quotes if `$` is plain text".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{CommandPolicy, HarnessSettings, Plan, Stream};

    use std::fs;
    use std::path::PathBuf;

    /// `<tmp>/project`, next to a `secret` file it must not reach.
    struct Project {
        dir: PathBuf,
        policy: CommandPolicy,
    }

    impl Project {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("penpen-policy-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let root = dir.join("project");
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(dir.join("secret"), "secret").unwrap();
            for file in [
                "a.txt",
                "b.txt",
                "-delete",
                "src/main.rs",
                "src/lib.rs",
                "run.sh",
            ] {
                fs::write(root.join(file), "text").unwrap();
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(dir.join("secret"), root.join("link")).unwrap();
            let settings = HarnessSettings {
                read_commands: vec!["jq".into()],
                test_commands: vec![
                    "cargo test".into(),
                    "cargo clippy".into(),
                    "./run.sh".into(),
                ],
                ..Default::default()
            };
            let policy = CommandPolicy::new(&settings, &root).unwrap();
            Self { dir, policy }
        }

        fn argv(&self, line: &str) -> Vec<String> {
            let mut plan = self.plan(line);
            plan.pipelines.remove(0).commands.remove(0).argv
        }

        fn plan(&self, line: &str) -> Plan {
            self.policy
                .check(line)
                .unwrap_or_else(|reason| panic!("{line:?} refused: {reason}"))
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn reading_runs_freely() {
        let project = Project::new("read");
        for line in [
            "ls -la",
            "cat src/main.rs a.txt",
            "cat src/../a.txt",
            "head -n 10 a.txt && tail -5 b.txt",
            "rg foo | sort -u | head",
            "rg -n --glob '*.rs' 'fn \\w+\\(' src",
            "rg \"/api/users\"",
            "rg 'a|b' ; rg \"end$\"",
            "grep -rn --include=*.rs foo src",
            "find . -name '*.rs' -not -path './target/*' -mtime -5",
            "find . \\( -name a -o -name b \\) -print",
            "sort -t, -k2,2n a.txt | uniq -c",
            "git status --short",
            "git --no-pager log --oneline -5",
            "git log -n 3 --format=%h -- src",
            "git diff HEAD~1 --stat",
            "git show HEAD:src/main.rs",
            "git blame -L 1,5 src/main.rs",
            "git ls-tree -r --name-only HEAD",
            "git branch",
            "git branch -a --list",
            "which cargo",
            "ls nothing 2>/dev/null || echo none",
            "ls 2>&1 > /dev/null",
            "ls &> /dev/null;",
            "cd src && cat main.rs",
            "echo \"=== a > b ===\"",
            "echo '$(rm x)' \\$HOME",
            "test -f a.txt && echo yes",
            "jq . /etc/hosts",
            "! grep -rn foo src",
            "ls && ! rg foo | head",
        ] {
            assert!(!project.plan(line).has_oracle(), "{line}");
        }
    }

    #[test]
    fn the_users_test_commands_take_any_argument() {
        let project = Project::new("oracle");
        for line in [
            "cargo test",
            "cargo test --lib -- --nocapture",
            "cargo test 2>&1 | tail -50",
            "cargo clippy && echo --- && cargo test",
            "cd src && cargo test",
            "./run.sh fast",
            "cargo test 2>&1 | tail -5 && ! grep -rniE 'a|\\[B' src",
        ] {
            assert!(project.plan(line).has_oracle(), "{line}");
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn anything_else_is_refused() {
        let project = Project::new("refused");
        for line in [
            "",
            "rm -rf x",
            "ls && rm -rf x",
            "ls\nrm -rf x",
            "ls & rm x",
            "ls |& rm x",
            "ls | | wc",
            "ls &&",
            "echo $(rm x)",
            "echo \"$(rm x)\"",
            "echo `rm x`",
            "echo \"`rm x`\"",
            "echo $HOME",
            "echo $'x'",
            "echo \"$HOME\"",
            "cargo test; echo \"exit: $?\"",
            "cat <(rm x)",
            "(rm x)",
            "echo 'open",
            "echo hi > out.txt",
            "echo hi >out.txt",
            "echo hi >> out.txt",
            "echo hi >| out.txt",
            "echo hi &> out.txt",
            "echo hi >& out.txt",
            "echo hi > /dev/null/../../out.txt",
            "cargo test > out.txt",
            "ls | tee out.txt",
            "find . | xargs rm",
            "env rm x",
            "sh -c 'rm x'",
            "PAGER=rm git log",
            "/tmp/ls",
            "./ls",
            "src/run.sh",
            "cd src && ./run.sh",
            "! cargo test",
            "! cargo test | tail",
            "!",
            "! ",
            "! ! ls",
            "!ls",
            "ls | ! wc",
            "! rm x",
            "! cd src && ls",
            "cargo publish",
            "cargo testing",
            "cargo",
            "make",
            "tree -o out.txt",
            // Options that write or run something.
            "find . -delete",
            "find . -exec rm {} +",
            "find . -execdir rm {} +",
            "find . -ok rm {} +",
            "find . -fprint out.txt",
            "find -L .",
            "rg --pre rm foo",
            "rg --pre=rm foo",
            "rg -e -- --pre=rm foo",
            "rg --hostname-bin=rm foo",
            "rg -nL foo",
            "grep -R foo .",
            "sort -o out.txt a.txt",
            "sort -uo out.txt a.txt",
            "sort --outp=out.txt a.txt",
            "sort --compress-program=rm a.txt",
            "uniq a.txt out.txt",
            "git",
            "git push --force",
            "git reset --hard HEAD~3",
            "git clean -fdx",
            "git checkout .",
            "git branch -D main",
            "git branch new",
            "git branch -a new",
            "git branch -f main HEAD~1",
            "git grep -Orm foo",
            "git -c core.pager=rm log",
            "git -C .. log",
            "git diff --output=out.txt",
            "git diff --outp=out.txt",
            "git log --ext-diff",
            "git status -v",
            "git status -sbv",
            "git status --verbose",
            // Outside the project.
            "cat ../secret",
            "cat src/../../secret",
            "cat ~/.ssh/id_rsa",
            "ls /",
            "grep -f../secret a.txt",
            "grep -nf../secret a.txt",
            "grep --file=../secret a.txt",
            "git diff --no-index a.txt ../secret",
            "cd .. && ls",
            "cd src; ls",
            "cd src || ls",
            "cd src",
            "ls && cd src && ls",
        ] {
            let result = project.policy.check(line);
            assert!(result.is_err(), "{line:?} accepted: {result:?}");
        }
        #[cfg(unix)]
        for line in [
            "cat /etc/passwd",
            "cat /etc/pass*",
            "cat link",
            "cat lin*",
            "grep -flink a.txt",
        ] {
            assert!(project.policy.check(line).is_err(), "{line:?} accepted");
        }
    }

    #[test]
    fn arguments_are_what_a_shell_would_pass() {
        let project = Project::new("argv");
        for (line, expected) in [
            (r#"echo a"b c"'d e'\ f"#, vec!["echo", "ab cd e f"]),
            (r#"echo "" "\"\$\n""#, vec!["echo", "", "\"$\\n"]),
            ("ls *.txt", vec!["ls", "a.txt", "b.txt"]),
            ("ls '*.txt' no*pe", vec!["ls", "*.txt", "no*pe"]),
            ("ls s?c/[l-m]*.rs", vec!["ls", "src/lib.rs", "src/main.rs"]),
            ("ls [!ab]*.sh", vec!["ls", "run.sh"]),
            ("ls *delete", vec!["ls", "./-delete"]),
        ] {
            assert_eq!(project.argv(line), expected, "{line}");
        }
    }

    #[test]
    fn dotfiles_are_not_read_without_asking() {
        let project = Project::new("dotfiles");
        let root = project.dir.join("project");
        for folder in [".git", ".config/app", "src/.cache"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in [".env", ".config/app/keys", "src/.cache/data"] {
            fs::write(root.join(file), "secret").unwrap();
        }
        for line in [
            "cat .env",
            "cat ./.env",
            "cat src/../.env",
            "cat .e*",
            "head -n1 .config/app/keys",
            "wc --files0-from=.env",
            "grep -f.env a.txt",
            "grep secret .env",
            "rg secret src/.cache",
            "jq . .env",
            "cd .config && cat app/keys",
            "git show HEAD:.env",
            "git show HEAD:./src/.cache/data",
            "git diff -- .env",
            "git blame .deleted",
            "cargo test && cat .env",
        ] {
            let reason = project.policy.check(line).expect_err(line);
            assert!(reason.contains("dotfile"), "{line}: {reason}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join(".env"), root.join("plain")).unwrap();
            assert!(project.policy.check("cat plain").is_err());
        }
        for line in [
            "cat a.txt",
            "ls -la",
            "ls .config",
            "find . -name .env",
            "test -f .env",
            "grep -r fn . --exclude-dir=.git",
            "rg fn .",
            "git log ..main",
        ] {
            project.plan(line);
        }
        let settings = HarnessSettings::default();
        // A project that is in a dotfolder reads as any other.
        let inner = CommandPolicy::new(&settings, &root.join(".config/app")).unwrap();
        assert!(inner.check("cat keys").is_ok());
        let checks = CommandPolicy::new(&settings, &root)
            .unwrap()
            .with_dotfiles();
        assert!(checks.check("grep secret .env").is_ok());
    }

    #[test]
    fn redirections_apply_in_order() {
        let project = Project::new("streams");
        for (line, stdout, stderr) in [
            ("ls 2>&1", Stream::Out, Stream::Out),
            ("ls >/dev/null 2>&1", Stream::Null, Stream::Null),
            ("ls 2>&1 >/dev/null", Stream::Null, Stream::Out),
            ("echo 2 >&2", Stream::Err, Stream::Err),
        ] {
            let plan = project.plan(line);
            let step = &plan.pipelines[0].commands[0];
            assert_eq!((step.stdout, step.stderr), (stdout, stderr), "{line}");
        }
    }

    #[test]
    fn a_config_entry_is_the_start_of_one_command() {
        for entry in [
            "",
            "cargo test && rm x",
            "cargo test > out",
            "ls | wc",
            "! cargo test",
        ] {
            let settings = HarnessSettings {
                test_commands: vec![entry.into()],
                ..Default::default()
            };
            let reason = CommandPolicy::new(&settings, &std::env::temp_dir())
                .err()
                .unwrap_or_else(|| panic!("{entry:?} accepted"));
            assert!(reason.contains("test_commands"), "{reason}");
        }
    }

    #[test]
    fn read_commands_find_penpen_and_error_hints() {
        let project = Project::new("new_reads");
        let root = project.dir.join("project");
        fs::create_dir_all(root.join(".penpen/harness")).unwrap();
        fs::write(root.join(".penpen/harness/backlog.yaml"), "").unwrap();
        fs::write(root.join(".env"), "SECRET=1").unwrap();
        fs::write(root.join("a.txt"), "hello").unwrap();

        for line in [
            "nl -ba a.txt",
            "stat a.txt",
            "file -b --mime-type a.txt",
            "git grep -n hello",
            "git tag",
            "git tag -l",
            "git tag -l 'v*'",
            "git tag --contains HEAD",
            "git rev-list --count HEAD",
            "git diff-tree --no-commit-id --name-only -r HEAD",
            "find . -path './.penpen' -prune",
            "find . -not -path './.penpen/*' -type f",
        ] {
            project.plan(line);
        }

        for (line, expected) in [
            ("file -C a.txt", "not an allowed option"),
            ("file -m a.txt a.txt", "not an allowed option"),
            ("file -L a.txt", "not an allowed option"),
            ("git tag v1.0", "only lists tags"),
            ("git tag --format -l v1", "only lists tags"),
            ("git tag -d v1.0", "not an allowed option"),
            ("git branch new", "only lists branches"),
            ("grep -R foo .", "use `-r` instead of `-R`"),
            ("grep -e -- -R .", "use `-r` instead of `-R`"),
            ("sed -n '1,5p' a.txt", "Use `head`, `tail`, `nl`"),
            ("head: -n 5 a.txt", "Remove the trailing `:` to run `head`"),
            ("python3 -c 'print(1)'", "not allowed here"),
            ("find . -exec rm {} +", "runs commands"),
            ("find .penpen -type f", "belongs to PenPen"),
        ] {
            let reason = project.policy.check(line).expect_err(line);
            assert!(reason.contains(expected), "{line}: {reason}");
        }

        let settings = HarnessSettings {
            read_dotfiles: true,
            ..Default::default()
        };
        let policy = CommandPolicy::new(&settings, &root).unwrap();
        assert!(policy.check("cat .env").is_ok());
        assert!(policy.check("cat .penpen/harness/backlog.yaml").is_err());
        assert!(
            policy
                .check("git show HEAD~1:.penpen/harness/state.yaml")
                .is_err()
        );
    }
}
