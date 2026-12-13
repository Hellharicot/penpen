use crate::config::paths;
use crate::config::settings::ReplSettings;
use crate::utils::edit_file;

use anyhow::{Result, anyhow};

use std::env;
use std::sync::OnceLock;

static EDITOR: OnceLock<Option<String>> = OnceLock::new();

impl ReplSettings {
    pub fn edit_config(&self) -> Result<()> {
        let config_path = paths::config_file();
        let editor = self.editor()?;
        edit_file(&editor, &config_path)?;
        println!(
            "NOTE: Changes to '{}' are reloaded automatically while {} runs.",
            config_path.display(),
            env!("CARGO_CRATE_NAME"),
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
