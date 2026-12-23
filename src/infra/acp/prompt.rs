//! The content of `session/prompt`, as a message.
use super::connection::Failure;
use crate::domain::conversation::attachments::Attachments;
use crate::infra::chat::{AppContext, Input};
use crate::infra::storage::attachments::attach_file;

use reqwest::Url;
use serde_json::Value;

/// What the client sends is content: never a source of `:file`, which can be a command.
pub async fn read(context: &AppContext, blocks: &[Value]) -> Result<Input, Failure> {
    let mut texts = vec![];
    let mut attached = Attachments::default();
    for block in blocks {
        let text_of = |value: &Value, name: &str| {
            let text = value[name].as_str().map(String::from);
            text.ok_or_else(|| Failure::params(format!("`{name}` is missing")))
        };
        match block["type"].as_str().unwrap_or_default() {
            "text" => texts.push(text_of(block, "text")?),
            "resource_link" => {
                let uri = text_of(block, "uri")?;
                match local_path(&uri) {
                    Some(path) if path.is_file() => {
                        let loaders = context.settings.files.read().loaders.clone();
                        attach_file(&mut attached, &loaders, &path, lines_of(&uri)).await?;
                    }
                    // A folder or an address: the model has tools to look at them.
                    _ => texts.push(format!("Link given as context: {uri}")),
                }
            }
            "resource" => {
                let resource = &block["resource"];
                let uri = text_of(resource, "uri")?;
                let lines = lines_of(&uri);
                let name = local_path(&uri).map_or(uri, |v| v.display().to_string());
                attached.attach_text(&name, text_of(resource, "text")?, lines);
            }
            other => {
                return Err(Failure::params(format!(
                    "`{other}` content is not supported: send text or links to files"
                )));
            }
        }
    }
    let text = texts.join("\n");
    let input = match attached.sources().is_empty() {
        true => Input::from_str(context, &text, None),
        false => Input::with_attachments(context, &text, attached),
    };
    match input.is_empty() {
        true => Err(Failure::params("The prompt is empty")),
        false => Ok(input),
    }
}

fn local_path(uri: &str) -> Option<std::path::PathBuf> {
    let url = Url::parse(uri).ok().filter(|v| v.scheme() == "file")?;
    url.to_file_path().ok()
}

/// The lines at the end of a link, from 1: `#L12`, `#L12-18`, `#L12-L18` or `#L12:18`.
fn lines_of(uri: &str) -> Option<(usize, usize)> {
    let url = Url::parse(uri).ok()?;
    let range = url.fragment()?.strip_prefix('L')?;
    let (start, end) = range.split_once(['-', ':']).unwrap_or((range, range));
    let start: usize = start.parse().ok()?;
    let end: usize = end.strip_prefix('L').unwrap_or(end).parse().ok()?;
    (1 <= start && start <= end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::lines_of;

    #[test]
    fn a_link_can_end_with_lines() {
        for (fragment, lines) in [
            ("#L12", Some((12, 12))),
            ("#L12-18", Some((12, 18))),
            ("#L12-L18", Some((12, 18))),
            ("#L12:18", Some((12, 18))),
            ("#L0", None),
            ("#L9-2", None),
            ("#L", None),
            ("#L-3", None),
            ("#section", None),
            ("", None),
        ] {
            let uri = format!("file:///tmp/a.rs{fragment}");
            assert_eq!(lines_of(&uri), lines, "{fragment:?}");
        }
    }
}
