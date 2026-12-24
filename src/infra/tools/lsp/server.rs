//! A language server and what it knows of the project. Agents change files with commands,
//! so it is told what changed before each question.
use super::client::{Client, Limit};
use super::symbols::{Symbol, parse_symbols};
use crate::base::icons::WORKING;
use crate::domain::config::settings::LanguageServerConfig;
use crate::infra::tools::command_policy::parse_entries;
use crate::infra::tools::reading_git::reading_git;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::Url;
use serde_json::{Value, json};

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Servers keep checking the files that are open, so only the last ones stay so.
const MAX_OPEN: usize = 50;

type Stamps = HashMap<PathBuf, (SystemTime, u64)>;

#[derive(Default)]
struct Document {
    text: String,
    version: i32,
    symbols: Option<Arc<Vec<Symbol>>>,
}

/// A place in the project, with its line from 0.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub file: PathBuf,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Direction {
    Incoming,
    Outgoing,
}

/// A function at the other end of a call.
pub struct Call {
    pub file: PathBuf,
    pub name: String,
    pub name_line: usize,
    /// Where the calls are, in the function that makes them.
    pub lines: Vec<usize>,
}

pub struct LanguageServer {
    pub config: LanguageServerConfig,
    pub root: PathBuf,
    client: Client,
    capabilities: Value,
    documents: HashMap<PathBuf, Document>,
    open: VecDeque<PathBuf>,
    stamps: Stamps,
}

impl LanguageServer {
    pub fn start(config: &LanguageServerConfig, root: &Path, limit: &Limit) -> Result<Self> {
        let argv = parse_entries("language_servers", std::slice::from_ref(&config.command))
            .map_err(|err| anyhow!(err))?
            .remove(0);
        // Before the server reads them.
        let stamps = read_stamps(root)?;
        crate::domain::ui_port::say!(Dim, "  {WORKING} starting `{}`", argv[0]);
        let mut client = Client::start(&argv, root)?;
        let uri = to_uri(root)?;
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "penpen"},
            "rootPath": root,
            "rootUri": uri,
            "workspaceFolders": [{"uri": uri, "name": "project"}],
            "initializationOptions": config.initialization_options,
            "capabilities": {
                "textDocument": {
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                    "references": {},
                    "callHierarchy": {},
                    "rename": {},
                    "synchronization": {},
                },
                "workspace": {
                    "workspaceFolders": true,
                    "workspaceEdit": {"documentChanges": true},
                    "didChangeWatchedFiles": {"dynamicRegistration": true},
                },
                "window": {"workDoneProgress": true},
                "experimental": {"serverStatusNotification": true},
            },
        });
        let mut response = client.request("initialize", params, limit)?;
        client.notify("initialized", json!({}));
        client.expect_activity();
        Ok(Self {
            config: config.clone(),
            root: root.to_path_buf(),
            client,
            capabilities: response["capabilities"].take(),
            documents: HashMap::new(),
            open: VecDeque::new(),
            stamps,
        })
    }

    pub fn is_running(&self) -> bool {
        self.client.is_running()
    }

    fn language_of(&self, path: &Path) -> Option<&String> {
        self.config.languages.get(path.extension()?.to_str()?)
    }

    /// Tells the server which files changed since the last time.
    pub fn sync(&mut self) -> Result<()> {
        let stamps = read_stamps(&self.root)?;
        let mut changes = vec![];
        for (path, stamp) in &stamps {
            let kind = match self.stamps.get(path) {
                Some(old) if old == stamp => continue,
                Some(_) => 2,
                None => 1,
            };
            changes.push((path.clone(), kind));
        }
        let deleted = self.stamps.keys().filter(|v| !stamps.contains_key(*v));
        changes.extend(deleted.map(|v| (v.clone(), 3)));
        self.stamps = stamps;
        if changes.is_empty() {
            return Ok(());
        }
        let mut events = vec![];
        for (path, kind) in &changes {
            events.push(json!({"uri": to_uri(path)?, "type": kind}));
            if *kind == 3 {
                self.close(path)?;
                self.documents.remove(path);
            }
        }
        let params = json!({"changes": events});
        self.client
            .notify("workspace/didChangeWatchedFiles", params);
        // The server reads the files above when it wants: their text, sent here, is known
        // before the question that follows.
        for (path, kind) in &changes {
            if *kind != 3 && self.language_of(path).is_some() {
                self.open(path)?;
            }
        }
        self.client.expect_activity();
        Ok(())
    }

    /// Reads the file again. Returns whether it changed.
    fn load(&mut self, path: &Path) -> Result<bool> {
        let bytes = fs::read(path).with_context(|| format!("Unable to read {path:?}"))?;
        let text = String::from_utf8_lossy(&bytes);
        let document = self.documents.entry(path.to_path_buf()).or_default();
        if document.version > 0 && document.text == text {
            return Ok(false);
        }
        document.text = text.into_owned();
        document.version += 1;
        document.symbols = None;
        Ok(true)
    }

    fn open(&mut self, path: &Path) -> Result<()> {
        let is_changed = self.load(path)?;
        let is_open = self.open.iter().any(|v| v == path);
        if is_open && !is_changed {
            return Ok(());
        }
        let document = &self.documents[path];
        let (text, version, uri) = (&document.text, document.version, to_uri(path)?);
        if is_open {
            let params = json!({
                "textDocument": {"uri": uri, "version": version},
                "contentChanges": [{"text": text}],
            });
            self.client.notify("textDocument/didChange", params);
        } else {
            let language = self.language_of(path).context("Unknown language")?;
            let params = json!({"textDocument": {
                "uri": uri, "languageId": language, "version": version, "text": text,
            }});
            self.client.notify("textDocument/didOpen", params);
            self.open.push_back(path.to_path_buf());
        }
        self.client.expect_activity();
        if self.open.len() > MAX_OPEN
            && let Some(oldest) = self.open.front().cloned()
        {
            self.close(&oldest)?;
        }
        Ok(())
    }

    fn close(&mut self, path: &Path) -> Result<()> {
        if let Some(index) = self.open.iter().position(|v| v == path) {
            self.open.remove(index);
            let params = json!({"textDocument": {"uri": to_uri(path)?}});
            self.client.notify("textDocument/didClose", params);
        }
        Ok(())
    }

    pub fn has_calls(&self) -> bool {
        self.has_capability("callHierarchyProvider")
    }

    fn has_capability(&self, name: &str) -> bool {
        !matches!(self.capabilities[name], Value::Null | Value::Bool(false))
    }

    fn no_answer(&self, path: &Path) -> String {
        let path = path.strip_prefix(&self.root).unwrap_or(path);
        format!(
            "`{}` gives no answer about `{}`: this does not mean that there is nothing. Use \
             `run_read`",
            self.config.command,
            path.display()
        )
    }

    fn check_capability(&self, name: &str) -> Result<()> {
        if !self.has_capability(name) {
            bail!("`{}` does not support this", self.config.command);
        }
        Ok(())
    }

    pub fn symbols(&mut self, path: &Path, limit: &Limit) -> Result<Arc<Vec<Symbol>>> {
        self.check_capability("documentSymbolProvider")?;
        self.load(path)?;
        if let Some(symbols) = &self.documents[path].symbols {
            return Ok(symbols.clone());
        }
        self.open(path)?;
        let params = json!({"textDocument": {"uri": to_uri(path)?}});
        let response = self
            .client
            .request_answer("textDocument/documentSymbol", params, limit)?
            .with_context(|| self.no_answer(path))?;
        let document = self.documents.get_mut(path).context("Not loaded")?;
        let symbols = Arc::new(parse_symbols(&response, &document.text));
        // Asked again next time if there are none, in case the server was not ready.
        document.symbols = Some(symbols.clone()).filter(|v| !v.is_empty());
        Ok(symbols)
    }

    /// What questions about the whole project start with.
    fn locate(&mut self, path: &Path, symbol: &Symbol, limit: &Limit) -> Result<Value> {
        self.open(path)?;
        let command = &self.config.command;
        self.client.wait_until_ready(limit, || {
            let message = format!("  {WORKING} waiting for `{command}` to read the project");
            crate::domain::ui_port::note(crate::domain::ui_port::Kind::Dim, &message);
        })?;
        Ok(json!({
            "textDocument": {"uri": to_uri(path)?},
            "position": symbol.position(),
        }))
    }

    /// Returns a `WorkspaceEdit`, not applied.
    pub fn rename(
        &mut self,
        path: &Path,
        symbol: &Symbol,
        new_name: &str,
        limit: &Limit,
    ) -> Result<Value> {
        self.check_capability("renameProvider")?;
        let mut params = self.locate(path, symbol, limit)?;
        params["newName"] = new_name.into();
        self.client
            .request_answer("textDocument/rename", params, limit)?
            .with_context(|| self.no_answer(path))
    }

    /// The calls in the project, and how many are outside.
    pub fn calls(
        &mut self,
        path: &Path,
        symbol: &Symbol,
        direction: Direction,
        limit: &Limit,
    ) -> Result<(Vec<Call>, usize)> {
        let params = self.locate(path, symbol, limit)?;
        let items =
            self.client
                .request_answer("textDocument/prepareCallHierarchy", params, limit)?;
        let items = items.as_ref().and_then(|v| v.as_array());
        let items = items.filter(|v| !v.is_empty());
        let items = items.with_context(|| {
            format!("`{}` is not a function: use `find_references`", symbol.name)
        })?;
        let (method, other_end) = match direction {
            Direction::Incoming => ("callHierarchy/incomingCalls", "from"),
            Direction::Outgoing => ("callHierarchy/outgoingCalls", "to"),
        };
        let mut calls = vec![];
        let mut outside = 0;
        for item in items {
            let response = self.client.request(method, json!({"item": item}), limit)?;
            self.collect_call_items(&response, other_end, &mut calls, &mut outside);
        }
        calls.sort_by(|a, b| (&a.file, a.name_line).cmp(&(&b.file, b.name_line)));
        Ok((calls, outside))
    }

    fn collect_call_items(
        &self,
        response: &Value,
        other_end: &str,
        calls: &mut Vec<Call>,
        outside: &mut usize,
    ) {
        for call in response.as_array().into_iter().flatten() {
            let other = &call[other_end];
            let line = |range: &Value| range["start"]["line"].as_u64().map(|v| v as usize);
            let file = other["uri"].as_str().and_then(to_path);
            let Some((file, name_line)) = file.zip(line(&other["selectionRange"])) else {
                continue;
            };
            if !file.starts_with(&self.root) {
                *outside += 1;
                continue;
            }
            let ranges = call["fromRanges"].as_array().into_iter().flatten();
            let mut lines: Vec<usize> = ranges.filter_map(line).collect();
            lines.sort();
            lines.dedup();
            calls.push(Call {
                file,
                name: other["name"].as_str().unwrap_or_default().to_string(),
                name_line,
                lines,
            });
        }
    }

    /// The places that use the symbol, sorted, and how many are outside the project.
    pub fn references(
        &mut self,
        path: &Path,
        symbol: &Symbol,
        limit: &Limit,
    ) -> Result<(Vec<Place>, usize)> {
        self.check_capability("referencesProvider")?;
        let mut params = self.locate(path, symbol, limit)?;
        params["context"] = json!({"includeDeclaration": false});
        let response = self
            .client
            .request_answer("textDocument/references", params, limit)?
            .with_context(|| self.no_answer(path))?;
        let mut places = vec![];
        let mut outside = 0;
        for location in response.as_array().into_iter().flatten() {
            let file = location["uri"].as_str().and_then(to_path);
            let line = location["range"]["start"]["line"].as_u64();
            let Some((file, line)) = file.zip(line) else {
                continue;
            };
            let line = line as usize;
            if !file.starts_with(&self.root) {
                outside += 1;
            } else if (file.as_path(), line) != (path, symbol.name_line) {
                places.push(Place { file, line });
            }
        }
        places.sort();
        places.dedup();
        Ok((places, outside))
    }
}

/// When each file of the project last changed, without those that Git ignores.
fn read_stamps(root: &Path) -> Result<Stamps> {
    let args = ["ls-files", "-z", "-co", "--exclude-standard"];
    let files = git_files(root, &args)?;
    let stamp = |path: PathBuf| {
        let meta = fs::metadata(&path).ok().filter(|v| v.is_file())?;
        Some((path, (meta.modified().ok()?, meta.len())))
    };
    Ok(files.into_iter().filter_map(stamp).collect())
}

/// Runs a Git command that lists files with `-z`.
pub fn git_files(root: &Path, args: &[&str]) -> Result<Vec<PathBuf>> {
    let output = reading_git(root, args, false)?
        .output()
        .context("Unable to run `git`")?;
    // `git grep` fails without a message when it finds nothing.
    if !output.status.success() && !output.stderr.is_empty() {
        let error = String::from_utf8_lossy(&output.stderr);
        bail!("`git {}` failed: {}", args[0], error.trim());
    }
    let files = String::from_utf8_lossy(&output.stdout);
    let files = files.split('\0').filter(|v| !v.is_empty());
    Ok(files.map(|v| root.join(v)).collect())
}

fn to_uri(path: &Path) -> Result<String> {
    let uri = Url::from_file_path(path).map_err(|_| anyhow!("{path:?} is not absolute"))?;
    Ok(uri.into())
}

pub fn to_path(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

/// The path as it comes back from a server, so that both can be compared. On Windows,
/// `canonicalize` adds a prefix that URIs do not have.
pub fn real_path(path: &Path) -> Result<PathBuf> {
    let path = path.canonicalize()?;
    to_path(&to_uri(&path)?).with_context(|| format!("{path:?} has no URI"))
}
