use crate::chat::role::INPUT_PLACEHOLDER;
use crate::chat::{AppContext, Conversation};
use crate::client::{Model, ModelType};
use crate::config::paths;
use crate::rag::{Rag, TEMP_RAG_NAME};
use crate::utils::{AbortSignal, edit_file, temp_file};

use anyhow::{Context, Result, bail};

use std::fs::{read_dir, remove_file};
use std::path::PathBuf;
use std::sync::Arc;

const CONTEXT_PLACEHOLDER: &str = "__CONTEXT__";

const RAG_PROMPT: &str = r#"Answer the query based on the context while respecting the rules. (user query, some textual context and rules, all inside xml tags)

<context>
__CONTEXT__
</context>

<rules>
- If you don't know, just say so.
- If you are not sure, ask for clarification.
- Answer in the same language as the user query.
- If the context appears unreadable or of poor quality, tell the user then answer as best as you can.
- If the answer is not in the context but you think you know the answer, explain that to the user then answer with your own knowledge.
- Answer directly and without using xml tags.
</rules>

<user_query>
__INPUT__
</user_query>"#;

pub(in crate::chat) fn update_rag<F>(config: &AppContext, f: F) -> Result<()>
where
    F: FnOnce(&mut Rag) -> Result<()>,
{
    let mut rag = match config.conversation.read().rag.clone() {
        Some(v) => v.as_ref().clone(),
        None => bail!("No RAG"),
    };
    f(&mut rag)?;
    config.conversation.write().rag = Some(Arc::new(rag));
    Ok(())
}

impl Conversation {
    pub fn rag_file(&self, name: &str) -> PathBuf {
        match &self.agent {
            Some(agent) => paths::agent_rag_file(agent.name(), name),
            None => paths::rags_dir().join(format!("{name}.yaml")),
        }
    }

    pub fn set_rag_reranker_model(config: &AppContext, value: Option<String>) -> Result<()> {
        if let Some(id) = &value {
            Model::retrieve_model(&config.settings.providers.read(), id, ModelType::Reranker)?;
        }
        let has_rag = config.conversation.read().rag.is_some();
        match has_rag {
            true => update_rag(config, |rag| {
                rag.set_reranker_model(value)?;
                Ok(())
            })?,
            false => config.settings.rag.write().reranker_model = value,
        }
        Ok(())
    }

    pub fn set_rag_top_k(config: &AppContext, value: usize) -> Result<()> {
        let has_rag = config.conversation.read().rag.is_some();
        match has_rag {
            true => update_rag(config, |rag| {
                rag.set_top_k(value)?;
                Ok(())
            })?,
            false => config.settings.rag.write().top_k = value,
        }
        Ok(())
    }

    pub async fn use_rag(
        config: &AppContext,
        rag: Option<&str>,
        abort_signal: AbortSignal,
    ) -> Result<()> {
        if config.conversation.read().agent.is_some() {
            bail!("Cannot perform this operation because you are using a agent")
        }
        let rag = match rag {
            None => {
                let rag_path = config.conversation.read().rag_file(TEMP_RAG_NAME);
                if rag_path.exists() {
                    remove_file(&rag_path).with_context(|| {
                        format!("Failed to cleanup previous '{TEMP_RAG_NAME}' rag")
                    })?;
                }
                Rag::init(
                    &config.settings.rag_context(),
                    TEMP_RAG_NAME,
                    &rag_path,
                    &[],
                    abort_signal,
                )
                .await?
            }
            Some(name) => {
                let rag_path = config.conversation.read().rag_file(name);
                if !rag_path.exists() {
                    Rag::init(
                        &config.settings.rag_context(),
                        name,
                        &rag_path,
                        &[],
                        abort_signal,
                    )
                    .await?
                } else {
                    Rag::load(&config.settings.rag_context(), name, &rag_path)?
                }
            }
        };
        config.conversation.write().rag = Some(Arc::new(rag));
        Ok(())
    }

    pub async fn edit_rag_docs(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
        let mut rag = match config.conversation.read().rag.clone() {
            Some(v) => v.as_ref().clone(),
            None => bail!("No RAG"),
        };

        let document_paths = rag.document_paths();
        let temp_file = temp_file(&format!("-rag-{}", rag.name()), ".txt");
        tokio::fs::write(&temp_file, &document_paths.join("\n"))
            .await
            .with_context(|| format!("Failed to write to '{}'", temp_file.display()))?;
        let editor = config.settings.repl.read().editor()?;
        edit_file(&editor, &temp_file)?;
        let new_document_paths = tokio::fs::read_to_string(&temp_file)
            .await
            .with_context(|| format!("Failed to read '{}'", temp_file.display()))?;
        let new_document_paths = new_document_paths
            .split('\n')
            .filter_map(|v| {
                let v = v.trim();
                if v.is_empty() {
                    None
                } else {
                    Some(v.to_string())
                }
            })
            .collect::<Vec<_>>();
        if new_document_paths.is_empty() || new_document_paths == document_paths {
            bail!("No changes")
        }
        rag.refresh_document_paths(
            &new_document_paths,
            false,
            &config.settings.rag_context(),
            abort_signal,
        )
        .await?;
        config.conversation.write().rag = Some(Arc::new(rag));
        Ok(())
    }

    pub async fn rebuild_rag(config: &AppContext, abort_signal: AbortSignal) -> Result<()> {
        let mut rag = match config.conversation.read().rag.clone() {
            Some(v) => v.as_ref().clone(),
            None => bail!("No RAG"),
        };
        let document_paths = rag.document_paths().to_vec();
        rag.refresh_document_paths(
            &document_paths,
            true,
            &config.settings.rag_context(),
            abort_signal,
        )
        .await?;
        config.conversation.write().rag = Some(Arc::new(rag));
        Ok(())
    }

    pub fn rag_sources(config: &AppContext) -> Result<String> {
        match config.conversation.read().rag.as_ref() {
            Some(rag) => match rag.get_last_sources() {
                Some(v) => Ok(v),
                None => bail!("No sources"),
            },
            None => bail!("No RAG"),
        }
    }

    pub fn rag_info(&self) -> Result<String> {
        if let Some(rag) = &self.rag {
            rag.export()
        } else {
            bail!("No RAG")
        }
    }

    pub fn exit_rag(&mut self) -> Result<()> {
        self.rag.take();
        Ok(())
    }

    pub async fn search_rag(
        config: &AppContext,
        rag: &Rag,
        text: &str,
        abort_signal: AbortSignal,
    ) -> Result<String> {
        let (reranker_model, top_k) = rag.get_config();
        let (embeddings, ids) = rag
            .search(text, top_k, reranker_model.as_deref(), abort_signal)
            .await?;
        let role = config.settings.rag.read().role.clone();
        let text = rag_message(role.as_deref(), &embeddings, text)?;
        rag.set_last_sources(&ids);
        Ok(text)
    }

    pub fn list_rags() -> Vec<String> {
        match read_dir(paths::rags_dir()) {
            Ok(rd) => {
                let mut names = vec![];
                for entry in rd.flatten() {
                    let name = entry.file_name();
                    if let Some(name) = name.to_string_lossy().strip_suffix(".yaml") {
                        names.push(name.to_string());
                    }
                }
                names.sort_unstable();
                names
            }
            Err(_) => vec![],
        }
    }
}

/// The message to send: the prompt of a role, or the default one, with what was found and
/// what the user said. They are added to a prompt that does not say where they go.
fn rag_message(role: Option<&str>, context: &str, text: &str) -> Result<String> {
    if context.is_empty() {
        return Ok(text.to_string());
    }
    let mut prompt = match role {
        Some(role) => Conversation::role_prompt(role).context("Invalid `rag.role`")?,
        None => RAG_PROMPT.to_string(),
    };
    for (placeholder, tag) in [
        (CONTEXT_PLACEHOLDER, "context"),
        (INPUT_PLACEHOLDER, "user_query"),
    ] {
        if !prompt.contains(placeholder) {
            prompt.push_str(&format!("\n\n<{tag}>\n{placeholder}\n</{tag}>"));
        }
    }
    // At once, as what was found may contain the other placeholder.
    let (before, after) = match prompt.find(CONTEXT_PLACEHOLDER) {
        Some(start) => (
            &prompt[..start],
            &prompt[start + CONTEXT_PLACEHOLDER.len()..],
        ),
        None => (prompt.as_str(), ""),
    };
    let with_text = |part: &str| part.replace(INPUT_PLACEHOLDER, text);
    Ok(format!(
        "{}{context}{}",
        with_text(before),
        with_text(after)
    ))
}

#[cfg(test)]
mod tests {
    use super::rag_message;
    use crate::config::paths;

    #[test]
    fn a_role_presents_what_was_found() {
        std::fs::create_dir_all(paths::roles_dir()).unwrap();
        let write = |name: &str, prompt: &str| std::fs::write(paths::role_file(name), prompt);
        write("rag-full", "Q: __INPUT__\nC: __CONTEXT__\n").unwrap();
        write("rag-plain", "Be brief.").unwrap();
        let message = |role, context| rag_message(role, context, "why?").unwrap();

        assert_eq!(message(Some("rag-full"), ""), "why?");
        assert_eq!(
            message(Some("rag-full"), "about __INPUT__"),
            "Q: why?\nC: about __INPUT__"
        );
        assert_eq!(
            message(Some("rag-plain"), "facts"),
            "Be brief.\n\n<context>\nfacts\n</context>\n\n<user_query>\nwhy?\n</user_query>"
        );
        assert!(message(None, "facts").contains("<context>\nfacts\n</context>"));
        assert!(rag_message(Some("rag-missing"), "facts", "why?").is_err());
    }
}
