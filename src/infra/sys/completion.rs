//! What the shell offers after an option, such as your models after `--model`. The shell
//! asks PenPen itself, with the `COMPLETE` environment variable, so nothing can be outdated.
use crate::infra::client::list_models;
use crate::infra::storage::agents::list_agents;
use crate::infra::storage::file::load_settings;
use crate::infra::storage::session::{default_sessions_dir, list_sessions_in};

use clap_complete::engine::CompletionCandidate;

use std::ffi::OsStr;

/// Those with what was typed at their start, or else anywhere in them.
fn matching(names: Vec<String>, typed: &OsStr) -> Vec<CompletionCandidate> {
    let typed = typed.to_string_lossy();
    let mut found: Vec<_> = names.iter().filter(|v| v.starts_with(&*typed)).collect();
    if found.is_empty() {
        found = names.iter().filter(|v| v.contains(&*typed)).collect();
    }
    found.into_iter().map(CompletionCandidate::new).collect()
}

pub fn models(typed: &OsStr) -> Vec<CompletionCandidate> {
    // Without asking the terminal for its colors.
    let Ok((settings, _)) = load_settings() else {
        return vec![];
    };
    let models = list_models(&settings.providers.read());
    let active = models.iter().filter(|v| v.is_active());
    let found = matching(active.map(|v| v.id()).collect(), typed);
    match found.is_empty() {
        true => matching(models.iter().map(|v| v.id()).collect(), typed),
        false => found,
    }
}

pub fn sessions(typed: &OsStr) -> Vec<CompletionCandidate> {
    matching(list_sessions_in(&default_sessions_dir()), typed)
}

pub fn agents(typed: &OsStr) -> Vec<CompletionCandidate> {
    matching(list_agents(), typed)
}

#[cfg(test)]
mod tests {
    use super::sessions;
    use crate::infra::storage::session::with_test_sessions_dir;

    use std::ffi::OsStr;
    use std::fs;

    #[test]
    fn sessions_completion_respects_test_sessions_dir() {
        let dir = std::env::temp_dir().join(format!("penpen-completion-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("alpha.yaml"), "").unwrap();
        fs::write(dir.join("beta.yaml"), "").unwrap();

        let names: Vec<String> = with_test_sessions_dir(dir.clone(), || {
            sessions(OsStr::new("al"))
                .into_iter()
                .map(|c| c.get_value().to_string_lossy().into_owned())
                .collect()
        });
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(names, vec!["alpha"]);
    }
}
