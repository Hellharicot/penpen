//! Default blackboard document templates (independent of Git and workspace layout).
use crate::domain::harness::templates::blackboard_template;

use anyhow::{Context, Result, bail};

use std::fs::write;
use std::path::Path;

pub fn ensure_blackboard_file(dir: &Path, file: &str) -> Result<bool> {
    let path = dir.join(file);
    if path.exists() {
        return Ok(false);
    }
    let Some(fm) = crate::infra::harness::board::state::default_state(file) else {
        bail!("No default state for `{file}`");
    };
    let template = file.strip_suffix(".md").unwrap_or(file);
    let content = blackboard_file_content(template, fm)?;
    write(&path, content).with_context(|| format!("Unable to write `{}`", path.display()))?;
    let pairs: Vec<(&str, &str)> = fm
        .lines()
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim(), v.trim())))
        .collect();
    crate::infra::harness::board::state::set_state(dir, file, &pairs)?;
    Ok(true)
}

pub fn blackboard_file_content(template_name: &str, _state: &str) -> Result<String> {
    let template = blackboard_template(template_name)
        .with_context(|| format!("Unknown blackboard template `{template_name}`"))?;
    Ok(strip_leading_delimiter(template).to_string())
}

fn strip_leading_delimiter(text: &str) -> &str {
    let trimmed = text.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---")
        && let Some(end) = rest.find("\n---")
    {
        return rest[end + 4..].trim_start_matches('\n');
    }
    trimmed
}
