//! The blacklist of what agents read without asking: dotfiles, and the `.env` of PenPen.
//!
//! The names of these files can be listed, not what is in them. The user can still allow a
//! command that reads one, as for any command that is not automatic.
use crate::config::paths::env_file;

use std::path::Path;

pub const REFUSED: &str = "is a dotfile, which is not read without asking";

/// For `rg` and `grep`, which can be told to look into them. Each one twice, as an option
/// before could take the first as its value.
const RG: [&str; 2] = ["--iglob=!.*", "--iglob=!.*"];
const GREP: [&str; 4] = [
    "--exclude=.[!./]*",
    "--exclude-dir=.[!./]*",
    "--exclude=.[!./]*",
    "--exclude-dir=.[!./]*",
];
/// For the diffs of Git. Twice, as above.
pub const GIT: [&str; 4] = [
    ":(top,exclude,glob)**/.*",
    ":(top,exclude,glob)**/.*/**",
    ":(top,exclude,glob)**/.*",
    ":(top,exclude,glob)**/.*/**",
];

/// From the root, so a project that is itself in `~/.config` reads as any other.
pub fn is_blacklisted(root: &Path, path: &Path) -> bool {
    let below = path.strip_prefix(root).unwrap_or(path);
    let is_dotfile = |name: &str| name.starts_with('.') && name != "." && name != "..";
    below.iter().any(|v| is_dotfile(&v.to_string_lossy()))
        || env_file().canonicalize().is_ok_and(|v| v == path)
}

/// In an argument of Git, which also reads what is committed or deleted: `HEAD:.env`.
pub fn is_named_to_git(arg: &str) -> bool {
    let is_option = arg.starts_with('-') && !arg.starts_with("-L");
    let path = arg.rsplit([':', ')']).next().unwrap_or_default();
    // `..main` is a range of commits.
    !is_option
        && path
            .split(['/', '\\'])
            .any(|v| v.starts_with('.') && v != "." && !v.starts_with(".."))
}

/// Adds to a search what leaves them out, after the options of the agent, as the last one wins.
pub fn leave_out(argv: &mut Vec<String>) {
    let options: &[&str] = match argv[0].as_str() {
        "rg" => &RG,
        "grep" => &GREP,
        _ => return,
    };
    let end = argv.iter().position(|v| v == "--").unwrap_or(argv.len());
    argv.splice(end..end, options.iter().map(|v| v.to_string()));
}
