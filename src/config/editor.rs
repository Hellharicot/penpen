use crate::config::paths;
use crate::config::settings::ReplSettings;
use crate::utils::edit_file;

use anyhow::{Result, anyhow};

use std::env;
use std::path::Path;
use std::sync::OnceLock;

static EDITOR: OnceLock<Option<String>> = OnceLock::new();

impl ReplSettings {
    pub fn edit_config(&self) -> Result<()> {
        self.edit(&paths::config_file())
    }

    pub fn edit_clients(&self) -> Result<()> {
        self.edit(&paths::clients_file())
    }

    /// One that is reloaded when it changes.
    fn edit(&self, path: &Path) -> Result<()> {
        edit_file(&self.editor()?, path)?;
        let note = format!(
            "Changes to '{}' are reloaded automatically.",
            path.display()
        );
        crate::utils::ui::note(crate::utils::ui::Kind::Dim, &note);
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
