//! `--sync-models`: asks the providers for their models, lets the user choose the active
//! ones, and writes them in `clients.yaml`.
use crate::client::{
    check_clients, endpoint_names, list_available_models, providers_with_key, sync_models,
};
use crate::config::clients::ClientsFile;
use crate::config::clients_edit::{Change, edit_clients, model_options};
use crate::config::file::load_settings;
use crate::config::providers::{ModelData, ProviderEntry};
use crate::config::{ensure_parent_exists, paths};
use crate::utils::icons::{FAILED, OK, WARNING};
use crate::utils::{
    IS_STDOUT_TERMINAL, abortable_run_with_spinner, create_abort_signal, dimmed_text, warning_text,
};

use anyhow::{Context, Result, bail};
use inquire::{Confirm, MultiSelect, Select, Text};

use std::fmt::{Display, Formatter};
use std::fs;

const PAGE_SIZE: usize = 15;

/// A client whose models can be asked for.
pub struct Candidate {
    pub entry: ProviderEntry,
    /// In `clients.yaml`.
    pub is_listed: bool,
}

impl Display for Candidate {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let name = self.entry.name();
        match self.is_listed {
            true => write!(f, "{name}"),
            false => write!(f, "{name} (new: its key is in your environment)"),
        }
    }
}

struct ModelItem {
    name: String,
    /// Such as `embedding`, or what is worth knowing.
    note: String,
}

impl ModelItem {
    fn new(model: &ModelData) -> Self {
        let limit = model
            .max_input_tokens
            .map(|v| format!("{}k tokens", v / 1000));
        let kind = (model.model_type != "chat").then(|| model.model_type.clone());
        let notes: Vec<_> = kind.into_iter().chain(limit).collect();
        Self {
            name: model.name.clone(),
            note: notes.join(", "),
        }
    }
}

impl Display for ModelItem {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self.note.is_empty() {
            true => write!(f, "{}", self.name),
            false => write!(f, "{} ({})", self.name, self.note),
        }
    }
}

pub async fn choose_models() -> Result<()> {
    if !*IS_STDOUT_TERMINAL {
        bail!("Choosing models needs a terminal");
    }
    let (settings, _) = load_settings(false)?;
    check_clients(&settings.providers.read())?;
    let listed = settings.providers.read().clients.clone();
    let names: Vec<_> = listed.iter().map(|v| v.name().to_string()).collect();
    let found = providers_with_key().into_iter();
    let found = found.filter(|v| !names.contains(v));
    let listed = listed.into_iter().map(|entry| Candidate {
        entry,
        is_listed: true,
    });
    let candidates = listed.chain(found.map(|v| Candidate {
        entry: ProviderEntry::named(&v),
        is_listed: false,
    }));
    let candidates: Vec<_> = candidates.collect();
    if candidates.is_empty() {
        bail!(
            "No provider found. Set a key in your environment, such as `MISTRAL_API_KEY`, or add \
             a client to '{}'",
            paths::clients_file().display()
        );
    }
    let default: Vec<_> = (0..names.len()).collect();
    let chosen = MultiSelect::new(
        "Which providers may PenPen ask for their models?",
        candidates,
    )
    .with_default(&default)
    .with_page_size(PAGE_SIZE)
    .prompt_skippable()?;
    match chosen {
        Some(chosen) if !chosen.is_empty() => activate_models(chosen).await.map(|_| ()),
        _ => {
            println!("Nothing was asked.");
            Ok(())
        }
    }
}

/// Asks these clients for their models, then the user for the active ones. Returns whether
/// `clients.yaml` was changed.
pub async fn activate_models(mut candidates: Vec<Candidate>) -> Result<bool> {
    for candidate in candidates.iter_mut().filter(|v| !v.is_listed) {
        choose_endpoint(&mut candidate.entry)?;
    }
    let entries: Vec<_> = candidates.iter().map(|v| v.entry.clone()).collect();
    let (settings, _) = load_settings(false)?;
    let user_agent = settings.providers.read().user_agent.clone();
    let sync = sync_models(&entries, user_agent.as_deref());
    let results = abortable_run_with_spinner(sync, "Listing models", create_abort_signal()).await?;

    let path = paths::clients_file();
    let content = match path.exists() {
        true => fs::read_to_string(&path)?,
        false => String::new(),
    };
    let mut changes = vec![];
    for (candidate, (name, result)) in candidates.iter().zip(results) {
        let models = match result {
            Ok(models) => {
                println!("{OK} {name}: {} models", models.len());
                list_available_models(&candidate.entry, &models)
            }
            Err(err) => {
                println!("{FAILED} {name}: {err:#}");
                if candidate.is_listed {
                    continue;
                }
                ask_model_names(&name)?
            }
        };
        let Some(selected) = select_models(&candidate.entry, &models)? else {
            continue;
        };
        changes.extend(changes_of(candidate, &selected));
    }
    let changes = confirm_losses(&content, changes)?;
    if changes.is_empty() {
        println!("'{}' is unchanged.", path.display());
        return Ok(false);
    }
    save(&content, &changes)
}

fn choose_endpoint(entry: &mut ProviderEntry) -> Result<()> {
    let names = endpoint_names(entry);
    if names.len() < 2 || entry.settings.contains_key("api_base") {
        return Ok(());
    }
    let question = format!("Which endpoint of {}?", entry.name());
    let name = Select::new(&question, names.clone())
        .with_help_message("The address PenPen contacts. Where the provider works is in its terms")
        .prompt()?;
    if name != names[0] {
        entry.settings.insert("endpoint".into(), name.into());
    }
    Ok(())
}

/// For a server that does not list its models.
fn ask_model_names(client: &str) -> Result<Vec<ModelData>> {
    let names = Text::new(&format!("Models of {client}:"))
        .with_help_message("Separated by commas, e.g. llama3.3,qwen2.5")
        .prompt()?;
    let names = names.split(',').map(|v| v.trim()).filter(|v| !v.is_empty());
    Ok(names.map(ModelData::new).collect())
}

/// The names of the active models, or `None` to leave the client as it is.
fn select_models(entry: &ProviderEntry, models: &[ModelData]) -> Result<Option<Vec<String>>> {
    let is_active = |name: &str| entry.models.iter().any(|v| v.name == name);
    let unlisted = entry.models.iter();
    let unlisted = unlisted.filter(|v| !models.iter().any(|model| model.name == v.name));
    let unlisted = unlisted.map(|v| ModelItem {
        name: v.name.clone(),
        note: "not in the list of the API".into(),
    });
    let (active, others): (Vec<_>, Vec<_>) = models.iter().partition(|v| is_active(&v.name));
    let active: Vec<_> = active
        .into_iter()
        .map(ModelItem::new)
        .chain(unlisted)
        .collect();
    let default: Vec<_> = (0..active.len()).collect();
    let items = active
        .into_iter()
        .chain(others.into_iter().map(ModelItem::new));
    let selected = MultiSelect::new(
        &format!("Active models of {}:", entry.name()),
        items.collect(),
    )
    .with_default(&default)
    .with_page_size(PAGE_SIZE)
    .with_help_message("space to choose, type to filter, enter to accept, esc to skip")
    .with_formatter(&|items| format!("{} active", items.len()))
    .prompt_skippable()?;
    Ok(selected.map(|v| v.into_iter().map(|v| v.name).collect()))
}

fn changes_of(candidate: &Candidate, selected: &[String]) -> Vec<Change> {
    let entry = &candidate.entry;
    let client = entry.name().to_string();
    let was_active = |name: &String| entry.models.iter().any(|v| v.name == *name);
    let added = selected.iter().filter(|v| !was_active(v));
    let added = added.map(|model| Change::AddModel {
        client: client.clone(),
        model: model.clone(),
    });
    let removed = entry.models.iter().filter(|v| !selected.contains(&v.name));
    let removed = removed.map(|model| Change::RemoveModel {
        client: client.clone(),
        model: model.name.clone(),
    });
    let mut changes: Vec<_> = added.chain(removed).collect();
    if !candidate.is_listed && !changes.is_empty() {
        let mut settings = vec![];
        if entry.kind != client {
            settings.push(("type".to_string(), entry.kind.clone()));
        }
        let others = entry.settings.iter();
        settings.extend(others.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))));
        changes.insert(0, Change::AddClient(client, settings));
    }
    changes
}

/// A model can have settings written by hand, which would go with it. Keeps it unless the
/// user agrees.
fn confirm_losses(content: &str, changes: Vec<Change>) -> Result<Vec<Change>> {
    let options_of = |change: &Change| match change {
        Change::RemoveModel { client, model } => model_options(content, client, model),
        _ => None,
    };
    let lost: Vec<_> = changes.iter().filter_map(options_of).collect();
    if lost.is_empty() {
        return Ok(changes);
    }
    let count = lost.len();
    println!(
        "{}",
        warning_text(&format!(
            "{WARNING} {count} of the models you turned off have your own settings. They would be deleted:"
        ))
    );
    println!("{}\n", dimmed_text(&lost.join("\n")));
    let is_agreed = Confirm::new("Delete them?")
        .with_default(false)
        .with_help_message("No keeps these models active, and applies your other changes")
        .prompt()?;
    if is_agreed {
        return Ok(changes);
    }
    let kept = changes.into_iter().filter(|v| options_of(v).is_none());
    Ok(kept.collect())
}

fn save(content: &str, changes: &[Change]) -> Result<bool> {
    let path = paths::clients_file();
    println!("Changes to '{}':", path.display());
    for change in changes {
        match change {
            Change::AddClient(client, _) => println!("  + {client}"),
            Change::AddModel { client, model } => println!("  + {client}:{model}"),
            Change::RemoveModel { client, model } => println!("  - {client}:{model}"),
        }
    }
    let edited = edit_clients(content, changes).with_context(|| {
        format!(
            "'{}' was not changed. Please make these changes yourself",
            path.display()
        )
    })?;
    ClientsFile::parse(&edited)?;
    if !Confirm::new("Save them?").with_default(true).prompt()? {
        return Ok(false);
    }
    ensure_parent_exists(&path)?;
    fs::write(&path, edited).with_context(|| format!("Failed to write '{}'", path.display()))?;
    println!("{OK} Saved.");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{Candidate, changes_of};
    use crate::config::clients_edit::edit_clients;
    use crate::config::providers::ProviderEntry;

    use serde_json::json;

    fn edited(content: &str, entry: serde_json::Value, is_listed: bool, models: &[&str]) -> String {
        let entry: ProviderEntry = serde_json::from_value(entry).unwrap();
        let candidate = Candidate { entry, is_listed };
        let models: Vec<_> = models.iter().map(|v| v.to_string()).collect();
        edit_clients(content, &changes_of(&candidate, &models)).unwrap()
    }

    #[test]
    fn choices_become_changes_of_the_file() {
        let new = json!({
            "type": "openai-compatible", "name": "local", "api_base": "http://localhost:1/v1",
        });
        let created = edited("", new, false, &["a"]);
        assert_eq!(
            created,
            "llm:\n  local:\n    type: openai-compatible\n    api_base: http://localhost:1/v1\n    \
             models:\n      a:\n"
        );
        let listed =
            json!({"type": "openai-compatible", "name": "local", "models": [{"name": "a"}]});
        let changed = edited(&created, listed.clone(), true, &["b"]);
        assert!(changed.ends_with("    models:\n      b:\n"), "{changed}");
        assert_eq!(edited(&created, listed, true, &["a"]), created);
        // A new client without models would be of no use.
        assert_eq!(edited("", json!({"type": "mistral"}), false, &[]), "");
    }
}
