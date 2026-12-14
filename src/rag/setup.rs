//! Creating a RAG interactively: its embedding model, chunk sizes and documents.
use super::{Rag, RagData};
use crate::client::{Model, ModelType, list_models};
use crate::config::RagContext;
use crate::utils::icons::{OK, WORKING};
use crate::utils::{AbortSignal, IS_STDOUT_TERMINAL, Spinner, abortable_run_with_spinner_rx};
use crate::utils::{common_start, complete_path};

use anyhow::{Result, anyhow, bail};
use inquire::autocompletion::{Autocomplete, Replacement};
use inquire::{CustomUserError, Select, Text, required, validator::Validation};

use std::{fmt::Debug, path::Path};

impl Rag {
    pub async fn init(
        context: &RagContext,
        name: &str,
        save_path: &Path,
        doc_paths: &[String],
        abort_signal: AbortSignal,
    ) -> Result<Self> {
        if !*IS_STDOUT_TERMINAL {
            bail!("Failed to init rag in non-interactive mode");
        }
        println!("{WORKING} Initializing RAG...");
        let (embedding_model, chunk_size, chunk_overlap) = Self::create_config(context)?;
        let (reranker_model, top_k) = {
            let settings = context.settings.read();
            (settings.reranker_model.clone(), settings.top_k)
        };
        let data = RagData::new(
            embedding_model.id(),
            chunk_size,
            chunk_overlap,
            reranker_model,
            top_k,
            embedding_model.max_batch_size(),
        );
        let mut rag = Self::create(context, name, save_path, data)?;
        let mut paths = doc_paths.to_vec();
        if paths.is_empty() {
            let added = ask_documents("Documents:", true)?;
            paths = added.ok_or_else(|| anyhow!("No documents: the RAG was not created"))?;
        };
        let loaders = context.settings.read().document_loaders.clone();
        let (spinner, spinner_rx) = Spinner::create("");
        abortable_run_with_spinner_rx(
            rag.sync_documents(&paths, true, loaders, Some(spinner)),
            spinner_rx,
            abort_signal,
        )
        .await?;
        if rag.save()? {
            println!("{OK} Saved RAG to '{}'.", save_path.display());
        }
        Ok(rag)
    }

    pub fn create_config(context: &RagContext) -> Result<(Model, usize, usize)> {
        let (embedding_model_id, chunk_size, chunk_overlap) = {
            let settings = context.settings.read();
            (
                settings.embedding_model.clone(),
                settings.chunk_size,
                settings.chunk_overlap,
            )
        };
        let embedding_model_id = match embedding_model_id {
            Some(value) => {
                println!("Select embedding model: {value}");
                value
            }
            None => {
                let models = list_models(&context.providers.read(), ModelType::Embedding);
                if models.is_empty() {
                    bail!("No available embedding model");
                }
                select_embedding_model(&models)?
            }
        };
        let embedding_model = Model::retrieve_model(
            &context.providers.read(),
            &embedding_model_id,
            ModelType::Embedding,
        )?;

        let chunk_size = match chunk_size {
            Some(value) => {
                println!("Set chunk size: {value}");
                value
            }
            None => set_chunk_size(&embedding_model)?,
        };
        let chunk_overlap = match chunk_overlap {
            Some(value) => {
                println!("Set chunk overlay: {value}");
                value
            }
            None => {
                let value = chunk_size / 20;
                set_chunk_overlay(value)?
            }
        };

        Ok((embedding_model, chunk_size, chunk_overlap))
    }
}

pub(super) fn select_embedding_model(models: &[Model]) -> Result<String> {
    let models: Vec<_> = models
        .iter()
        .map(|v| SelectOption::new(v.id(), v.description()))
        .collect();
    let result = Select::new("Select embedding model:", models).prompt()?;
    Ok(result.value)
}

#[derive(Debug)]
pub(super) struct SelectOption {
    pub value: String,
    pub description: String,
}

impl SelectOption {
    pub fn new(value: String, description: String) -> Self {
        Self { value, description }
    }
}

impl std::fmt::Display for SelectOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.value, self.description)
    }
}

pub(super) fn set_chunk_size(model: &Model) -> Result<usize> {
    let default_value = model.default_chunk_size().to_string();
    let help_message = model
        .max_tokens_per_chunk()
        .map(|v| format!("The model's max_tokens is {v}"));

    let mut text = Text::new("Set chunk size:")
        .with_default(&default_value)
        .with_validator(move |text: &str| {
            let out = match text.parse::<usize>() {
                Ok(_) => Validation::Valid,
                Err(_) => Validation::Invalid("Must be a integer".into()),
            };
            Ok(out)
        });
    if let Some(help_message) = &help_message {
        text = text.with_help_message(help_message);
    }
    let value = text.prompt()?;
    value.parse().map_err(|_| anyhow!("Invalid chunk_size"))
}

pub(super) fn set_chunk_overlay(default_value: usize) -> Result<usize> {
    let value = Text::new("Set chunk overlay:")
        .with_default(&default_value.to_string())
        .with_validator(move |text: &str| {
            let out = match text.parse::<usize>() {
                Ok(_) => Validation::Valid,
                Err(_) => Validation::Invalid("Must be a integer".into()),
            };
            Ok(out)
        })
        .prompt()?;
    value.parse().map_err(|_| anyhow!("Invalid chunk_overlay"))
}

/// Files, directories and URLs, which Tab completes. `None` when the user changes their mind.
pub fn ask_documents(title: &str, is_required: bool) -> Result<Option<Vec<String>>> {
    let mut text = Text::new(title)
        .with_autocomplete(DocumentCompleter)
        .with_help_message(
            "tab to complete, ; between several: dir/;dir/**/*.{md,mdx};loader:resource;url;website/**",
        );
    if is_required {
        text = text.with_validator(required!("This field is required"));
    }
    let Some(text) = text.prompt_skippable()? else {
        return Ok(None);
    };
    let paths = text
        .split(';')
        .filter_map(|v| {
            let v = v.trim().to_string();
            if v.is_empty() { None } else { Some(v) }
        })
        .collect();
    Ok(Some(paths))
}

/// Completes the last of the paths.
#[derive(Clone)]
struct DocumentCompleter;

impl Autocomplete for DocumentCompleter {
    /// Whole answers: pressing enter on one takes it as it is.
    fn get_suggestions(&mut self, input: &str) -> Result<Vec<String>, CustomUserError> {
        let start = input.rfind(';').map_or(0, |v| v + 1);
        let (before, typed) = input.split_at(start);
        let typed = typed.trim_start();
        // Not before something is typed, or the list would hide the help.
        if typed.is_empty() {
            return Ok(vec![]);
        }
        let found = complete_path(typed).into_iter();
        Ok(found.map(|v| format!("{before}{}", v.path)).collect())
    }

    fn get_completion(
        &mut self,
        input: &str,
        highlighted: Option<String>,
    ) -> Result<Replacement, CustomUserError> {
        if highlighted.is_some() {
            return Ok(highlighted);
        }
        let common = common_start(&self.get_suggestions(input)?);
        Ok(common.filter(|v| v.len() >= input.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::DocumentCompleter;

    use inquire::Autocomplete;

    #[test]
    fn the_last_document_is_completed() {
        // Tests run at the root of the crate.
        let complete = |input: &str| DocumentCompleter.get_completion(input, None).unwrap();
        assert_eq!(complete("Cargo.to").as_deref(), Some("Cargo.toml"));
        assert_eq!(
            complete("Cargo.toml;sr").as_deref(),
            Some("Cargo.toml;src/")
        );
        assert_eq!(complete("Carg").as_deref(), Some("Cargo."));
        assert_eq!(complete("https://host/sr"), None);
        assert_eq!(complete("nothing-like-it"), None);
    }
}
