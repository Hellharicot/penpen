//! The content of `session/prompt`, as a message.
use crate::acp::connection::Failure;
use crate::chat::{AppContext, Attachments, Input};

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
                        attached.attach_file(context, &path).await?;
                    }
                    // A folder or an address: the model has tools to look at them.
                    _ => texts.push(format!("Link given as context: {uri}")),
                }
            }
            "resource" => {
                let resource = &block["resource"];
                let uri = text_of(resource, "uri")?;
                let name = local_path(&uri).map_or(uri, |v| v.display().to_string());
                attached.attach_text(&name, text_of(resource, "text")?);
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
