//! Pure attachment data model and port for loading attachment sources.
use crate::base::{estimate_token_length, sha256};

use anyhow::{Result, bail};

use std::collections::HashMap;
use std::fmt::Debug;

/// One loaded text document attached to a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub kind: &'static str,
    pub path: String,
    pub contents: String,
    /// What an editor shares keeps its name, even alone: it says where it comes from.
    pub keeps_name: bool,
}

/// What goes with a message besides its text: files, directories, URLs, the output of
/// commands, and the last reply.
#[derive(Debug, Clone, Default)]
pub struct Attachments {
    /// As the user gave them, with absolute paths.
    pub sources: Vec<String>,
    documents: Vec<Document>,
    pub last_reply: Option<String>,
    /// Images, as data URLs or plain URLs.
    pub medias: Vec<String>,
    /// Where each data URL comes from, by hash.
    pub data_urls: HashMap<String, String>,
    /// Files of directories that are not text.
    skipped: usize,
}

impl Attachments {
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

    /// Removes a previously attached source by exact, relative, or pre-resolved absolute match.
    pub fn detach(&mut self, target: &str, target_abs: Option<&str>) -> bool {
        let before = self.sources.len();
        self.sources
            .retain(|s| s != target && target_abs != Some(s.as_str()));
        if self.sources.len() == before {
            return false;
        }
        if target == "%%" {
            self.last_reply = None;
        }
        let target_norm = target.strip_prefix("./").unwrap_or(target);
        self.documents.retain(|d| {
            d.path != target && d.path != target_norm && target_abs != Some(d.path.as_str())
        });
        let removed_hashes: Vec<String> = self
            .data_urls
            .iter()
            .filter(|(_, src)| {
                src.as_str() == target
                    || src.as_str() == target_norm
                    || target_abs == Some(src.as_str())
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

    #[cfg(test)]
    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    #[cfg(test)]
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    pub fn has_document(&self, path: &str) -> bool {
        self.documents.iter().any(|v| v.path == path)
    }

    pub fn add_document(&mut self, kind: &'static str, path: &str, contents: String) {
        self.documents.push(Document {
            kind,
            path: path.to_string(),
            contents,
            keeps_name: false,
        });
    }

    pub fn add_media(&mut self, source: &str, url: String) {
        self.data_urls.insert(sha256(&url), source.to_string());
        self.medias.push(url);
    }

    pub fn set_last_reply(&mut self, last_reply: Option<String>) {
        self.last_reply = last_reply;
    }

    pub fn set_sources(&mut self, sources: Vec<String>) {
        self.sources = sources;
    }

    pub fn inc_skipped(&mut self) {
        self.skipped += 1;
    }

    /// The agents of CODE mode only take text.
    pub fn text_message(&self, text: &str) -> Result<String> {
        self.check_text_only()?;
        Ok(self.message(text))
    }

    pub fn check_text_only(&self) -> Result<()> {
        if !self.medias.is_empty() {
            bail!("The agents of CODE mode cannot take images");
        }
        Ok(())
    }

    /// The message to send: the text of the user, then what is attached.
    pub fn message(&self, text: &str) -> String {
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

    pub fn summary(&self) -> String {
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

/// Port for loading attachment sources (files, directories, URLs, commands, loader protocols).
#[async_trait::async_trait]
pub trait AttachmentLoader: Debug + Send + Sync {
    async fn load(
        &self,
        loaders: &HashMap<String, String>,
        last_reply: Option<String>,
        sources: Vec<String>,
    ) -> Result<Attachments>;
}

#[cfg(test)]
mod tests {
    use super::Attachments;

    #[test]
    fn detach_handles_relative_absolute_media_and_last_reply() {
        let mut att = Attachments::default();
        att.add_document("FILE", "src/main.rs", "fn main() {}".into());
        att.add_document("FILE", "/abs/doc.md", "hi".into());
        att.add_media("/abs/img.png", "data:image/png;base64,YQ==".into());
        att.set_last_reply(Some("prev".into()));
        att.set_sources(vec![
            "/abs/src/main.rs".into(),
            "/abs/doc.md".into(),
            "/abs/img.png".into(),
            "%%".into(),
        ]);

        // Missing source leaves everything untouched.
        assert!(!att.detach("missing.rs", None));
        assert_eq!(att.sources().len(), 4);

        // Relative `./` path with pre-resolved absolute path removes source & document.
        assert!(att.detach("./src/main.rs", Some("/abs/src/main.rs")));
        assert!(!att.has_document("src/main.rs"));

        // Media removal also drops the associated data URL entry.
        assert!(att.detach("img.png", Some("/abs/img.png")));
        assert!(att.medias.is_empty());
        assert!(att.data_urls.is_empty());

        // `%%` clears last_reply.
        assert!(att.detach("%%", None));
        assert!(att.last_reply.is_none());

        // Removing the final document empties the container.
        assert!(att.detach("/abs/doc.md", None));
        assert!(att.is_empty());
    }
}
