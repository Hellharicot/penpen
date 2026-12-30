use super::command::edit_file;
use crate::domain::config::settings::TuiSettings;
use crate::domain::config::store::ConfigPart;
use crate::domain::ui_port::{self, Kind};
use crate::infra::storage::paths;

use anyhow::{Result, anyhow};

use std::env;
use std::sync::OnceLock;

static EDITOR: OnceLock<Option<String>> = OnceLock::new();

/// One of the files that are reloaded when they change.
pub fn edit_config(settings: &TuiSettings, part: ConfigPart) -> Result<()> {
    let path = paths::part_file(part);
    edit_file(&editor(settings)?, &path)?;
    let note = format!(
        "Changes to '{}' are reloaded automatically.",
        path.display()
    );
    ui_port::note(Kind::Dim, &note);
    Ok(())
}

pub fn editor(settings: &TuiSettings) -> Result<String> {
    EDITOR
        .get_or_init(move || {
            let editor = settings
                .editor
                .clone()
                .or_else(|| env::var("VISUAL").ok().or_else(|| env::var("EDITOR").ok()))
                .unwrap_or_else(|| {
                    if cfg!(windows) {
                        "notepad".to_string()
                    } else {
                        "nano".to_string()
                    }
                });
            which::which(&editor).ok().map(|_| editor)
        })
        .clone()
        .ok_or_else(|| {
            anyhow!(
                "Editor not found. Please add the `editor` configuration or set the $EDITOR or $VISUAL environment variable."
            )
        })
}
