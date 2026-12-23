//! Attaching files, directories, URLs, commands, or the last reply to a conversation.
use super::context::AppContext;
use crate::base::AbortSignal;
use crate::domain::ui_port::say;
use crate::infra::storage::attachments::Attachments;
use crate::infra::sys::abortable_run_with_spinner;

use anyhow::Result;

/// Loads sources from the conversation's configured loaders and last reply.
pub async fn load_attachments(config: &AppContext, sources: Vec<String>) -> Result<Attachments> {
    let loaders = config.settings.files.read().loaders.clone();
    let reply = last_reply(config);
    Attachments::load_with(&loaders, reply, sources).await
}

/// Adds these sources to the conversation's next message.
pub async fn attach(
    config: &AppContext,
    sources: Vec<String>,
    abort_signal: AbortSignal,
) -> Result<()> {
    let loading = load_attachments(config, sources);
    let added = abortable_run_with_spinner(loading, "Loading files", abort_signal).await?;
    say!(Dim, "{}", added.summary());
    let mut conversation = config.conversation.write();
    if conversation.working_mode.is_dev() {
        added.check_text_only()?;
    }
    match conversation.attachments.as_mut() {
        Some(attachments) => attachments.extend(added),
        None => conversation.attachments = Some(added),
    }
    Ok(())
}

fn last_reply(config: &AppContext) -> Option<String> {
    let conversation = config.conversation.read();
    let last = conversation.last_message.as_ref()?;
    match last.output.is_empty() {
        false => Some(last.output.clone()),
        true => last.input.last_reply().map(|v| v.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::load_attachments;
    use crate::chat::{AppContext, Input};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn project(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("penpen-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Cargo.toml"), "[package]").unwrap();
        dir
    }

    #[tokio::test]
    async fn the_text_comes_before_what_is_attached() {
        let dir = project("attach-text");
        let path = dir.join("Cargo.toml").display().to_string();
        let config = AppContext::default();
        let loaded = load_attachments(&config, vec![path.clone(), path.clone()])
            .await
            .unwrap();
        let input = Input::with_attachments(&config, "explain", loaded.clone());
        assert_eq!(
            input.text(),
            format!("explain\n\n============ FILE: {path} ============\n[package]")
        );
        assert_eq!(input.raw(), format!(":file {path} -- explain"));
        assert_eq!(loaded.message(""), "\n[package]");
        fs::remove_dir_all(Path::new(&dir)).unwrap();
    }
}
