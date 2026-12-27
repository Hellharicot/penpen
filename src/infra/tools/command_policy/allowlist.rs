/// For an agent that chooses among commands: one that waits for the user has nothing to retry.
pub const TRY_LISTED: &str = " Try again with the commands listed in the tool description.";

/// Why a line cannot run on its own, for the user and for the agent.
pub(super) type Reason = String;

/// They give the names of files, not what is in them.
pub(super) const ONLY_NAMES: [&str; 3] = ["find", "ls", "test"];

/// Nothing here can write a file or run another program, whatever the arguments.
pub(super) const HARMLESS: [&str; 15] = [
    "cat", "du", "echo", "false", "head", "ls", "nl", "printf", "pwd", "stat", "tail", "test",
    "true", "wc", "which",
];

/// These only print or compare their arguments.
pub(super) const IGNORES_PATHS: [&str; 5] = ["echo", "false", "printf", "pwd", "true"];

/// The only options accepted for a program that has dangerous ones.
pub(super) struct Options {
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
pub(super) const RG: Options = Options {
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
pub(super) const SORT: Options = Options {
    short: "MVbcdfghinrsuz",
    short_with_value: "kt",
    long: &[
        "check", "dictionary-order", "field-separator", "general-numeric-sort",
        "human-numeric-sort", "ignore-case", "ignore-leading-blanks", "key", "month-sort",
        "numeric-sort", "reverse", "stable", "unique", "version-sort", "zero-terminated",
    ],
};

pub(super) const UNIQ: Options = Options {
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
pub(super) const FILE: Options = Options {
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

impl Options {
    /// Also checks what follows `--`: it may be the value of the option before it, and
    /// the program would then still read options after it.
    pub(super) fn check(&self, program: &str, args: &[String]) -> Result<(), Reason> {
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
            "file" | "find" | "git" | "grep" | "rg" | "sed" | "sort" | "uniq"
        )
}

pub(super) fn refused_program_message(program: &str) -> Reason {
    match program {
        "sed" => "Only read-only line-range `sed -n 'START,ENDp' <file>` is allowed here (or use `nl -ba <file> | tail -n +START | head -n COUNT`).".into(),
        "awk" => "`awk` is not allowed here. Use `grep`, `rg`, `head`, `tail`, `sort`, or `uniq` instead.".into(),
        _ => match program.strip_suffix(':') {
            Some(base) if is_built_in_program(base) => format!(
                "`{program}` is not allowed here. Remove the trailing `:` to run `{base}` (or use `echo`/`printf` to print text)."
            ),
            _ => format!("`{program}` is not allowed here.{TRY_LISTED}"),
        },
    }
}

pub(super) fn check_grep(args: &[String]) -> Result<(), Reason> {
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

pub(super) fn check_git(args: &[String]) -> Result<(), Reason> {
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

fn is_sed_addr(addr: &str) -> bool {
    addr == "$"
        || (!addr.is_empty() && !addr.starts_with('0') && addr.bytes().all(|b| b.is_ascii_digit()))
}

fn is_read_only_sed_script(script: &str) -> bool {
    if script.is_empty() || script.contains(['\n', '\r']) {
        return false;
    }
    script.split(';').all(|raw| {
        let part = raw.trim_matches([' ', '\t']);
        let Some(addr) = part.strip_suffix('p') else {
            return false;
        };
        match addr.split_once(',') {
            Some((start, end)) => is_sed_addr(start) && is_sed_addr(end),
            None => is_sed_addr(addr),
        }
    })
}

/// Validates a strictly read-only `sed -n` invocation (GNU and POSIX safe) and returns only
/// its input file arguments for path checking.
pub(super) fn check_sed(args: &[String]) -> Result<Vec<String>, Reason> {
    const USAGE: &str = "Only read-only line-range `sed -n 'START,ENDp' <file>` is allowed here (no `-i`, `-f`, writes, reads, or shell commands). To read with line numbers, use `nl -ba <file> | tail -n +START | head -n COUNT`.";
    let mut quiet = false;
    let mut has_expr = false;
    let mut end_of_opts = false;
    let mut scripts: Vec<&str> = Vec::new();
    let mut positionals: Vec<String> = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if !end_of_opts && arg == "--" {
            end_of_opts = true;
            continue;
        }
        if !end_of_opts {
            match arg.as_str() {
                "-n" | "--quiet" | "--silent" => {
                    quiet = true;
                    continue;
                }
                "-e" | "--expression" => {
                    let Some(expr) = iter.next() else {
                        return Err(format!("`{arg}` needs a script expression. {USAGE}"));
                    };
                    has_expr = true;
                    scripts.push(expr.as_str());
                    continue;
                }
                _ if arg.starts_with("--expression=") => {
                    has_expr = true;
                    scripts.push(&arg["--expression=".len()..]);
                    continue;
                }
                _ if arg.starts_with('-') && arg != "-" => {
                    return Err(format!(
                        "`{arg}` is not an allowed option of `sed`. {USAGE}"
                    ));
                }
                _ => {}
            }
        }
        positionals.push(arg.clone());
    }
    if !quiet {
        return Err(USAGE.into());
    }
    let files = if has_expr {
        positionals
    } else {
        let Some((script, rest)) = positionals.split_first() else {
            return Err(USAGE.into());
        };
        scripts.push(script.as_str());
        rest.to_vec()
    };
    if scripts.is_empty() || !scripts.iter().all(|s| is_read_only_sed_script(s)) {
        return Err(USAGE.into());
    }
    Ok(files)
}

pub(super) fn check_find(args: &[String]) -> Result<(), Reason> {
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
