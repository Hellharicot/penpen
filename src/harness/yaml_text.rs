//! The YAML documents that the user reads in their editor: an empty line before each
//! block, so that each objective, deliverable and task stands apart.
use anyhow::{Context, Result};
use serde::Serialize;

/// Serializes `value`, then spaces it with [`spaced`].
pub fn to_spaced_yaml<T: Serialize>(value: &T, file: &str) -> Result<String> {
    let text =
        serde_yaml_ng::to_string(value).with_context(|| format!("Unable to serialize `{file}`"))?;
    Ok(spaced(&text))
}

/// Adds an empty line before each block: an item of a list of mappings (`- id: T-1`), or
/// an entry named by an id (`T-1:`). The first block after its parent stays against it.
/// Only empty lines are added, so the YAML means the same.
pub fn spaced(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut previous = "";
    for line in text.lines() {
        let follows_parent = previous.trim_end().ends_with(':') || previous.trim().is_empty();
        if starts_block(line) && !follows_parent {
            out.push('\n');
        }
        out.push_str(line);
        out.push('\n');
        previous = line;
    }
    out
}

fn starts_block(line: &str) -> bool {
    let content = line.trim_start();
    if let Some(item) = content.strip_prefix("- ") {
        // A mapping, and not a scalar such as `- OBJ-1` or `- 'a: b'`.
        return item
            .split_once(": ")
            .or_else(|| item.strip_suffix(':').map(|v| (v, "")))
            .is_some_and(|(key, _)| is_key(key));
    }
    content.strip_suffix(':').is_some_and(is_id)
}

fn is_key(key: &str) -> bool {
    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Such as `T-1`, `D-2` or `OBJ-3`.
fn is_id(key: &str) -> bool {
    let Some((prefix, number)) = key.split_once('-') else {
        return false;
    };
    !prefix.is_empty()
        && prefix.chars().all(|c| c.is_ascii_uppercase())
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::spaced;

    #[test]
    fn each_block_stands_apart_and_means_the_same() {
        let text = "\
deliverables:
- id: D-1
  covers:
  - OBJ-1
  - OBJ-2
  tasks:
  - id: T-1
    title: 'a: b'
  - id: T-2
    depends_on:
    - T-1
- id: D-2
  tasks: []
";
        let expected = "\
deliverables:
- id: D-1
  covers:
  - OBJ-1
  - OBJ-2
  tasks:
  - id: T-1
    title: 'a: b'

  - id: T-2
    depends_on:
    - T-1

- id: D-2
  tasks: []
";
        assert_eq!(spaced(text), expected);
        let before: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).unwrap();
        let after: serde_yaml_ng::Value = serde_yaml_ng::from_str(&spaced(text)).unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn entries_named_by_an_id_stand_apart() {
        let text = "tasks:\n  T-1:\n    status: done\n  T-2:\n    status: pending\n";
        let expected = "tasks:\n  T-1:\n    status: done\n\n  T-2:\n    status: pending\n";
        assert_eq!(spaced(text), expected);
    }
}
