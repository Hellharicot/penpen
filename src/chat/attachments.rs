//! What goes with a message besides its text: files, directories, URLs, the output of
//! commands, and the last reply.
use crate::chat::AppContext;
use crate::utils::ui::say;
use crate::utils::{
    AbortSignal, InputFile, MEDIA_URL_EXTENSION, SHELL, abortable_run_with_spinner, base64_encode,
    estimate_token_length, fetch_with_loaders, get_patch_extension, is_loader_protocol, is_url,
    list_input_files, load_file, load_protocol_path, resolve_home_dir, sha256,
};

use anyhow::{Context, Result, bail};
use indexmap::IndexSet;

use std::collections::HashMap;
use std::fs;
use std::path::Path;

const IMAGE_EXTS: [&str; 5] = ["png", "jpeg", "jpg", "webp", "gif"];

#[derive(Debug, Clone, Default)]
pub struct Attachments {
    /// As the user gave them, with absolute paths.
    pub(in crate::chat) sources: Vec<String>,
    documents: Vec<Document>,
    pub(in crate::chat) last_reply: Option<String>,
    /// Images, as data URLs or plain URLs.
    pub(in crate::chat) medias: Vec<String>,
    /// Where each data URL comes from, by hash.
    pub(in crate::chat) data_urls: HashMap<String, String>,
    /// Files of directories that are not text.
    skipped: usize,
}

#[derive(Debug, Clone)]
struct Document {
    kind: &'static str,
    path: String,
    contents: String,
    /// What an editor shares keeps its name, even alone: it says where it comes from.
    keeps_name: bool,
}

impl Attachments {
    /// Loads them, and says what was loaded.
    async fn load_with_spinner(
        config: &AppContext,
        sources: Vec<String>,
        abort_signal: AbortSignal,
    ) -> Result<Self> {
        let loading = Self::load(config, sources);
        let loaded = abortable_run_with_spinner(loading, "Loading files", abort_signal).await?;
        say!(Dim, "{}", loaded.summary());
        Ok(loaded)
    }

    /// Adds these to the next message.
    pub async fn attach(
        config: &AppContext,
        sources: Vec<String>,
        abort_signal: AbortSignal,
    ) -> Result<()> {
        let added = Self::load_with_spinner(config, sources, abort_signal).await?;
        let mut conversation = config.conversation.write();
        if conversation.working_mode.is_dev() {
            added.check_text_only()?;
        }
        match conversation.attachments.as_mut() {
            Some(attachments) => attachments.extend(added),
            None => conversation.attachments = Some(added),
        }
        Ok(())
    }

    pub fn extend(&mut self, added: Self) {
        let is_new = |v: &Document| !self.documents.iter().any(|old| old.path == v.path);
        let documents: Vec<_> = added.documents.into_iter().filter(is_new).collect();
        self.documents.extend(documents);
        for src in added.sources {
            if !self.sources.contains(&src) {
                self.sources.push(src);
            }
        }
        self.medias.extend(added.medias);
        self.data_urls.extend(added.data_urls);
        self.last_reply = added.last_reply.or(self.last_reply.take());
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
            && self.documents.is_empty()
            && self.medias.is_empty()
            && self.last_reply.is_none()
    }

    /// Removes a previously attached source by exact or relative path match.
    pub fn detach(&mut self, target: &str) -> bool {
        let before = self.sources.len();
        let target_abs = std::path::absolute(target)
            .ok()
            .map(|p| p.display().to_string());
        self.sources
            .retain(|s| s != target && target_abs.as_deref() != Some(s.as_str()));
        if self.sources.len() == before {
            return false;
        }
        if target == "%%" {
            self.last_reply = None;
        }
        let target_norm = target.strip_prefix("./").unwrap_or(target);
        self.documents.retain(|d| {
            d.path != target
                && d.path != target_norm
                && target_abs.as_deref() != Some(d.path.as_str())
        });
        let removed_hashes: Vec<String> = self
            .data_urls
            .iter()
            .filter(|(_, src)| {
                src.as_str() == target
                    || src.as_str() == target_norm
                    || target_abs.as_deref() == Some(src.as_str())
            })
            .map(|(h, _)| h.clone())
            .collect();
        for h in &removed_hashes {
            self.data_urls.remove(h);
        }
        if !removed_hashes.is_empty() {
            self.medias
                .retain(|url| self.data_urls.contains_key(&sha256(url)));
        }
        true
    }

    /// One file, by its path alone: never a pattern, a command or an address.
    /// With `lines`, only these, from 1.
    pub async fn attach_file(
        &mut self,
        config: &AppContext,
        path: &Path,
        lines: Option<(usize, usize)>,
    ) -> Result<()> {
        let name = path.display().to_string();
        if is_image(&name) {
            self.add_media(&name, read_image(&name)?);
            self.sources.push(name);
            return Ok(());
        }
        let loaders = config.settings.files.read().loaders.clone();
        let mut contents = load_file(&loaders, &name)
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
        self.attach_text(&name, contents, lines);
        Ok(())
    }

    /// A text that has a name, such as a selection in an editor, with the lines it was in.
    pub fn attach_text(&mut self, name: &str, text: String, lines: Option<(usize, usize)>) {
        let name = match lines {
            Some((start, end)) if start == end => format!("{name}, line {start}"),
            Some((start, end)) => format!("{name}, lines {start}-{end}"),
            None => name.to_string(),
        };
        self.documents.push(Document {
            kind: "FILE",
            path: name.clone(),
            contents: text,
            keeps_name: true,
        });
        self.sources.push(name);
    }

    pub fn sources(&self) -> &[String] {
        &self.sources
    }

    /// The agents of CODE mode only take text.
    pub fn text_message(&self, text: &str) -> Result<String> {
        self.check_text_only()?;
        Ok(self.message(text))
    }

    fn check_text_only(&self) -> Result<()> {
        if !self.medias.is_empty() {
            bail!("The agents of CODE mode cannot take images");
        }
        Ok(())
    }

    pub async fn load(config: &AppContext, sources: Vec<String>) -> Result<Self> {
        let loaders = config.settings.files.read().loaders.clone();
        let mut loaded = Self::default();
        let mut seen = IndexSet::new();
        for source in sources {
            let mut source = source;
            let mut full_source = source.clone();
            if is_path(&loaders, &source) {
                source = resolve_home_dir(&source);
                let full_path = std::path::absolute(&source)
                    .with_context(|| format!("Invalid path '{source}'"))?;
                full_source = full_path.display().to_string();
            }
            if seen.insert(full_source) {
                loaded
                    .add(config, &loaders, &source)
                    .await
                    .with_context(|| format!("Failed to load '{source}'"))?;
            }
        }
        loaded.sources = seen.into_iter().collect();
        Ok(loaded)
    }

    async fn add(
        &mut self,
        config: &AppContext,
        loaders: &HashMap<String, String>,
        source: &str,
    ) -> Result<()> {
        if source == "%%" {
            self.last_reply = last_reply(config);
            if self.last_reply.is_none() {
                bail!("No last reply found");
            }
        } else if let Some(command) = as_command(source) {
            self.add_document("CMD", command, run_shell_command(command));
        } else if is_url(source) {
            if source.ends_with("**") {
                bail!("Invalid website");
            }
            let (contents, extension) = fetch_with_loaders(loaders, source, true).await?;
            if extension == MEDIA_URL_EXTENSION {
                self.add_media(source, contents);
            } else {
                self.add_document("URL", source, contents);
            }
        } else if is_loader_protocol(loaders, source) {
            for document in load_protocol_path(loaders, source)? {
                self.add_document("FROM", &document.path, document.contents);
            }
        } else {
            self.add_files(loaders, source).await?;
        }
        Ok(())
    }

    async fn add_files(&mut self, loaders: &HashMap<String, String>, path: &str) -> Result<()> {
        for InputFile { path, is_chosen } in list_input_files(path)? {
            let path = path.strip_prefix("./").unwrap_or(&path).to_string();
            if self.documents.iter().any(|v| v.path == path) {
                continue;
            }
            // A directory is there for its text: only what was asked for by name or
            // extension can be an image, or an error.
            if is_image(&path) {
                match is_chosen {
                    true => self.add_media(&path, read_image(&path)?),
                    false => self.skipped += 1,
                }
                continue;
            }
            match load_file(loaders, &path).await {
                Ok(contents) => self.add_document("FILE", &path, contents),
                Err(err) if is_chosen => {
                    return Err(err).with_context(|| format!("Unable to read file '{path}'"));
                }
                Err(_) => self.skipped += 1,
            }
        }
        Ok(())
    }

    fn add_document(&mut self, kind: &'static str, path: &str, contents: String) {
        self.documents.push(Document {
            kind,
            path: path.to_string(),
            contents,
            keeps_name: false,
        });
    }

    fn add_media(&mut self, source: &str, url: String) {
        self.data_urls.insert(sha256(&url), source.to_string());
        self.medias.push(url);
    }

    /// The message to send: the text of the user, then what is attached.
    pub(in crate::chat) fn message(&self, text: &str) -> String {
        let mut parts = vec![];
        if !text.is_empty() {
            parts.push(text.to_string());
        }
        if let Some(last_reply) = &self.last_reply {
            parts.push(format!("\n{last_reply}"));
        }
        let is_alone = self.documents.len() == 1 && text.is_empty();
        for Document {
            kind,
            path,
            contents,
            keeps_name,
        } in &self.documents
        {
            parts.push(match is_alone && !keeps_name {
                true => format!("\n{contents}"),
                false => format!("\n============ {kind}: {path} ============\n{contents}"),
            });
        }
        parts.join("\n")
    }

    fn summary(&self) -> String {
        let count = |n: usize, name: &str| match n {
            0 => None,
            1 => Some(format!("1 {name}")),
            n => Some(format!("{n} {name}s")),
        };
        let parts = [
            count(self.documents.len(), "document"),
            count(self.medias.len(), "image"),
            self.last_reply.as_ref().map(|_| "the last reply".into()),
        ];
        let parts: Vec<_> = parts.into_iter().flatten().collect();
        let mut summary = match parts.is_empty() {
            true => "Nothing attached".to_string(),
            false => {
                let tokens = estimate_token_length(&self.message(""));
                format!("Attached {}, about {tokens} tokens", parts.join(", "))
            }
        };
        if let Some(skipped) = count(self.skipped, "file") {
            summary.push_str(&format!(" ({skipped} skipped: not text)"));
        }
        summary
    }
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

fn last_reply(config: &AppContext) -> Option<String> {
    let conversation = config.conversation.read();
    let last = conversation.last_message.as_ref()?;
    match last.output.is_empty() {
        false => Some(last.output.clone()),
        true => last.input.last_reply().map(|v| v.to_string()),
    }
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

pub fn resolve_data_url(data_urls: &HashMap<String, String>, data_url: String) -> String {
    if !data_url.starts_with("data:") {
        return data_url;
    }
    data_urls
        .get(&sha256(&data_url))
        .cloned()
        .unwrap_or(data_url)
}

#[cfg(test)]
mod tests {
    use super::Attachments;
    use crate::chat::{AppContext, Input};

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
        Attachments::load(&AppContext::default(), sources.collect()).await
    }

    fn names(dir: &Path, loaded: &Attachments) -> Vec<String> {
        let names = loaded.documents.iter().map(|v| {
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
        assert_eq!(loaded.skipped, 2);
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
    async fn the_text_comes_before_what_is_attached() {
        let dir = project("attach-text");
        let path = dir.join("Cargo.toml").display().to_string();
        let config = AppContext::default();
        let loaded = Attachments::load(&config, vec![path.clone(), path.clone()]);
        let loaded = loaded.await.unwrap();
        let input = Input::with_attachments(&config, "explain", loaded.clone());
        assert_eq!(
            input.text(),
            format!("explain\n\n============ FILE: {path} ============\n[package]")
        );
        assert_eq!(input.raw(), format!(":file {path} -- explain"));
        assert_eq!(loaded.message(""), "\n[package]");
        fs::remove_dir_all(dir).unwrap();
    }
}
