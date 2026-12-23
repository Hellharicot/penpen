//! Filesystem, URL, command, and loader-protocol adapter for [`Attachments`].
use crate::base::{
    InputFile, base64_encode, get_patch_extension, is_url, list_input_files, resolve_home_dir,
};
use crate::domain::conversation::attachments::{AttachmentLoader, Attachments};
use crate::infra::sys::{
    MEDIA_URL_EXTENSION, SHELL, fetch_with_loaders, is_loader_protocol, load_file,
    load_protocol_path,
};

use anyhow::{Context, Result, bail};
use indexmap::IndexSet;

use std::collections::HashMap;
use std::fs;
use std::path::Path;

const IMAGE_EXTS: [&str; 5] = ["png", "jpeg", "jpg", "webp", "gif"];

/// Default [`AttachmentLoader`] backed by the filesystem, shell, HTTP loaders, and protocols.
#[derive(Debug, Default, Clone, Copy)]
pub struct InfraAttachmentLoader;

#[async_trait::async_trait]
impl AttachmentLoader for InfraAttachmentLoader {
    async fn load(
        &self,
        loaders: &HashMap<String, String>,
        last_reply: Option<String>,
        sources: Vec<String>,
    ) -> Result<Attachments> {
        load_with(loaders, last_reply, sources).await
    }
}

/// One file, by its path alone: never a pattern, a command or an address.
/// With `lines`, only these, from 1.
pub async fn attach_file(
    attachments: &mut Attachments,
    loaders: &HashMap<String, String>,
    path: &Path,
    lines: Option<(usize, usize)>,
) -> Result<()> {
    let name = path.display().to_string();
    if is_image(&name) {
        attachments.add_media(&name, read_image(&name)?);
        attachments.sources.push(name);
        return Ok(());
    }
    let mut contents = load_file(loaders, &name)
        .await
        .with_context(|| format!("Unable to read file '{name}'"))?;
    if let Some((start, end)) = lines {
        let all = contents.split_inclusive('\n');
        let chosen: String = all.skip(start - 1).take(end - start + 1).collect();
        if chosen.is_empty() {
            bail!("'{name}' has no line {start}");
        }
        contents = chosen;
    }
    attachments.attach_text(&name, contents, lines);
    Ok(())
}

pub async fn load_with(
    loaders: &HashMap<String, String>,
    last_reply: Option<String>,
    sources: Vec<String>,
) -> Result<Attachments> {
    let mut loaded = Attachments::default();
    let mut seen = IndexSet::new();
    for source in sources {
        let mut source = source;
        let mut full_source = source.clone();
        if is_path(loaders, &source) {
            source = resolve_home_dir(&source);
            let full_path =
                std::path::absolute(&source).with_context(|| format!("Invalid path '{source}'"))?;
            full_source = full_path.display().to_string();
        }
        if seen.insert(full_source) {
            add(&mut loaded, loaders, &last_reply, &source)
                .await
                .with_context(|| format!("Failed to load '{source}'"))?;
        }
    }
    loaded.set_sources(seen.into_iter().collect());
    Ok(loaded)
}

async fn add(
    loaded: &mut Attachments,
    loaders: &HashMap<String, String>,
    last_reply: &Option<String>,
    source: &str,
) -> Result<()> {
    if source == "%%" {
        loaded.set_last_reply(last_reply.clone());
        if loaded.last_reply.is_none() {
            bail!("No last reply found");
        }
    } else if let Some(command) = as_command(source) {
        loaded.add_document("CMD", command, run_shell_command(command));
    } else if is_url(source) {
        if source.ends_with("**") {
            bail!("Invalid website");
        }
        let (contents, extension) = fetch_with_loaders(loaders, source, true).await?;
        if extension == MEDIA_URL_EXTENSION {
            loaded.add_media(source, contents);
        } else {
            loaded.add_document("URL", source, contents);
        }
    } else if is_loader_protocol(loaders, source) {
        for document in load_protocol_path(loaders, source)? {
            loaded.add_document("FROM", &document.path, document.contents);
        }
    } else {
        add_files(loaded, loaders, source).await?;
    }
    Ok(())
}

async fn add_files(
    loaded: &mut Attachments,
    loaders: &HashMap<String, String>,
    path: &str,
) -> Result<()> {
    for InputFile { path, is_chosen } in list_input_files(path)? {
        let path = path.strip_prefix("./").unwrap_or(&path).to_string();
        if loaded.has_document(&path) {
            continue;
        }
        // A directory is there for its text: only what was asked for by name or
        // extension can be an image, or an error.
        if is_image(&path) {
            match is_chosen {
                true => loaded.add_media(&path, read_image(&path)?),
                false => loaded.inc_skipped(),
            }
            continue;
        }
        match load_file(loaders, &path).await {
            Ok(contents) => loaded.add_document("FILE", &path, contents),
            Err(err) if is_chosen => {
                return Err(err).with_context(|| format!("Unable to read file '{path}'"));
            }
            Err(_) => loaded.inc_skipped(),
        }
    }
    Ok(())
}

fn is_path(loaders: &HashMap<String, String>, source: &str) -> bool {
    source != "%%"
        && as_command(source).is_none()
        && !is_url(source)
        && !is_loader_protocol(loaders, source)
}

fn as_command(source: &str) -> Option<&str> {
    let command = source.strip_prefix('`')?.strip_suffix('`')?;
    (!command.is_empty()).then_some(command)
}

/// Its output and errors, as a terminal would show them.
fn run_shell_command(command: &str) -> String {
    let output = std::process::Command::new(&SHELL.cmd)
        .args([&SHELL.arg, command])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(err) => return err.to_string(),
    };
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    text
}

fn is_image(path: &str) -> bool {
    get_patch_extension(path).is_some_and(|v| IMAGE_EXTS.contains(&v.as_str()))
}

fn read_image(path: &str) -> Result<String> {
    let extension = get_patch_extension(path).unwrap_or_default();
    let kind = match extension.as_str() {
        "jpg" => "jpeg",
        extension => extension,
    };
    let contents = fs::read(path).with_context(|| format!("Unable to read image '{path}'"))?;
    Ok(format!(
        "data:image/{kind};base64,{}",
        base64_encode(contents)
    ))
}

#[cfg(test)]
mod tests {
    use super::load_with;
    use crate::domain::conversation::attachments::Attachments;

    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("penpen-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let write = |path: &str, contents: &[u8]| {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        };
        write(".gitignore", b"/target\n*.log\n");
        write(".env", b"SECRET=1");
        write(".git/config", b"[core]");
        write("Cargo.toml", b"[package]");
        write("src/main.rs", b"fn main() {}");
        write("src/data.bin", &[0xff, 0xfe, 0x00]);
        write("src/logo.png", b"png");
        write("target/debug/out.txt", b"built");
        write("run.log", b"logged");
        dir
    }

    async fn load(dir: &Path, sources: &[&str]) -> anyhow::Result<Attachments> {
        let sources = sources.iter().map(|v| dir.join(v).display().to_string());
        load_with(&HashMap::new(), None, sources.collect()).await
    }

    fn names(dir: &Path, loaded: &Attachments) -> Vec<String> {
        let names = loaded.documents().iter().map(|v| {
            let path = Path::new(&v.path).strip_prefix(dir).unwrap();
            path.display().to_string().replace('\\', "/")
        });
        names.collect()
    }

    #[tokio::test]
    async fn a_directory_gives_the_text_of_the_project() {
        let dir = project("attach-dir");
        let loaded = load(&dir, &[""]).await.unwrap();
        assert_eq!(names(&dir, &loaded), ["Cargo.toml", "src/main.rs"]);
        assert!(loaded.medias.is_empty());
        assert_eq!(loaded.skipped(), 2);
        let summary = loaded.summary();
        assert!(
            summary.starts_with("Attached 2 documents, about "),
            "{summary}"
        );
        assert!(
            summary.ends_with("(2 files skipped: not text)"),
            "{summary}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn what_is_named_is_loaded_even_if_ignored() {
        let dir = project("attach-named");
        let loaded = load(&dir, &["run.log", ".env", "target"]).await.unwrap();
        assert_eq!(
            names(&dir, &loaded),
            ["run.log", ".env", "target/debug/out.txt"]
        );
        let loaded = load(&dir, &["src/*.png"]).await.unwrap();
        assert_eq!(loaded.medias, ["data:image/png;base64,cG5n"]);
        let loaded = load(&dir, &["**/*.rs"]).await.unwrap();
        assert_eq!(names(&dir, &loaded), ["src/main.rs"]);

        for missing in ["nope", "src/data.bin"] {
            let err = load(&dir, &[missing]).await.unwrap_err();
            assert!(format!("{err:#}").contains(missing), "{err:#}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn duplicate_sources_are_deduplicated_and_formatted() {
        let dir = project("attach-dedup");
        let path = dir.join("Cargo.toml").display().to_string();
        let loaded = load_with(&HashMap::new(), None, vec![path.clone(), path.clone()])
            .await
            .unwrap();
        assert_eq!(loaded.sources(), std::slice::from_ref(&path));
        assert_eq!(
            loaded.message("explain"),
            format!("explain\n\n============ FILE: {path} ============\n[package]")
        );
        assert_eq!(loaded.message(""), "\n[package]");
        fs::remove_dir_all(dir).unwrap();
    }
}
