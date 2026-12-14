use crate::config::paths;
use crate::config::settings::ReplSettings;
use crate::utils::edit_files;

use anyhow::{Result, anyhow};

use std::env;
use std::sync::OnceLock;

static EDITOR: OnceLock<Option<String>> = OnceLock::new();

impl ReplSettings {
    pub fn edit_config(&self) -> Result<()> {
        let files = [paths::config_file(), paths::clients_file()];
        edit_files(&self.editor()?, &files)?;
        println!(
            "NOTE: Changes to '{}' and '{}' are reloaded automatically.",
            files[0].display(),
            files[1].display(),
        );
        Ok(())
    }

    pub fn editor(&self) -> Result<String> {
        EDITOR.get_or_init(move || {
            let editor = self.editor.clone()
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
        .ok_or_else(|| anyhow!("Editor not found. Please add the `editor` configuration or set the $EDITOR or $VISUAL environment variable."))
    }
}
