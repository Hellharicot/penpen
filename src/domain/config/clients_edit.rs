//! Changes to `clients.toml` that keep its comments and layout: adding clients, and adding and
//! removing active models. The settings of a model stay when it is removed from the active
//! ones, for when it is back.
use anyhow::{Context, Result, bail};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, value};

const MODELS: &str = "models";
const ITEM_INDENT: &str = "\n  ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// With its settings, such as `endpoint`. Nothing if the client is there.
    AddClient(String, Vec<(String, String)>),
    AddModel {
        client: String,
        model: String,
    },
    RemoveModel {
        client: String,
        model: String,
    },
}

pub fn edit_clients(content: &str, changes: &[Change]) -> Result<String> {
    let mut document: DocumentMut = content.parse().context("Invalid TOML")?;
    for change in changes {
        match change {
            Change::AddClient(client, settings) => add_client(&mut document, client, settings),
            Change::AddModel { client, model } => {
                if !document.contains_key(client) {
                    add_client(&mut document, client, &[]);
                }
                add_model(models_of(&mut document, client)?, model);
            }
            Change::RemoveModel { client, model } => {
                if document.contains_key(client) {
                    remove_model(models_of(&mut document, client)?, model);
                }
            }
        }
    }
    Ok(document.to_string())
}

fn add_client(document: &mut DocumentMut, name: &str, settings: &[(String, String)]) {
    if document.contains_key(name) {
        return;
    }
    let mut client = Table::new();
    if !document.is_empty() {
        client.decor_mut().set_prefix("\n");
    }
    for (key, setting) in settings {
        client.insert(key, value(setting));
    }
    document.insert(name, Item::Table(client));
}

fn models_of<'a>(document: &'a mut DocumentMut, client: &str) -> Result<&'a mut Array> {
    let item = document.get_mut(client).and_then(Item::as_table_like_mut);
    let Some(item) = item else {
        bail!("`{client}` is not a client");
    };
    let models: &mut dyn TableLike = item;
    let models = models.entry(MODELS).or_insert_with(|| value(Array::new()));
    let models = models.as_array_mut();
    models.with_context(|| format!("`{MODELS}` of `{client}` is not a list"))
}

fn position(models: &Array, name: &str) -> Option<usize> {
    models.iter().position(|v| v.as_str() == Some(name))
}

/// One model per line, unless the list is on one line and has only one.
fn add_model(models: &mut Array, name: &str) {
    if position(models, name).is_some() {
        return;
    }
    if models.is_empty()
        && models
            .trailing()
            .as_str()
            .unwrap_or_default()
            .trim()
            .is_empty()
    {
        models.push(name);
        return;
    }
    let is_one_line = !models.to_string().contains('\n');
    if is_one_line {
        for model in models.iter_mut() {
            model.decor_mut().set_prefix(ITEM_INDENT);
            model.decor_mut().set_suffix("");
        }
        models.set_trailing("");
    }
    // What follows the last one, such as its comment, stays before the new one.
    let mut before = String::new();
    if let Some(last) = models.len().checked_sub(1).and_then(|v| models.get_mut(v)) {
        let suffix = last.decor().suffix().and_then(|v| v.as_str());
        before.push_str(suffix.unwrap_or_default().trim_end());
        last.decor_mut().set_suffix("");
    }
    before.push_str(models.trailing().as_str().unwrap_or_default().trim_end());
    models.push(name);
    if let Some(added) = models.len().checked_sub(1).and_then(|v| models.get_mut(v)) {
        added.decor_mut().set_prefix(before + ITEM_INDENT);
    }
    models.set_trailing("\n");
    models.set_trailing_comma(true);
}

/// With the comments about it: those above, and the one on its line.
fn remove_model(models: &mut Array, name: &str) {
    let Some(index) = position(models, name) else {
        return;
    };
    let removed = models.remove(index);
    // What follows a comma belongs to the model before it, up to the end of the line.
    let prefix = removed.decor().prefix().and_then(|v| v.as_str());
    let kept = prefix.and_then(|v| v.split_once('\n')).map_or("", |v| v.0);
    let after = match models.get(index) {
        Some(next) => next.decor().prefix().and_then(|v| v.as_str()),
        None => models.trailing().as_str(),
    };
    let after = after.unwrap_or_default();
    let after = match after.find('\n') {
        Some(end) => format!("{kept}{}", &after[end..]),
        None if index == 0 => after.trim_start().to_string(),
        None => after.to_string(),
    };
    let is_empty = models.is_empty();
    match models.get_mut(index) {
        Some(next) => next.decor_mut().set_prefix(after),
        None if is_empty && !after.contains('#') => {
            models.set_trailing("");
            models.set_trailing_comma(false);
        }
        None => models.set_trailing(after),
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, edit_clients};

    const CLIENTS: &str = r#"# My clients
[mistral]
endpoint = "eu" # Paris
models = [
  # The one for everything
  "small", # cheap
  "large", # dear
  # About the next one
  "large:x",
]

[mistral.small] # Mine
reasoning = "none"

# Only for tests
[gemini]
models = ["pro"]

[other]
"#;

    fn add(client: &str, model: &str) -> Change {
        Change::AddModel {
            client: client.into(),
            model: model.into(),
        }
    }

    fn remove(client: &str, model: &str) -> Change {
        Change::RemoveModel {
            client: client.into(),
            model: model.into(),
        }
    }

    #[test]
    fn models_are_added_and_removed_around_the_rest() {
        let changes = [
            add("mistral", "new"),
            add("mistral", "@odd/name:free"),
            add("mistral", "large"),
            add("gemini", "flash-3.6"),
            add("other", "one"),
            remove("mistral", "small"),
            remove("mistral", "unknown"),
            remove("unknown", "unknown"),
        ];
        let expected = r#"# My clients
[mistral]
endpoint = "eu" # Paris
models = [
  "large", # dear
  # About the next one
  "large:x",
  "new",
  "@odd/name:free",
]

[mistral.small] # Mine
reasoning = "none"

# Only for tests
[gemini]
models = [
  "pro",
  "flash-3.6",
]

[other]
models = ["one"]
"#;
        assert_eq!(edit_clients(CLIENTS, &changes).unwrap(), expected);
        assert_eq!(edit_clients(CLIENTS, &[]).unwrap(), CLIENTS);
    }

    #[test]
    fn comments_follow_their_model() {
        let edit = |models: &str, change: Change| {
            let edited = edit_clients(&format!("[a]\nmodels = {models}\n"), &[change]).unwrap();
            edited["[a]\nmodels = ".len()..].trim_end().to_string()
        };
        let list = "[\n  \"b\", # B\n  \"c\", # C\n  \"d\" # D\n]";
        assert_eq!(
            edit(list, remove("a", "b")),
            "[\n  \"c\", # C\n  \"d\" # D\n]"
        );
        assert_eq!(
            edit(list, remove("a", "c")),
            "[\n  \"b\", # B\n  \"d\" # D\n]"
        );
        let added = "[\n  \"b\", # B\n  \"c\", # C\n  \"d\", # D\n  \"e\",\n]";
        assert_eq!(edit(list, add("a", "e")), added);
        assert_eq!(
            edit(added, remove("a", "e")),
            added.replace("\n  \"e\",", "")
        );
        assert_eq!(edit("[\"b\", \"c\"]", remove("a", "b")), "[\"c\"]");
        assert_eq!(edit("[\"b\", \"c\"]", remove("a", "c")), "[\"b\"]");
        assert_eq!(edit("[\n  \"b\",\n]", remove("a", "b")), "[]");
        assert_eq!(edit("[]", add("a", "b")), "[\"b\"]");
    }

    #[test]
    fn clients_are_added_with_their_settings() {
        let changes = [
            Change::AddClient("mistral".into(), vec![("endpoint".into(), "eu".into())]),
            add("mistral", "a"),
            Change::AddClient("gemini".into(), vec![]),
            add("gemini", "b:c"),
            add("gemini", "d"),
        ];
        let created = "[mistral]\nendpoint = \"eu\"\nmodels = [\"a\"]\n\n[gemini]\nmodels = [\n  \
                       \"b:c\",\n  \"d\",\n]\n";
        assert_eq!(edit_clients("", &changes).unwrap(), created);
        // Those that are there stay as they are.
        assert_eq!(edit_clients(created, &changes).unwrap(), created);
    }

    #[test]
    fn a_client_with_only_the_settings_of_a_model_gets_its_list() {
        let edited = edit_clients("[a.m]\nno_stream = true\n", &[add("a", "m")]).unwrap();
        let clients: toml_edit::DocumentMut = edited.parse().unwrap();
        assert_eq!(clients["a"]["models"][0].as_str(), Some("m"), "{edited}");
        assert_eq!(
            clients["a"]["m"]["no_stream"].as_bool(),
            Some(true),
            "{edited}"
        );
        for clients in ["a = 1\n", "[a]\nmodels = 1\n"] {
            assert!(edit_clients(clients, &[add("a", "m")]).is_err());
        }
    }
}
