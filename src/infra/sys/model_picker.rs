//! `--sync-models`: asks the providers for their models, lets the user choose the active
//! ones, and writes them in `clients.yaml`.
use super::spinner::abortable_run_with_spinner;
use crate::base::icons::PRIVACY;
use crate::base::{IS_STDOUT_TERMINAL, create_abort_signal, ensure_parent_exists};
use crate::domain::config::clients_edit::{Change, edit_clients, model_options};
use crate::domain::config::providers::{ModelData, ProviderEntry};
use crate::domain::config::settings::Settings;
use crate::domain::ui_port::{self as ui, say, show};
use crate::infra::client::{
    check_clients, endpoint_names, list_available_models, privacy_note, providers_with_key,
    sync_models, sync_models_report,
};
use crate::infra::storage::clients::ClientsFile;
use crate::infra::storage::file::load_settings;
use crate::infra::storage::paths;

use anyhow::{Context, Result, bail};

use std::fmt::{Display, Formatter};
use std::fs;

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
    /// What is worth knowing.
    note: String,
}

impl ModelItem {
    fn new(model: &ModelData) -> Self {
        let limit = model
            .max_input_tokens
            .map(|v| format!("{}k tokens", v / 1000));
        Self {
            name: model.name.clone(),
            note: limit.unwrap_or_default(),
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
    let (settings, _) = load_settings()?;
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
    let labels: Vec<String> = candidates.iter().map(|v| v.to_string()).collect();
    let title = "Which providers may PenPen ask for their models?";
    let chosen = ui::choose_many_from(title, &labels, &default, "");
    let mut candidates: Vec<Option<Candidate>> = candidates.into_iter().map(Some).collect();
    let chosen: Vec<Candidate> = chosen
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| candidates[i].take())
        .collect();
    if chosen.is_empty() {
        show!("Nothing was asked.");
        return Ok(());
    }
    activate_models(chosen).await.map(|_| ())
}

/// Asks these clients for their models, then the user for the active ones. Returns whether
/// `clients.yaml` was changed.
pub async fn activate_models(mut candidates: Vec<Candidate>) -> Result<bool> {
    for candidate in candidates.iter_mut().filter(|v| !v.is_listed) {
        if let Some(note) = privacy_note(&candidate.entry.kind) {
            show!("{PRIVACY} {note} More in the README, under Privacy.\n");
        }
        choose_endpoint(&mut candidate.entry)?;
    }
    let entries: Vec<_> = candidates.iter().map(|v| v.entry.clone()).collect();
    let (settings, _) = load_settings()?;
    let user_agent = settings.providers.read().user_agent.clone();
    let sync = sync_models(&entries, user_agent.as_deref());
    let results = abortable_run_with_spinner(sync, "Listing models", create_abort_signal()).await?;
    choose_and_save(candidates, results)
}

/// Lets the user choose the active models of these clients, given what their APIs listed,
/// and writes the changes in `clients.yaml`. Returns whether it was changed.
fn choose_and_save(
    candidates: Vec<Candidate>,
    results: Vec<(String, Result<Vec<ModelData>>)>,
) -> Result<bool> {
    let path = paths::clients_file();
    let content = match path.exists() {
        true => fs::read_to_string(&path)?,
        false => String::new(),
    };
    let mut changes = vec![];
    for (candidate, (name, result)) in candidates.iter().zip(results) {
        let models = match result {
            Ok(models) => {
                say!(Done, "{name}: {} models", models.len());
                list_available_models(&candidate.entry, &models)
            }
            Err(err) => {
                say!(Failed, "{name}: {err:#}");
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
        show!("'{}' is unchanged.", path.display());
        return Ok(false);
    }
    save(&content, &changes)
}

/// `models.sync_on_startup`: asks the clients of `clients.yaml` for their models and keeps
/// them in the cache. When some changed, says so in a floating window and offers the same
/// choice as `--sync-models`; when none did, only the log says they are up to date. Only the
/// listed clients are asked: those are the providers the user configured, and their models
/// request carries no conversation — see docs/privacy.md.
pub async fn sync_on_startup(settings: &Settings) -> Result<()> {
    let (entries, user_agent) = {
        let providers = settings.providers.read();
        (providers.clients.clone(), providers.user_agent.clone())
    };
    if entries.is_empty() {
        return Ok(());
    }
    let (results, changes) = sync_models_report(&entries, user_agent.as_deref()).await?;
    if changes.is_empty() {
        log::info!("The models of {} client(s) are up to date", entries.len());
        return Ok(());
    }
    let added: usize = changes.iter().map(|v| v.added.len()).sum();
    let removed: usize = changes.iter().map(|v| v.removed.len()).sum();
    log::info!("Model sync: {added} new, {removed} gone");
    let mut lines = vec![];
    for change in &changes {
        for model in &change.added {
            lines.push(format!("+ {}: {model}", change.client));
        }
        for model in &change.removed {
            lines.push(format!("- {}: {model}", change.client));
        }
    }
    let title = format!("Models changed: {added} new, {removed} gone");
    ui::show_window(&title, &lines);
    if ui::confirm("Update clients?", true) != Some(true) {
        return Ok(());
    }
    let candidates = entries
        .iter()
        .map(|entry| Candidate {
            entry: entry.clone(),
            is_listed: true,
        })
        .collect();
    choose_and_save(candidates, results)?;
    Ok(())
}

fn choose_endpoint(entry: &mut ProviderEntry) -> Result<()> {
    let names = endpoint_names(entry);
    if names.len() < 2 || entry.settings.contains_key("api_base") {
        return Ok(());
    }
    let question = format!("Which endpoint of {}?", entry.name());
    say!(
        Dim,
        "The address PenPen contacts. Where the provider works is in its terms"
    );
    let options: Vec<String> = names.iter().map(|v| v.to_string()).collect();
    let Some(index) = ui::choose(&question, &options) else {
        return Ok(());
    };
    if index != 0 {
        entry
            .settings
            .insert("endpoint".into(), names[index].into());
    }
    Ok(())
}

/// For a server that does not list its models.
fn ask_model_names(client: &str) -> Result<Vec<ModelData>> {
    say!(Dim, "Separated by commas, e.g. llama3.3,qwen2.5");
    let names = ui::edit_text(&format!("Models of {client}:"), "").unwrap_or_default();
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
    let items: Vec<ModelItem> = items.collect();
    let labels: Vec<String> = items.iter().map(|v| v.to_string()).collect();
    let title = format!("Active models of {}:", entry.name());
    let help = "space to choose, type to filter, enter to accept, esc to skip";
    let selected = ui::choose_many_from(&title, &labels, &default, help);
    let names = selected.map(|v| v.into_iter().map(|i| items[i].name.clone()).collect());
    Ok(names)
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
    say!(
        Warning,
        "{count} of the models you turned off have your own settings. They would be deleted:"
    );
    say!(Dim, "{}\n", lost.join("\n"));
    say!(
        Dim,
        "No keeps these models active, and applies your other changes"
    );
    if ui::confirm("Delete them?", false) == Some(true) {
        return Ok(changes);
    }
    let kept = changes.into_iter().filter(|v| options_of(v).is_none());
    Ok(kept.collect())
}

fn save(content: &str, changes: &[Change]) -> Result<bool> {
    let path = paths::clients_file();
    show!("Changes to '{}':", path.display());
    for change in changes {
        match change {
            Change::AddClient(client, _) => show!("  + {client}"),
            Change::AddModel { client, model } => show!("  + {client}:{model}"),
            Change::RemoveModel { client, model } => show!("  - {client}:{model}"),
        }
    }
    let edited = edit_clients(content, changes).with_context(|| {
        format!(
            "'{}' was not changed. Please make these changes yourself",
            path.display()
        )
    })?;
    ClientsFile::parse(&edited)?;
    if ui::confirm("Save them?", true) != Some(true) {
        return Ok(false);
    }
    ensure_parent_exists(&path)?;
    fs::write(&path, edited).with_context(|| format!("Failed to write '{}'", path.display()))?;
    say!(Done, "Saved.");
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::{Candidate, changes_of};
    use crate::domain::config::clients_edit::edit_clients;
    use crate::domain::config::providers::ProviderEntry;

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
            "type": "openai", "name": "local", "api_base": "http://localhost:1/v1",
        });
        let created = edited("", new, false, &["a"]);
        assert_eq!(
            created,
            "llm:\n  local:\n    type: openai\n    api_base: http://localhost:1/v1\n    \
             models:\n      a:\n"
        );
        let listed = json!({"type": "openai", "name": "local", "models": [{"name": "a"}]});
        let changed = edited(&created, listed.clone(), true, &["b"]);
        assert!(changed.ends_with("    models:\n      b:\n"), "{changed}");
        assert_eq!(edited(&created, listed, true, &["a"]), created);
        // A new client without models would be of no use.
        assert_eq!(edited("", json!({"type": "mistral"}), false, &[]), "");
    }
}
