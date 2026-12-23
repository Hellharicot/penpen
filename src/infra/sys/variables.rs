use super::command::SHELL;
use crate::base::common::now;
use fancy_regex::{Captures, Regex};
use std::env;
use std::sync::LazyLock;

/// Best-effort OS distribution name (Linux: /etc/os-release PRETTY_NAME).
fn os_distro() -> String {
    if env::consts::OS == "linux"
        && let Ok(content) = std::fs::read_to_string("/etc/os-release")
    {
        for line in content.lines() {
            if let Some(v) = line.strip_prefix("PRETTY_NAME=") {
                let v = v.trim_matches('"');
                return format!("{v} (linux)");
            }
        }
    }
    env::consts::OS.to_string()
}

/// Best-effort system locale from LANG/LC_ALL env vars.
fn system_locale() -> String {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = env::var(var)
            && !v.is_empty()
            && v != "C"
            && v != "POSIX"
        {
            return v;
        }
    }
    String::new()
}

pub static RE_VARIABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{(\w+)\}\}").unwrap());
pub fn interpolate_variables(text: &mut String) {
    *text = RE_VARIABLE
        .replace_all(text, |caps: &Captures<'_>| {
            let key = &caps[1];
            match key {
                "__os__" => env::consts::OS.to_string(),
                "__os_distro__" => os_distro(),
                "__os_family__" => env::consts::FAMILY.to_string(),
                "__arch__" => env::consts::ARCH.to_string(),
                "__shell__" => SHELL.name.clone(),
                "__locale__" => system_locale(),
                "__now__" => now(),
                "__cwd__" => env::current_dir()
                    .map(|v| v.display().to_string())
                    .unwrap_or_default(),
                _ => format!("{{{{{key}}}}}"),
            }
        })
        .to_string();
}
