//! Attaching files, directories, URLs, commands, or the last reply to a conversation.
use super::context::AppContext;
use crate::base::AbortSignal;
use crate::domain::conversation::attachments::Attachments;
use crate::domain::ui_port::say;
use crate::infra::sys::abortable_run_with_spinner;

use anyhow::{Result, bail};

/// Loads sources from the conversation's configured loaders and last reply.
pub async fn load_attachments(config: &AppContext, sources: Vec<String>) -> Result<Attachments> {
    let Some(loader) = config.attachment_loader.as_ref() else {
        bail!("No attachment loader configured");
    };
    let loaders = config.settings.files.read().loaders.clone();
    let reply = last_reply(config);
    loader.load(&loaders, reply, sources).await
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
    use crate::domain::conversation::attachments::{AttachmentLoader, Attachments};

    use anyhow::Result;

    use std::collections::HashMap;
    use std::sync::Arc;

    #[derive(Debug)]
    struct FakeAttachmentLoader;

    #[async_trait::async_trait]
    impl AttachmentLoader for FakeAttachmentLoader {
        async fn load(
            &self,
            _loaders: &HashMap<String, String>,
            last_reply: Option<String>,
            sources: Vec<String>,
        ) -> Result<Attachments> {
            let mut loaded = Attachments::default();
            let mut unique = Vec::new();
            for source in sources {
                if !unique.contains(&source) {
                    loaded.add_document("FILE", &source, "[package]".to_string());
                    unique.push(source);
                }
            }
            loaded.set_last_reply(last_reply);
            loaded.set_sources(unique);
            Ok(loaded)
        }
    }

    #[tokio::test]
    async fn the_text_comes_before_what_is_attached() {
        let path = "/tmp/fake/Cargo.toml".to_string();
        let config = AppContext::default().with_attachment_loader(Arc::new(FakeAttachmentLoader));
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
    }
}
