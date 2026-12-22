//! The blacklist of what agents read without asking: dotfiles, and the `.env` of PenPen.
//!
//! The names of these files can be listed, not what is in them. The user can still allow a
//! command that reads one, as for any command that is not automatic.
use crate::config::paths::env_file;

use std::path::Path;

pub const REFUSED: &str = "is a dotfile, which is not read without asking";

/// Rewrites a dotfile refusal for `run_read` without locking the agent onto a specific shell command.
pub fn read_refusal_message(reason: &str, can_use_run_write: bool) -> String {
    if !reason.contains(REFUSED) {
        return reason.to_string();
    }
    let hint = if can_use_run_write {
        "is a dotfile. Use `run_write` to read it or continue without it."
    } else {
        "is a dotfile. Do not retry reading it here; continue without it."
    };
    reason.replace(REFUSED, hint)
}

/// For `rg` and `grep`, which can be told to look into them. Each one twice, as an option
/// before could take the first as its value.
const RG: [&str; 2] = ["--iglob=!.*", "--iglob=!.*"];
const GREP: [&str; 4] = [
    "--exclude=.[!./]*",
    "--exclude-dir=.[!./]*",
    "--exclude=.[!./]*",
    "--exclude-dir=.[!./]*",
];
/// In an argument of Git, whether it names PenPen's private `.penpen` folder (even in an older
/// revision such as `HEAD~1:.penpen/harness/state.yaml`).
pub fn is_private_git_arg(arg: &str) -> bool {
    let is_option = arg.starts_with('-') && !arg.starts_with("-L");
    let path = arg.rsplit([':', ')']).next().unwrap_or_default();
    !is_option
        && path
            .split(['/', '\\'])
            .any(|v| v.eq_ignore_ascii_case(crate::harness::workspace::project::PRIVATE_FOLDER))
}

/// For the diffs of Git when only `.penpen` must stay excluded (`read_dotfiles: true`).
pub const PRIVATE_GIT: [&str; 4] = [
    ":(top,exclude,glob)**/.penpen",
    ":(top,exclude,glob)**/.penpen/**",
    ":(top,exclude,glob)**/.penpen",
    ":(top,exclude,glob)**/.penpen/**",
];
/// For the diffs of Git. Twice, as above.
pub const GIT: [&str; 4] = [
    ":(top,exclude,glob)**/.*",
    ":(top,exclude,glob)**/.*/**",
    ":(top,exclude,glob)**/.*",
    ":(top,exclude,glob)**/.*/**",
];

/// Whether `path` is PenPen's own `.env` (API keys), which is never readable regardless of
/// `read_dotfiles`.
pub fn is_penpen_env(path: &Path) -> bool {
    env_file().canonicalize().is_ok_and(|v| v == path)
}

/// From the root, so a project that is itself in `~/.config` reads as any other.
pub fn is_blacklisted(root: &Path, path: &Path) -> bool {
    let below = path.strip_prefix(root).unwrap_or(path);
    let is_dotfile = |name: &str| name.starts_with('.') && name != "." && name != "..";
    below.iter().any(|v| is_dotfile(&v.to_string_lossy())) || is_penpen_env(path)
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
    match argv[0].as_str() {
        "rg" => {
            let end = argv.iter().position(|v| v == "--").unwrap_or(argv.len());
            argv.splice(end..end, RG.iter().map(|v| v.to_string()));
        }
        "grep" => {
            let end = argv.iter().position(|v| v == "--").unwrap_or(argv.len());
            argv.splice(end..end, GREP.iter().map(|v| v.to_string()));
        }
        "find" => prune_find(argv, true),
        _ => {}
    }
}

/// Rewrites `find` arguments so `.penpen` (and dotfiles when `hide_dotfiles` is true) are pruned
/// instead of listed, preserving starting paths, global options, and explicit actions.
pub fn prune_find(argv: &mut Vec<String>, hide_dotfiles: bool) {
    let args = &argv[1..];
    let is_expr_start = |arg: &str| arg.starts_with('-') || arg == "(" || arg == "!";
    let path_end = args
        .iter()
        .position(|v| is_expr_start(v))
        .unwrap_or(args.len());
    let mut paths: Vec<String> = args[..path_end].to_vec();
    if paths.is_empty() {
        paths.push(".".to_string());
    }

    let mut globals = Vec::new();
    let mut rest = Vec::new();
    let mut has_depth = false;
    let mut i = path_end;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "-depth" | "-mount" | "-xdev") && rest.is_empty() {
            if arg == "-depth" {
                has_depth = true;
            }
            globals.push(args[i].clone());
            i += 1;
        } else if matches!(arg, "-maxdepth" | "-mindepth" | "-regextype") && rest.is_empty() {
            globals.push(args[i].clone());
            if let Some(val) = args.get(i + 1) {
                globals.push(val.clone());
                i += 2;
            } else {
                i += 1;
            }
        } else {
            rest.extend(args[i..].iter().cloned());
            break;
        }
    }

    // `-depth` can also appear later in the expression and still disables `-prune` globally.
    if !has_depth {
        let mut filtered = Vec::with_capacity(rest.len());
        let mut skip_value = false;
        for arg in rest {
            if skip_value {
                skip_value = false;
                filtered.push(arg);
                continue;
            }
            if matches!(
                arg.as_str(),
                "-name" | "-iname" | "-path" | "-ipath" | "-wholename" | "-regex" | "-iregex"
            ) {
                skip_value = true;
                filtered.push(arg);
                continue;
            }
            if arg == "-depth" {
                has_depth = true;
                globals.push(arg);
                continue;
            }
            filtered.push(arg);
        }
        rest = filtered;
    }

    let has_action = rest.iter().any(|v| {
        matches!(
            v.as_str(),
            "-print" | "-print0" | "-printf" | "-ls" | "-quit"
        )
    });
    let mut out = Vec::with_capacity(argv.len() + 24);
    out.push(argv[0].clone());
    out.extend(paths);
    out.extend(globals);

    if has_depth {
        // `-depth` disables `-prune`; filter matched paths while preserving `.` and `..`.
        let filter: &[&str] = if hide_dotfiles {
            &[
                "!", "-path", "*/.*", "(", "-name", ".", "-o", "-name", "..", "-o", "!", "-name",
                ".*", ")",
            ]
        } else {
            &[
                "!",
                "-ipath",
                "*/.penpen",
                "!",
                "-ipath",
                "*/.penpen/*",
                "!",
                "-iname",
                ".penpen",
            ]
        };
        out.extend(filter.iter().map(|v| v.to_string()));
        if !rest.is_empty() {
            out.push("-a".to_string());
            out.push("(".to_string());
            out.extend(rest);
            out.push(")".to_string());
        }
        if !has_action {
            out.push("-print".to_string());
        }
    } else {
        out.push("(".to_string());
        if hide_dotfiles {
            out.extend(
                [
                    "-name", ".*", "!", "-name", ".", "!", "-name", "..", "-prune",
                ]
                .iter()
                .map(|v| v.to_string()),
            );
        } else {
            out.extend(
                ["-iname", ".penpen", "-prune"]
                    .iter()
                    .map(|v| v.to_string()),
            );
        }
        out.push(")".to_string());
        out.push("-o".to_string());
        if rest.is_empty() {
            out.push("-print".to_string());
        } else if has_action {
            out.push("(".to_string());
            out.extend(rest);
            out.push(")".to_string());
        } else {
            out.push("(".to_string());
            out.extend(rest);
            out.push(")".to_string());
            out.push("-print".to_string());
        }
    }
    *argv = out;
}

#[cfg(test)]
mod tests {
    use super::{REFUSED, prune_find, read_refusal_message};

    fn run_prune(args: &[&str], hide_dotfiles: bool) -> Vec<String> {
        let mut argv: Vec<String> = args.iter().map(|v| v.to_string()).collect();
        prune_find(&mut argv, hide_dotfiles);
        argv
    }

    #[test]
    fn read_refusal_message_adapts_to_run_write_access() {
        let raw = format!("`.gitignore` {REFUSED}");
        assert_eq!(
            read_refusal_message(&raw, true),
            "`.gitignore` is a dotfile. Use `run_write` to read it or continue without it."
        );
        assert_eq!(
            read_refusal_message(&raw, false),
            "`.gitignore` is a dotfile. Do not retry reading it here; continue without it."
        );
        assert_eq!(read_refusal_message("other error", true), "other error");
    }

    #[test]
    fn prune_find_preserves_semantics() {
        assert_eq!(
            run_prune(&["find", "."], true),
            vec![
                "find", ".", "(", "-name", ".*", "!", "-name", ".", "!", "-name", "..", "-prune",
                ")", "-o", "-print"
            ]
        );
        assert_eq!(
            run_prune(&["find", "src", "-maxdepth", "2", "-type", "f"], true),
            vec![
                "find",
                "src",
                "-maxdepth",
                "2",
                "(",
                "-name",
                ".*",
                "!",
                "-name",
                ".",
                "!",
                "-name",
                "..",
                "-prune",
                ")",
                "-o",
                "(",
                "-type",
                "f",
                ")",
                "-print"
            ]
        );
        assert_eq!(
            run_prune(&["find", ".", "-name", "*.rs", "-print0"], false),
            vec![
                "find", ".", "(", "-iname", ".penpen", "-prune", ")", "-o", "(", "-name", "*.rs",
                "-print0", ")"
            ]
        );
        assert_eq!(
            run_prune(&["find", ".", "-depth", "-type", "f"], true),
            vec![
                "find", ".", "-depth", "!", "-path", "*/.*", "(", "-name", ".", "-o", "-name",
                "..", "-o", "!", "-name", ".*", ")", "-a", "(", "-type", "f", ")", "-print"
            ]
        );
        assert_eq!(
            run_prune(&["find", ".", "-type", "f", "-depth"], true),
            vec![
                "find", ".", "-depth", "!", "-path", "*/.*", "(", "-name", ".", "-o", "-name",
                "..", "-o", "!", "-name", ".*", ")", "-a", "(", "-type", "f", ")", "-print"
            ]
        );
    }
}
