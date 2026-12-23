//! Changes to `clients.yaml` that keep its comments and layout: adding and removing
//! clients and models. The result is read again and compared with what was meant, so a
//! layout this does not understand is refused instead of damaged.
use anyhow::{Context, Result, bail};
use serde_yaml_ng::{Mapping, Value};

use std::fmt::Write;

const LLM: &str = "llm";
const MODELS: &str = "models";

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
    let mut document = Document::new(content);
    let mut expected = parse(content)?;
    for change in changes {
        document.apply(change)?;
        apply(&mut expected, change);
    }
    let edited = document.text();
    if parse(&edited).ok() != Some(expected) {
        bail!("Its layout is not one that PenPen can change");
    }
    Ok(edited)
}

/// The lines about a model, when there is more than its name.
pub fn model_options(content: &str, client: &str, model: &str) -> Option<String> {
    let document = Document::new(content);
    let line = document.find(&[LLM, client, MODELS, model])?;
    let value = document.value(line);
    let end = document.end(line);
    if value.is_empty() && end == line + 1 {
        return None;
    }
    let indent = indent(&document.lines[line]);
    let lines = document.lines[line..end].iter();
    let lines = lines.map(|v| v.get(indent..).unwrap_or_default().to_string());
    Some(lines.collect::<Vec<_>>().join("\n"))
}

// ---- What is meant ----------------------------------------------------------------

/// With empty values alike, as `models:` and `models: {}` mean the same.
fn parse(content: &str) -> Result<Value> {
    let value: Value = serde_yaml_ng::from_str(content).context("Invalid YAML")?;
    Ok(normalize(value))
}

fn normalize(value: Value) -> Value {
    match value {
        Value::Mapping(fields) if fields.is_empty() => Value::Null,
        Value::Mapping(fields) => {
            let fields = fields.into_iter().map(|(k, v)| (k, normalize(v)));
            Value::Mapping(fields.collect())
        }
        value => value,
    }
}

fn apply(config: &mut Value, change: &Change) {
    match change {
        Change::AddClient(client, settings) => {
            let clients = child(child_map(config), LLM);
            let clients = child_map(clients);
            if !clients.contains_key(client.as_str()) {
                let settings = settings
                    .iter()
                    .map(|(k, v)| (k.clone().into(), v.clone().into()));
                let settings = Value::Mapping(settings.collect());
                clients.insert(client.clone().into(), normalize(settings));
            }
        }
        Change::AddModel { client, model } => {
            child_map(models_of(config, client))
                .entry(model.clone().into())
                .or_insert(Value::Null);
        }
        Change::RemoveModel { client, model } => {
            let models = models_of(config, client);
            child_map(models).shift_remove(model.as_str());
            *models = normalize(std::mem::take(models));
        }
    }
}

fn models_of<'a>(config: &'a mut Value, client: &str) -> &'a mut Value {
    let clients = child(child_map(config), LLM);
    let client = child(child_map(clients), client);
    child(child_map(client), MODELS)
}

fn child<'a>(fields: &'a mut Mapping, key: &str) -> &'a mut Value {
    fields.entry(key.into()).or_insert(Value::Null)
}

fn child_map(value: &mut Value) -> &mut Mapping {
    if !value.is_mapping() {
        *value = Mapping::new().into();
    }
    value.as_mapping_mut().expect("just set")
}

// ---- The lines --------------------------------------------------------------------

struct Document {
    lines: Vec<String>,
}

impl Document {
    fn new(content: &str) -> Self {
        let lines = content.lines().map(|v| v.to_string()).collect();
        Self { lines }
    }

    fn text(&self) -> String {
        self.lines.iter().fold(String::new(), |mut text, line| {
            let _ = writeln!(text, "{line}");
            text
        })
    }

    fn apply(&mut self, change: &Change) -> Result<()> {
        match change {
            Change::AddClient(client, settings) => {
                if self.find(&[LLM, client]).is_some() {
                    return Ok(());
                }
                let llm = self.find_or_add(None, LLM);
                let client = self.find_or_add(Some(llm), client);
                for (key, value) in settings {
                    let line = self.find_or_add(Some(client), key);
                    let value = serde_yaml_ng::to_string(value)?;
                    self.lines[line] = format!("{} {}", self.lines[line], value.trim_end());
                }
            }
            Change::AddModel { client, model } => {
                let mut parent = None;
                for key in [LLM, client, MODELS, model] {
                    parent = Some(self.find_or_add(parent, key));
                }
            }
            Change::RemoveModel { client, model } => {
                if let Some(line) = self.find(&[LLM, client, MODELS, model]) {
                    self.lines.drain(line..self.end(line));
                }
            }
        }
        Ok(())
    }

    fn find(&self, path: &[&str]) -> Option<usize> {
        let mut parent = None;
        for key in path {
            parent = Some(self.find_child(parent, key)?);
        }
        parent
    }

    fn find_child(&self, parent: Option<usize>, key: &str) -> Option<usize> {
        let mut children = self.children(parent).into_iter();
        children.find(|v| split_key(&self.lines[*v]).is_some_and(|(k, _)| k == key))
    }

    /// The lines of the keys right under `parent`.
    fn children(&self, parent: Option<usize>) -> Vec<usize> {
        let (start, end) = match parent {
            Some(parent) => (parent + 1, self.end(parent)),
            None => (0, self.lines.len()),
        };
        let lines = (start..end).filter(|v| is_content(&self.lines[*v]));
        let mut lines = lines.peekable();
        let Some(level) = lines.peek().map(|v| indent(&self.lines[*v])) else {
            return vec![];
        };
        lines.filter(|v| indent(&self.lines[*v]) == level).collect()
    }

    /// The line after the last one of a key: of its value, or a comment inside it.
    fn end(&self, key: usize) -> usize {
        let level = indent(&self.lines[key]);
        let mut end = key + 1;
        for (i, line) in self.lines.iter().enumerate().skip(key + 1) {
            if line.trim().is_empty() {
                continue;
            }
            if indent(line) <= level && is_content(line) {
                break;
            }
            if indent(line) <= level {
                continue;
            }
            end = i + 1;
        }
        end
    }

    fn value(&self, line: usize) -> &str {
        let value = split_key(&self.lines[line]).map_or("", |(_, value)| value);
        match value.starts_with('#') {
            true => "",
            false => value,
        }
    }

    fn find_or_add(&mut self, parent: Option<usize>, key: &str) -> usize {
        if let Some(line) = self.find_child(parent, key) {
            return line;
        }
        let siblings = self.children(parent);
        let level = match (siblings.first(), parent) {
            (Some(sibling), _) => indent(&self.lines[*sibling]),
            (None, Some(parent)) => indent(&self.lines[parent]) + 2,
            (None, None) => 0,
        };
        if let Some(parent) = parent
            && ["{}", "null", "~"].contains(&self.value(parent))
        {
            let end = self.lines[parent].rfind(':').map_or(0, |v| v + 1);
            self.lines[parent].truncate(end);
        }
        let line = match siblings.last() {
            Some(sibling) => self.end(*sibling),
            None => parent.map_or(self.lines.len(), |v| v + 1),
        };
        let key = quote_key(key);
        self.lines.insert(line, format!("{:level$}{key}:", ""));
        line
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_content(line: &str) -> bool {
    let line = line.trim();
    !line.is_empty() && !line.starts_with('#')
}

/// A key and what follows its colon.
fn split_key(line: &str) -> Option<(String, &str)> {
    let line = line.trim();
    let quote = line.chars().next().filter(|v| matches!(v, '"' | '\''));
    let end = match quote {
        Some(quote) => line[1..].find(quote)? + 2,
        None => line
            .find(": ")
            .or_else(|| line.strip_suffix(':').map(|v| v.len()))?,
    };
    let key = serde_yaml_ng::from_str(&line[..end]).ok()?;
    let value = line[end..].trim_start().strip_prefix(':')?;
    Some((key, value.trim()))
}

/// Names such as `@cf/model` or `123` mean something else in YAML without quotes.
fn quote_key(key: &str) -> String {
    let is_plain = key.starts_with(|v: char| v.is_ascii_alphabetic())
        && key
            .chars()
            .all(|v| v.is_ascii_alphanumeric() || "-_./:".contains(v))
        && !key.ends_with(':')
        && serde_yaml_ng::from_str::<Value>(key).is_ok_and(|v| v.is_string());
    match is_plain {
        true => key.to_string(),
        false => format!("'{}'", key.replace('\'', "''")),
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, edit_clients, model_options};

    const CLIENTS: &str = "\
# My clients
llm:
  mistral:
    endpoint: eu # Paris
    models:
      # The one for everything
      small:
        price: { input: 0.1 } # checked
        reasoning: none

      large:
      # About the next one
      'large:x': { no_stream: true }

  # Only for tests
  gemini:
    models: {}
search:
  use: tavily
";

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
            add("gemini", "flash"),
            remove("mistral", "small"),
            remove("mistral", "unknown"),
        ];
        let expected = "\
# My clients
llm:
  mistral:
    endpoint: eu # Paris
    models:
      # The one for everything

      large:
      # About the next one
      'large:x': { no_stream: true }
      new:
      '@odd/name:free':

  # Only for tests
  gemini:
    models:
      flash:
search:
  use: tavily
";
        assert_eq!(edit_clients(CLIENTS, &changes).unwrap(), expected);
    }

    #[test]
    fn clients_are_added_with_their_settings() {
        let changes = [
            Change::AddClient("mistral".into(), vec![("endpoint".into(), "eu".into())]),
            add("mistral", "a"),
            Change::AddClient("gemini".into(), vec![]),
            add("gemini", "b:c"),
        ];
        let created = "\
llm:
  mistral:
    endpoint: eu
    models:
      a:
  gemini:
    models:
      b:c:
";
        assert_eq!(edit_clients("", &changes).unwrap(), created);
        // Those that are there stay as they are.
        assert_eq!(edit_clients(created, &changes).unwrap(), created);
        let emptied = edit_clients(created, &[remove("gemini", "b:c")]).unwrap();
        assert!(emptied.ends_with("  gemini:\n    models:\n"), "{emptied}");
    }

    #[test]
    fn only_models_with_options_are_told_apart() {
        let options = |model: &str| model_options(CLIENTS, "mistral", model);
        let small = "small:\n  price: { input: 0.1 } # checked\n  reasoning: none";
        assert_eq!(options("small").as_deref(), Some(small));
        assert_eq!(
            options("large:x").as_deref(),
            Some("'large:x': { no_stream: true }")
        );
        assert_eq!(options("large"), None);
        assert_eq!(options("unknown"), None);
    }

    #[test]
    fn a_layout_that_is_not_understood_is_refused() {
        for clients in [
            "llm: { mistral: { models: { a: } } }\n",
            "llm:\n  mistral:\n    models: { a: , b: }\n",
        ] {
            let error = edit_clients(clients, &[add("mistral", "c")]).unwrap_err();
            assert!(error.to_string().contains("layout"), "{error}");
        }
    }
}
