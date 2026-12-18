//! Which agents exist: those built into PenPen, and the files of the user in `agents/`, which
//! replace a built-in one of the same name. An agent is a system prompt, with its settings in
//! the front matter: see `Role::new`.
//!
//! Names such as `_dev` belong to the agents of CODE mode, which users can neither list nor
//! select.
use crate::chat::Role;
use crate::config::paths;

use std::collections::BTreeSet;
use std::fs::{read_dir, read_to_string};
use std::path::Path;

const BUILT_IN: [(&str, &str); 3] = [
    ("coder", include_str!("../../assets/agents/coder.md")),
    (
        "researcher",
        include_str!("../../assets/agents/researcher.md"),
    ),
    ("reviewer", include_str!("../../assets/agents/reviewer.md")),
];

/// Sorted by name.
pub fn list_agents() -> Vec<String> {
    list_agents_in(&paths::agents_dir())
}

fn list_agents_in(dir: &Path) -> Vec<String> {
    let mut names: BTreeSet<String> = BUILT_IN.iter().map(|v| v.0.to_string()).collect();
    for entry in read_dir(dir).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let Some(name) = file.to_str().and_then(|v| v.strip_suffix(".md")) else {
            continue;
        };
        if entry.path().is_file() && !is_internal_agent_name(name) {
            names.insert(name.to_string());
        }
    }
    names.into_iter().collect()
}

/// Those that have a file of the user, which `:agent delete` can delete.
pub fn list_user_agents() -> Vec<String> {
    let dir = paths::agents_dir();
    let names = list_agents_in(&dir).into_iter();
    names
        .filter(|v| dir.join(format!("{v}.md")).is_file())
        .collect()
}

pub fn has_agent(name: &str) -> bool {
    agent_text(name).is_some()
}

/// The file of the user, or else the built-in one.
pub fn agent_text(name: &str) -> Option<String> {
    agent_text_in(&paths::agents_dir(), name)
}

/// An agent is a file right in the folder of agents.
pub(in crate::chat) fn check_agent_name(name: &str) -> Result<(), String> {
    let is_plain = !name.is_empty()
        && !name.contains(['/', '\\'])
        // `C:name` is on another drive.
        && !(cfg!(windows) && name.contains(':'));
    match is_plain {
        true => Ok(()),
        false => Err(format!(
            "Invalid agent name '{name}': it is the name of a file, without its folder"
        )),
    }
}

fn agent_text_in(dir: &Path, name: &str) -> Option<String> {
    check_agent_name(name).ok()?;
    if let Ok(text) = read_to_string(dir.join(format!("{name}.md"))) {
        return Some(text);
    }
    let built_in = BUILT_IN.iter().find(|v| v.0 == name);
    built_in.map(|v| v.1.to_string())
}

pub fn is_built_in(name: &str) -> bool {
    BUILT_IN.iter().any(|v| v.0 == name)
}

/// From its front matter. Empty when it has none.
pub fn agent_description(name: &str) -> String {
    let text = agent_text(name).unwrap_or_default();
    Role::new(name, &text).description().to_string()
}

pub fn is_internal_agent_name(name: &str) -> bool {
    internal_agent_role(name).is_some()
}

/// The role of an agent of CODE mode: `dev` for `_dev`. `None` for any other name.
pub fn internal_agent_role(name: &str) -> Option<&str> {
    name.strip_prefix('_')
        .filter(|role| !role.is_empty())
}

/// A legacy agent file or folder, and the setting that replaces it.
fn legacy_agent_file(path: &Path, name: &str) -> Option<String> {
    if let Some(role) = internal_agent_role(name)
        && (path.join("agent_card.yaml").is_file() || path.join("config.yaml").is_file())
    {
        return Some(format!(
            "agents/{name}/: API parameters now code.agents.{role} in config.yaml"
        ));
    }
    path.join("agent_card.yaml")
        .is_file()
        .then(|| format!("agents/{name}/: now agents/{name}.md"))
}

/// What versions before the merge of roles and agents left, which PenPen no longer reads: each
/// file or folder, and what replaces it.
pub fn legacy_agent_files() -> Vec<String> {
    let mut found = vec![];
    let has_roles = read_dir(paths::local_path("roles"))
        .into_iter()
        .flatten()
        .flatten();
    if has_roles
        .into_iter()
        .any(|v| v.path().extension().is_some_and(|v| v == "md"))
    {
        found.push("roles/: each role is now an agent, agents/<name>.md".to_string());
    }
    for entry in read_dir(paths::agents_dir())
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(message) = legacy_agent_file(&path, &name) {
            found.push(message);
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::{BUILT_IN, agent_text_in, internal_agent_role, legacy_agent_file, list_agents_in};
    use crate::chat::Role;

    #[test]
    fn the_files_of_the_user_add_to_the_built_in_agents_and_replace_them() {
        let dir = std::env::temp_dir().join(format!("penpen-agents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("coder.md"), "Mine.").unwrap();
        std::fs::write(dir.join("short.md"), "Answer briefly.").unwrap();
        std::fs::write(dir.join("_dev.md"), "model: x").unwrap();
        let names = list_agents_in(&dir);
        assert_eq!(names, ["coder", "researcher", "reviewer", "short"]);
        assert_eq!(agent_text_in(&dir, "coder").as_deref(), Some("Mine."));
        assert!(agent_text_in(&dir, "reviewer").unwrap().contains("<role>"));
        assert_eq!(agent_text_in(&dir, "../short"), None);
        assert_eq!(agent_text_in(&dir, "unknown"), None);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(internal_agent_role("_dev"), Some("dev"));
        assert_eq!(internal_agent_role("dev"), None);
    }

    #[test]
    fn legacy_code_agents_point_to_code_agents_not_markdown() {
        let dir = std::env::temp_dir().join(format!("penpen-legacy-agent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let agent = dir.join("_reviewer");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(agent.join("config.yaml"), "model: old").unwrap();

        let message = legacy_agent_file(&agent, "_reviewer").unwrap();
        assert!(message.contains("code.agents.reviewer"), "{message}");
        assert!(!message.contains("agents/_reviewer.md"), "{message}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// As the agents of CODE mode: their sections, and a description for `delegate`.
    #[test]
    fn the_built_in_agents_are_written_like_those_of_code_mode() {
        for (name, text) in BUILT_IN {
            let agent = Role::new(name, text);
            assert!(!agent.description().is_empty(), "{name}");
            for section in ["<role>", "<scope>", "<protocol>", "<stopping>", "<output>"] {
                assert!(agent.prompt().contains(section), "{name} lacks {section}");
            }
            for delegate in agent.delegates() {
                assert!(
                    BUILT_IN.iter().any(|v| v.0 == delegate),
                    "{name}: {delegate}"
                );
            }
        }
    }
}
