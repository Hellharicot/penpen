//! Side-effecting helpers for `Role`: variable interpolation on load and saving to disk.
use crate::base::ensure_parent_exists;
pub use crate::domain::conversation::role::{Role, RoleLike};
use crate::domain::ui_port::say;
use crate::infra::sys::interpolate_variables;

use anyhow::{Context, Result};

use std::path::Path;

impl Role {
    /// From the text of an agent file: YAML front matter, then the system prompt,
    /// with system/environment variable interpolation applied.
    pub fn new(name: &str, content: &str) -> Self {
        Self::new_with(name, content, interpolate_variables)
    }

    pub fn save(&mut self, name: &str, path: &Path, is_repl: bool) -> Result<()> {
        ensure_parent_exists(path)?;
        let content = self.export();
        std::fs::write(path, content).with_context(|| {
            format!(
                "Failed to write agent {} to {}",
                self.name(),
                path.display()
            )
        })?;
        if is_repl {
            say!(Done, "Saved the agent to '{}'.", path.display());
        }
        self.set_name(name);
        Ok(())
    }
}
