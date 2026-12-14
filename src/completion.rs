//! What the shell offers after an option, such as your models after `--model`. The shell
//! asks PenPen itself, with the `COMPLETE` environment variable, so nothing can be outdated.
use crate::chat::{Conversation, list_agents};
use crate::client::{ModelType, list_models};
use crate::config::file::ConfigFile;
use crate::config::paths;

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
    // Not the whole startup: it asks the terminal for its colors.
    let Ok(file) = ConfigFile::load_from_file(&paths::config_file()) else {
        return vec![];
    };
    let (settings, _) = file.into_parts();
    let models = list_models(&settings.providers.read(), ModelType::Chat);
    matching(models.iter().map(|v| v.id()).collect(), typed)
}

pub fn roles(typed: &OsStr) -> Vec<CompletionCandidate> {
    matching(Conversation::list_roles(), typed)
}

pub fn sessions(typed: &OsStr) -> Vec<CompletionCandidate> {
    matching(Conversation::default().list_sessions(), typed)
}

pub fn agents(typed: &OsStr) -> Vec<CompletionCandidate> {
    matching(list_agents(), typed)
}

pub fn rags(typed: &OsStr) -> Vec<CompletionCandidate> {
    matching(Conversation::list_rags(), typed)
}
