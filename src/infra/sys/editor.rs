use super::command::edit_file;
use crate::domain::config::settings::TuiSettings;
use crate::domain::ui_port::{self, Kind};
use crate::infra::storage::paths;

use anyhow::{Result, anyhow};

use std::env;
use std::path::Path;
use std::sync::OnceLock;

static EDITOR: OnceLock<Option<String>> = OnceLock::new();

pub fn edit_config(settings: &TuiSettings) -> Result<()> {
    edit(settings, &paths::config_file())
}

pub fn edit_clients_file(settings: &TuiSettings) -> Result<()> {
    edit(settings, &paths::clients_file())
}

/// One that is reloaded when it changes.
fn edit(settings: &TuiSettings, path: &Path) -> Result<()> {
    edit_file(&editor(settings)?, path)?;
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
