//! The documents of CODE mode that the user reads and changes in an editor, as TOML. Each
//! objective, deliverable and task is a table named by its id: `[OBJ-1]`, `[D-1]`, `[D-1.T-2]`.
//! A text is written as it is: only its own line breaks are shown, as `"""`.
use crate::base::toml::parse_toml;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use std::fmt::Write;

const ID: &str = "id";
const NEXT_ID: &str = "next_id";
/// Written even when empty, to be filled.
const TITLE: &str = "title";
/// One per line, as they are sentences.
const EXAMPLES: &str = "examples";
/// A longer list has one item per line.
const LIST_WIDTH: usize = 80;

/// What a document holds.
#[derive(Debug, PartialEq)]
pub struct Document<T> {
    /// Never goes down, so the id of what is removed is not reused.
    pub next_id: Option<u64>,
    pub items: Vec<T>,
}

impl<T: Serialize> Document<T> {
    /// `parts` is the field whose items get a table each, under the one of their parent.
    /// Empty fields are left out.
    pub fn to_toml(&self, parts: Option<&str>) -> Result<String> {
        let mut text = String::new();
        if let Some(next_id) = self.next_id {
            let _ = writeln!(text, "{NEXT_ID} = {next_id}");
        }
        for item in &self.items {
            let mut fields = fields_of(serde_json::to_value(item)?)?;
            let id = take_id(&mut fields)?;
            let children = parts.and_then(|v| fields.shift_remove(v));
            write_table(&mut text, &id, &fields);
            for child in children
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let mut fields = fields_of(child.clone())?;
                let child = take_id(&mut fields)?;
                write_table(&mut text, &format!("{id}.{child}"), &fields);
            }
        }
        Ok(text)
    }
}

impl<T: DeserializeOwned> Document<T> {
    pub fn parse(text: &str, parts: Option<&str>) -> Result<Self> {
        let tables: Map<String, Value> = parse_toml(text)?;
        let mut document = Self {
            next_id: None,
            items: vec![],
        };
        for (key, value) in tables {
            if key == NEXT_ID {
                document.next_id = Some(value.as_u64().context("`next_id` must be a number")?);
                continue;
            }
            if !is_id(&key) {
                bail!("`{key}` is not the id of anything, such as `[T-1]`");
            }
            let mut fields = fields_of(value).with_context(|| format!("In `[{key}]`"))?;
            if let Some(parts) = parts {
                let children = take_children(&key, &mut fields)?;
                fields.insert(parts.to_string(), children);
            }
            fields.insert(ID.to_string(), key.clone().into());
            let item = serde_json::from_value(fields.clone().into());
            let item =
                item.with_context(|| format!("In `[{}]`", Self::culprit(&key, fields, parts)));
            document.items.push(item?);
        }
        Ok(document)
    }

    /// The table with the mistake: `item` itself, or one of its parts.
    fn culprit(item: &str, mut fields: Map<String, Value>, parts: Option<&str>) -> String {
        let children = parts.and_then(|v| fields.shift_remove(v));
        let Some((parts, Value::Array(children))) = parts.zip(children) else {
            return item.to_string();
        };
        let mut is_valid = |children: Vec<Value>| {
            fields.insert(parts.to_string(), children.into());
            serde_json::from_value::<T>(fields.clone().into()).is_ok()
        };
        if !is_valid(vec![]) {
            return item.to_string();
        }
        let wrong = children.into_iter().find(|v| !is_valid(vec![v.clone()]));
        let id = wrong.as_ref().and_then(|v| v[ID].as_str());
        id.map_or(item.to_string(), |id| format!("{item}.{id}"))
    }
}

/// Checks nothing but that they are tables: their type does the rest, with the parent.
fn take_children(parent: &str, fields: &mut Map<String, Value>) -> Result<Value> {
    let ids: Vec<String> = fields.keys().filter(|v| is_id(v)).cloned().collect();
    let mut children = vec![];
    for id in ids {
        let child = fields.shift_remove(&id).unwrap_or_default();
        let mut child = fields_of(child).with_context(|| format!("In `[{parent}.{id}]`"))?;
        child.insert(ID.to_string(), id.into());
        children.push(child.into());
    }
    Ok(Value::Array(children))
}

fn fields_of(value: Value) -> Result<Map<String, Value>> {
    match value {
        Value::Object(fields) => Ok(fields),
        _ => bail!("Expected a table"),
    }
}

fn take_id(fields: &mut Map<String, Value>) -> Result<String> {
    match fields.shift_remove(ID) {
        Some(Value::String(id)) if is_id(&id) => Ok(id),
        id => bail!("`{}` is not an id such as `T-1`", id.unwrap_or_default()),
    }
}

/// Such as `T-1`, `D-2` or `OBJ-3`: never the name of a field.
fn is_id(key: &str) -> bool {
    key.split_once('-').is_some_and(|(prefix, rest)| {
        !prefix.is_empty()
            && prefix.chars().all(|c| c.is_ascii_uppercase())
            && !rest.is_empty()
            && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

// ---- The text -----------------------------------------------------------------------

fn write_table(text: &mut String, name: &str, fields: &Map<String, Value>) {
    if !text.is_empty() {
        text.push('\n');
    }
    let _ = writeln!(text, "[{name}]");
    for (key, value) in fields {
        if !is_empty(value) || key == TITLE {
            let _ = writeln!(text, "{key} = {}", value_text(key, value));
        }
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(v) => v.is_empty(),
        Value::Array(v) => v.is_empty(),
        _ => false,
    }
}

fn value_text(key: &str, value: &Value) -> String {
    match value {
        // With the quotes that need the fewest escapes.
        Value::String(text) => toml_edit::Value::from(text).to_string(),
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(|v| value_text("", v)).collect();
            let line = format!("[{}]", items.join(", "));
            if key != EXAMPLES && key.len() + 3 + line.chars().count() <= LIST_WIDTH {
                return line;
            }
            items
                .iter()
                .fold("[\n".to_string(), |text, v| text + "  " + v + ",\n")
                + "]"
        }
        // Numbers and booleans are written alike.
        value => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::Document;

    use serde_json::{Value, json};

    fn document(items: Value) -> Document<Value> {
        Document {
            next_id: Some(4),
            items: items.as_array().unwrap().clone(),
        }
    }

    #[test]
    fn each_part_is_a_table_named_by_its_id() {
        let document = document(json!([
            {
                "id": "D-1", "title": "Totals", "covers": ["OBJ-1", "OBJ-2"], "removes": [],
                "acceptance": "cargo test \"cart\"",
                "tasks": [
                    {"id": "T-1", "title": "", "description": "Add `total()`.", "notes": ""},
                    {"id": "T-2", "title": "Round", "validation_only": true},
                ],
            },
            {"id": "D-2", "title": "Taxes", "examples": ["1 -> 2"], "tasks": []},
        ]));
        let text = document.to_toml(Some("tasks")).unwrap();
        let expected = "\
next_id = 4

[D-1]
title = \"Totals\"
covers = [\"OBJ-1\", \"OBJ-2\"]
acceptance = 'cargo test \"cart\"'

[D-1.T-1]
title = \"\"
description = \"Add `total()`.\"

[D-1.T-2]
title = \"Round\"
validation_only = true

[D-2]
title = \"Taxes\"
examples = [
  \"1 -> 2\",
]
";
        assert_eq!(text, expected);
        let again: Document<Value> = Document::parse(&text, Some("tasks")).unwrap();
        assert_eq!(again.to_toml(Some("tasks")).unwrap(), text);
        assert_eq!(again.items[0]["tasks"][1]["id"], "T-2");
    }

    /// Whatever an agent writes is read again as it was.
    #[test]
    fn any_text_survives() {
        let long = "word ".repeat(20);
        for odd in [
            "\\d+ and \"quotes\"",
            "ends with \"",
            "ends with \\",
            "ends with '",
            "\"\"\" and ''' and \\",
            "\"\"\"\"\"",
            "tab\there, bell \u{7} and \u{7f}",
            "line\nbreaks\n\nand ```\ncode \\n\n```",
            "\r\n windows",
            "é 漢字 🐧",
            "# not a comment = [x]",
        ] {
            for text in [
                odd.to_string(),
                format!("{long}{odd}"),
                format!("{odd} {long}.\n"),
            ] {
                let source = document(json!([{"id": "T-1", "notes": text, "covers": [text]}]));
                let toml = source.to_toml(None).unwrap();
                let read: Document<Value> = Document::parse(&toml, None)
                    .unwrap_or_else(|e| panic!("{text:?} gives {toml}\n{e:#}"));
                assert_eq!(read, source, "{toml}");
            }
        }
    }

    #[test]
    fn only_the_line_breaks_of_a_text_are_shown() {
        let long = "word ".repeat(50);
        let source = document(json!([{"id": "T-1", "notes": long, "description": "a\n\n- b"}]));
        let toml = source.to_toml(None).unwrap();
        assert!(toml.contains(&format!("notes = \"{long}\"\n")), "{toml}");
        assert!(
            toml.ends_with("description = \"\"\"\na\n\n- b\"\"\"\n"),
            "{toml}"
        );
    }

    #[test]
    fn mistakes_are_errors_that_say_where() {
        #[derive(Debug, serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Item {
            #[expect(dead_code, reason = "only read to be checked")]
            id: String,
        }
        for (text, expected) in [
            (
                "[T-1]\ntitel = \"a\"\n",
                "In `[T-1]`: unknown field `titel`",
            ),
            ("[T-1]\n[T-1]\n", "line 2"),
            ("[T-1\n", "line 1"),
            ("[tasks]\n", "`tasks` is not the id"),
            ("T-1 = 3\n", "In `[T-1]`: Expected a table"),
            ("next_id = \"a\"\n", "next_id"),
        ] {
            let error = format!("{:#}", Document::<Item>::parse(text, None).unwrap_err());
            assert!(error.contains(expected), "{error}");
        }
    }
}
