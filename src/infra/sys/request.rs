use super::command::run_loader_command;
use crate::base::crypto::base64_encode;
use crate::base::html_to_md::html_to_md;
use crate::base::id::temp_file;
use crate::base::path::get_patch_extension;

use anyhow::{Result, bail};
use reqwest::header::CONTENT_TYPE;
use tokio::io::AsyncWriteExt;

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

pub const URL_LOADER: &str = "url";

pub const MEDIA_URL_EXTENSION: &str = "media_url";
pub const DEFAULT_EXTENSION: &str = "txt";

static CLIENT: LazyLock<Result<reqwest::Client>> = LazyLock::new(|| {
    let builder = reqwest::ClientBuilder::new().timeout(Duration::from_secs(16));
    let client = builder.build()?;
    Ok(client)
});

pub async fn fetch_with_loaders(
    loaders: &HashMap<String, String>,
    path: &str,
    allow_media: bool,
) -> Result<(String, String)> {
    if let Some(loader_command) = loaders.get(URL_LOADER) {
        let contents = run_loader_command(path, URL_LOADER, loader_command)?;
        return Ok((contents, DEFAULT_EXTENSION.into()));
    }
    let client = match *CLIENT {
        Ok(ref client) => client,
        Err(ref err) => bail!("{err}"),
    };
    let res = client.get(path).send().await?;
    read_response(res, loaders, path, allow_media, None).await
}

/// Its text and its extension, with the loader of its type if there is one. `max_bytes` is
/// for what is downloaded, whether the server gives its length or not.
pub async fn read_response(
    mut res: reqwest::Response,
    loaders: &HashMap<String, String>,
    path: &str,
    allow_media: bool,
    max_bytes: Option<u64>,
) -> Result<(String, String)> {
    if !res.status().is_success() {
        bail!("Invalid status: {}", res.status());
    }
    let max_bytes = max_bytes.unwrap_or(u64::MAX);
    let too_big = || anyhow::anyhow!("{path} is too big to read");
    if res.content_length().is_some_and(|v| v > max_bytes) {
        return Err(too_big());
    }
    let content_type = res
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| match v.split_once(';') {
            Some((mime, _)) => mime.trim(),
            None => v,
        })
        .map(|v| v.to_string())
        .unwrap_or_else(|| {
            format!(
                "_/{}",
                get_patch_extension(path).unwrap_or_else(|| DEFAULT_EXTENSION.into())
            )
        });
    let mut is_media = false;
    let extension = match content_type.as_str() {
        "application/pdf" => "pdf".into(),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx".into(),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx".into(),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            "pptx".into()
        }
        "application/vnd.oasis.opendocument.text" => "odt".into(),
        "application/vnd.oasis.opendocument.spreadsheet" => "ods".into(),
        "application/vnd.oasis.opendocument.presentation" => "odp".into(),
        "application/rtf" => "rtf".into(),
        "text/javascript" => "js".into(),
        "text/html" => "html".into(),
        _ => content_type
            .rsplit_once('/')
            .map(|(first, last)| {
                if ["image", "video", "audio"].contains(&first) {
                    is_media = true;
                    MEDIA_URL_EXTENSION.into()
                } else {
                    last.to_lowercase()
                }
            })
            .unwrap_or_else(|| DEFAULT_EXTENSION.into()),
    };
    let result = if is_media {
        if !allow_media {
            bail!("Unexpected media type")
        }
        let image_bytes = read_body(&mut res, max_bytes).await?.ok_or_else(too_big)?;
        let image_base64 = base64_encode(&image_bytes);
        let contents = format!("data:{content_type};base64,{image_base64}");
        (contents, extension)
    } else {
        match loaders.get(&extension) {
            Some(loader_command) => {
                let save_path = temp_file("-download-", &format!(".{extension}"))
                    .display()
                    .to_string();
                let mut save_file = tokio::fs::File::create(&save_path).await?;
                let Some(size) = save_body(&mut res, &mut save_file, max_bytes).await? else {
                    drop(save_file);
                    let _ = tokio::fs::remove_file(&save_path).await;
                    return Err(too_big());
                };
                let contents = if size == 0 {
                    crate::domain::ui_port::note(
                        crate::domain::ui_port::Kind::Warning,
                        &format!("No content at '{path}'"),
                    );
                    String::new()
                } else {
                    run_loader_command(&save_path, &extension, loader_command)?
                };
                (contents, DEFAULT_EXTENSION.into())
            }
            None => {
                let body = read_body(&mut res, max_bytes).await?.ok_or_else(too_big)?;
                let contents = String::from_utf8_lossy(&body).into_owned();
                if extension == "html" {
                    (html_to_md(&contents), "md".into())
                } else {
                    (contents, extension)
                }
            }
        }
    };
    Ok(result)
}

/// `None` past `max_bytes`: the rest is not downloaded.
async fn read_body(res: &mut reqwest::Response, max_bytes: u64) -> Result<Option<Vec<u8>>> {
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        if (body.len() + chunk.len()) as u64 > max_bytes {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

/// The same in a file, for what a loader reads.
async fn save_body(
    res: &mut reqwest::Response,
    file: &mut tokio::fs::File,
    max_bytes: u64,
) -> Result<Option<usize>> {
    let mut size = 0;
    while let Some(chunk) = res.chunk().await? {
        size += chunk.len();
        if size as u64 > max_bytes {
            return Ok(None);
        }
        file.write_all(&chunk).await?;
    }
    // The loader reads the file: all of it is to be there.
    file.flush().await?;
    Ok(Some(size))
}
