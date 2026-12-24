use super::client::Limit;
use super::rename::Rename;
use super::server::{Direction, LanguageServer, Place, git_files, real_path};
use super::symbols::{Query, Symbol};
use crate::base::AbortSignal;
use crate::domain::client::FunctionDeclaration;
use crate::domain::config::settings::{HarnessSettings, LanguageServerConfig, Settings};
use crate::domain::tools::truncate_tool_output_with;
use crate::infra::tools::command_runner::run_cancellable;
use crate::infra::tools::dotfiles;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const CODE_TOOLS: [&str; 5] = [
    "outline_file",
    "find_symbol",
    "find_references",
    "trace_calls",
    "rename_symbol",
];

const MAX_SEARCHED_FILES: usize = 100;
const MAX_LISTED: usize = 20;
/// Beyond these, only the functions and the line numbers are given.
const MAX_REFERENCES_WITH_CODE: usize = 60;
const MAX_LINE_CHARS: usize = 160;

/// Those of the running agent of each lane, which stop with its session: they can take
/// gigabytes. An agent of one lane that ends does not stop those of the other lanes.
static SERVERS: [Mutex<Vec<LanguageServer>>; crate::infra::tools::slot::SLOT_COUNT] =
    [Mutex::new(vec![]), Mutex::new(vec![]), Mutex::new(vec![])];

fn running_servers() -> MutexGuard<'static, Vec<LanguageServer>> {
    let lane = crate::infra::tools::slot::current_slot();
    SERVERS[lane].lock().unwrap_or_else(|err| err.into_inner())
}

pub fn is_code_tool(name: &str) -> bool {
    CODE_TOOLS.contains(&name)
}

/// Held while an agent runs. Its servers start when it first needs them.
pub struct ServersGuard;

impl Drop for ServersGuard {
    fn drop(&mut self) {
        running_servers().clear();
    }
}

/// Whether any language server is configured for a file extension present in `root`.
pub fn has_configured_language_servers(settings: &HarnessSettings, root: &Path) -> bool {
    !matching_language_extensions(settings, root).is_empty()
}

/// Configured language-server extensions that actually exist in `root` (ignoring dotfiles).
pub fn matching_language_extensions(settings: &HarnessSettings, root: &Path) -> Vec<String> {
    let configured: BTreeSet<String> = settings
        .language_servers
        .iter()
        .flat_map(|v| v.languages.keys())
        .filter(|v| !v.is_empty())
        .cloned()
        .collect();
    if configured.is_empty() || !root.is_dir() {
        return vec![];
    }
    let mut matched = BTreeSet::new();
    let mut record = |path: &Path| {
        if dotfiles::is_blacklisted(root, path) {
            return false;
        }
        if let Some(ext) = path.extension().and_then(|v| v.to_str())
            && configured.contains(ext)
        {
            matched.insert(ext.to_string());
        }
        matched.len() == configured.len()
    };
    if root.join(".git").exists()
        && let Ok(files) = git_files(
            root,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )
    {
        for file in files {
            if record(&file) {
                break;
            }
        }
        return matched.into_iter().collect();
    }
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    const MAX_WALK_ENTRIES: usize = 20_000;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_WALK_ENTRIES {
                return matched.into_iter().collect();
            }
            let path = entry.path();
            if dotfiles::is_blacklisted(root, &path) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir()
                && !matches!(
                    entry.file_name().to_str(),
                    Some("target" | "node_modules" | "__pycache__" | "dist" | "build")
                )
            {
                stack.push(path);
            } else if kind.is_file() && record(&path) {
                return matched.into_iter().collect();
            }
        }
    }
    matched.into_iter().collect()
}

/// Only offers the tools that can work in `root`, and puts the allowed extensions first.
pub fn describe_code_tools(
    functions: &mut Vec<FunctionDeclaration>,
    settings: &HarnessSettings,
    root: &Path,
) {
    let matched = matching_language_extensions(settings, root);
    if matched.is_empty() {
        functions.retain(|v| !is_code_tool(&v.name));
        return;
    }
    let extensions: Vec<String> = matched.iter().map(|v| format!(".{v}")).collect();
    let extensions = extensions.join(", ");
    let finds_symbols = functions.iter().any(|v| v.name == "find_symbol");
    for function in functions {
        match function.name.as_str() {
            "run_read" if finds_symbols => {
                function.description = format!(
                    "{} In {extensions} files, use `find_symbol`, `find_references` and \
                     `outline_file` first to know what to read, then read only those lines.",
                    function.description.trim_end()
                );
            }
            name if is_code_tool(name) => {
                function.description = format!(
                    "For {extensions} files only. {}",
                    function.description.trim()
                );
            }
            _ => continue,
        };
    }
}

pub async fn eval_code_tool(
    settings: &Settings,
    root: &Path,
    name: &str,
    arguments: &Value,
    abort_signal: Option<AbortSignal>,
) -> Result<Value> {
    let max_chars = settings.tools.read().max_tool_output_chars;
    let (name, arguments) = (name.to_string(), arguments.clone());
    let output = with_reader(settings, root, abort_signal, move |reader| {
        reader.eval(&name, &arguments)
    })
    .await?;
    Ok(json!({"output": truncate_tool_output_with(output, max_chars)}))
}

/// What `rename_symbol` would change, for the user to accept.
pub async fn prepare_rename(
    settings: &Settings,
    root: &Path,
    arguments: &Value,
    abort_signal: Option<AbortSignal>,
) -> Result<Rename> {
    let arguments = arguments.clone();
    with_reader(settings, root, abort_signal, move |reader| {
        reader.prepare_rename(&arguments)
    })
    .await
}

async fn with_reader<T: Send + 'static>(
    settings: &Settings,
    root: &Path,
    abort_signal: Option<AbortSignal>,
    work: impl FnOnce(&mut CodeReader) -> Result<T> + Send + 'static,
) -> Result<T> {
    let (configs, timeout) = {
        let harness = settings.harness.read();
        let timeout = Duration::from_secs(harness.language_server_timeout_secs.max(1));
        (harness.language_servers.clone(), timeout)
    };
    if !configs.iter().any(|v| !v.languages.is_empty()) {
        bail!(
            "No language server is listed in `code.language_servers` (config.yaml): use `run_read`"
        );
    }
    let root = root.to_path_buf();
    run_cancellable(abort_signal, move |cancelled| {
        let limit = Limit {
            deadline: Instant::now() + timeout,
            cancelled,
        };
        let mut servers = running_servers();
        work(&mut CodeReader::new(&configs, &root, &mut servers, &limit)?)
    })
    .await
}

fn text<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    let value = arguments[key].as_str().map(str::trim);
    value.filter(|v| !v.is_empty())
}

struct Definition {
    file: PathBuf,
    symbol: Symbol,
}

/// One call of a tool.
struct CodeReader<'a> {
    configs: &'a [LanguageServerConfig],
    root: PathBuf,
    servers: &'a mut Vec<LanguageServer>,
    /// The servers that know the current state of the files.
    synced: Vec<bool>,
    limit: &'a Limit<'a>,
}

impl<'a> CodeReader<'a> {
    fn new(
        configs: &'a [LanguageServerConfig],
        root: &Path,
        servers: &'a mut Vec<LanguageServer>,
        limit: &'a Limit<'a>,
    ) -> Result<Self> {
        let root = real_path(root)?;
        servers.retain(|v| v.is_running() && v.root == root && configs.contains(&v.config));
        Ok(Self {
            configs,
            root,
            synced: vec![false; servers.len()],
            servers,
            limit,
        })
    }

    fn eval(&mut self, name: &str, arguments: &Value) -> Result<String> {
        if name == "outline_file" {
            let file = text(arguments, "file").context("Missing required parameter `file`")?;
            return self.outline(&self.project_file(file)?);
        }
        let (symbol, found) = self.search(arguments)?;
        if found.definitions.is_empty() {
            return Ok(self.describe_absence(symbol, &found));
        }
        if name == "find_symbol" {
            let with_code = arguments["with_code"].as_bool().unwrap_or_default();
            return self.describe_definitions(&found, with_code);
        }
        let [definition] = &found.definitions[..] else {
            return self.describe_choice(&found);
        };
        let output = match name {
            "find_references" => self.find_references(definition)?,
            "trace_calls" => {
                let direction = match text(arguments, "direction") {
                    Some("incoming") => Direction::Incoming,
                    Some("outgoing") => Direction::Outgoing,
                    _ => bail!("`direction` must be `incoming` or `outgoing`"),
                };
                self.trace_calls(definition, direction)?
            }
            _ => bail!("Unknown tool `{name}`"),
        };
        Ok(output + &found.warning())
    }

    fn prepare_rename(&mut self, arguments: &Value) -> Result<Rename> {
        let new_name = text(arguments, "new_name").context("Missing parameter `new_name`")?;
        let (symbol, found) = self.search(arguments)?;
        let definition = match &found.definitions[..] {
            [] => bail!("{}", self.describe_absence(symbol, &found)),
            [definition] => definition,
            _ => bail!("{}", self.describe_choice(&found)?),
        };
        let limit = self.limit;
        let server = self.server_for(&definition.file)?;
        let edit = server.rename(&definition.file, &definition.symbol, new_name, limit)?;
        let title = format!(
            "rename `{}` ({}) to `{new_name}`",
            definition.symbol.path(),
            self.relative(&definition.file)
        );
        let mut rename = Rename::new(title, &edit, &self.root)?;
        rename.unchanged = self.other_files_with(&definition.symbol, &rename.files())?;
        Ok(rename)
    }

    /// The symbols that `symbol`, `file` and `line` can mean.
    fn search<'b>(&mut self, arguments: &'b Value) -> Result<(&'b str, Found)> {
        let symbol = text(arguments, "symbol").context("Missing required parameter `symbol`")?;
        let file = text(arguments, "file")
            .map(|v| self.project_file(v))
            .transpose()?;
        let query = Query::parse(symbol).with_context(|| format!("`{symbol}` is not a name"))?;
        let mut found = self.find_definitions(&query, file)?;
        if let Some(line) = arguments["line"].as_u64() {
            let line = (line as usize).saturating_sub(1);
            found.definitions.retain(|v| v.symbol.contains(line));
        }
        Ok((symbol, found))
    }

    fn project_file(&self, file: &str) -> Result<PathBuf> {
        let path =
            real_path(&self.root.join(file)).with_context(|| format!("`{file}` cannot be read"))?;
        if !path.starts_with(&self.root) {
            bail!("`{file}` is outside the project");
        }
        if dotfiles::is_blacklisted(&self.root, &path) {
            bail!("`{file}` {}", dotfiles::REFUSED);
        }
        if !path.is_file() {
            bail!("`{file}` is not a file");
        }
        Ok(path)
    }

    fn relative(&self, path: &Path) -> String {
        let path = path.strip_prefix(&self.root).unwrap_or(path);
        path.to_string_lossy().replace('\\', "/")
    }

    fn config_for(&self, path: &Path) -> Option<&'a LanguageServerConfig> {
        let extension = path.extension()?.to_str()?;
        let mut configs = self.configs.iter();
        configs.find(|v| v.languages.contains_key(extension))
    }

    fn server_for(&mut self, path: &Path) -> Result<&mut LanguageServer> {
        let config = self.config_for(path).with_context(|| {
            let path = self.relative(path);
            format!("No language server is listed for `{path}`: use `run_read`")
        })?;
        let index = match self.servers.iter().position(|v| v.config == *config) {
            Some(index) => index,
            None => {
                let server = LanguageServer::start(config, &self.root, self.limit)?;
                self.servers.push(server);
                self.synced.push(false);
                self.servers.len() - 1
            }
        };
        if !self.synced[index] {
            self.servers[index].sync()?;
            self.synced[index] = true;
        }
        Ok(&mut self.servers[index])
    }

    fn symbols(&mut self, path: &Path) -> Result<std::sync::Arc<Vec<Symbol>>> {
        let limit = self.limit;
        self.server_for(path)?.symbols(path, limit)
    }

    fn outline(&mut self, file: &Path) -> Result<String> {
        let symbols = self.symbols(file)?;
        let lines = read_lines(file)?;
        let mut output = format!("{} ({} lines)\n", self.relative(file), lines.len());
        for symbol in symbols.iter().filter(|v| v.is_in_outline()) {
            let indent = "  ".repeat(symbol.parents.len());
            let code = line_of(&lines, symbol.name_line);
            let _ = writeln!(output, "{indent}{}  {code}", line_range(symbol));
        }
        Ok(output)
    }

    /// A search of the name gives the files to look into. Unlike the search of the servers,
    /// it works with all of them, finds all kinds of symbols and needs no index.
    fn find_definitions(&mut self, query: &Query, file: Option<PathBuf>) -> Result<Found> {
        let mut files = match file {
            Some(file) => vec![file],
            None => self.files_with(query.name)?,
        };
        let total = files.len();
        files.truncate(MAX_SEARCHED_FILES);
        let mut definitions = vec![];
        let mut problem = None;
        let mut failed: Vec<&LanguageServerConfig> = vec![];
        for file in &files {
            // Do not start it again for each file.
            if self.config_for(file).is_some_and(|v| failed.contains(&v)) {
                continue;
            }
            let symbols = match self.symbols(file) {
                Ok(symbols) => symbols,
                // The server of another language may still find it.
                Err(err) if self.limit.check()? => {
                    let config = self.config_for(file);
                    failed.extend(config.filter(|_| !is_config_running(self.servers, config)));
                    problem = Some(format!("{err:#}"));
                    continue;
                }
                Err(err) => return Err(err),
            };
            let path = self.relative(file);
            let matching = symbols
                .iter()
                .filter(|v| !v.is_local() && query.matches(v, &path));
            definitions.extend(matching.map(|symbol| Definition {
                file: file.clone(),
                symbol: symbol.clone(),
            }));
        }
        if let Some(problem) = &problem
            && definitions.is_empty()
        {
            bail!("{problem}");
        }
        Ok(Found {
            definitions,
            files,
            total,
            problem,
        })
    }

    fn files_with(&self, name: &str) -> Result<Vec<PathBuf>> {
        let extensions = self.configs.iter().flat_map(|v| v.languages.keys());
        let patterns: Vec<String> = extensions.map(|v| format!("*.{v}")).collect();
        let mut args = vec!["grep", "-zlwIF", "--untracked", "-e", name, "--"];
        args.extend(patterns.iter().map(String::as_str));
        let files = git_files(&self.root, &args)?;
        // Not through a link to a file outside the project.
        let can_be_read = |v: &PathBuf| {
            real_path(v).is_ok_and(|v| {
                v.starts_with(&self.root) && !dotfiles::is_blacklisted(&self.root, &v)
            })
        };
        Ok(files.into_iter().filter(can_be_read).collect())
    }

    fn describe_absence(&self, symbol: &str, found: &Found) -> String {
        let mut output = format!("No definition of `{symbol}` found.");
        if found.total == 0 {
            output += " Its name is in no file of the project that a language server reads.";
        } else {
            let files: Vec<String> = found.files.iter().map(|v| self.relative(v)).collect();
            let shown = files.len().min(MAX_LISTED);
            let _ = write!(
                output,
                " Looked into {} of the {} files with that name: {}. It may come from a \
                 dependency or a macro, or be a local variable.",
                files.len(),
                found.total,
                files[..shown].join(", ")
            );
        }
        output + &found.warning()
    }

    fn describe(&self, definition: &Definition, lines: &[String]) -> String {
        let symbol = &definition.symbol;
        format!(
            "{}:{}  {}\n  {}\n",
            self.relative(&definition.file),
            line_range(symbol),
            symbol.path(),
            line_of(lines, symbol.name_line)
        )
    }

    fn describe_definitions(&self, found: &Found, with_code: bool) -> Result<String> {
        let mut output = String::new();
        for definition in found.definitions.iter().take(MAX_LISTED) {
            let lines = read_lines(&definition.file)?;
            output += &self.describe(definition, &lines);
            if with_code {
                append_symbol_code(&mut output, &lines, &definition.symbol);
            }
        }
        let count = found.definitions.len();
        if count > MAX_LISTED {
            let _ = writeln!(output, "... and {} more", count - MAX_LISTED);
        }
        Ok(output + &found.warning())
    }

    /// A server that does not know all the files finds nothing in them, and does not say so.
    fn describe_doubt(&self, definition: &Definition) -> Result<String> {
        let files = self.other_files_with(&definition.symbol, &[definition.file.as_path()])?;
        if files.is_empty() {
            return Ok(String::new());
        }
        Ok(format!(
            "This may be wrong, as the name is also in {}: check with `run_read`.\n",
            files.join(", ")
        ))
    }

    fn other_files_with(&self, symbol: &Symbol, known: &[&Path]) -> Result<Vec<String>> {
        let Some(name) = symbol.simple_name() else {
            return Ok(vec![]);
        };
        let files = self.files_with(name)?;
        let others = files.iter().filter(|v| !known.contains(&v.as_path()));
        Ok(others.take(MAX_LISTED).map(|v| self.relative(v)).collect())
    }

    fn describe_choice(&self, found: &Found) -> Result<String> {
        Ok(format!(
            "Several symbols have this name. Call again with the one you mean, as \
             `Type::name`, or with its `file` and `line`:\n{}",
            self.describe_definitions(found, false)?
        ))
    }

    fn trace_calls(&mut self, definition: &Definition, direction: Direction) -> Result<String> {
        let (file, limit) = (&definition.file, self.limit);
        let server = self.server_for(file)?;
        if !server.has_calls() {
            let command = server.config.command.clone();
            if direction == Direction::Outgoing {
                bail!(
                    "`{command}` cannot list what a function calls: read its code, with \
                     `find_symbol` and `with_code`"
                );
            }
            let references = self.find_references(definition)?;
            return Ok(format!(
                "`{command}` cannot list calls. All uses instead:\n\n{references}"
            ));
        }
        let (mut calls, outside) = server.calls(file, &definition.symbol, direction, limit)?;
        calls.retain(|v| !dotfiles::is_blacklisted(&self.root, &v.file));
        let mut output = self.describe(definition, &read_lines(file)?);
        let _ = writeln!(
            output,
            "\n{}: {}",
            match direction {
                Direction::Incoming => "Functions that call it",
                Direction::Outgoing => "Functions it calls",
            },
            calls.len()
        );
        if outside > 0 {
            let _ = writeln!(output, "Outside the project, left out: {outside}");
        }
        if direction == Direction::Incoming && calls.is_empty() {
            output += &self.describe_doubt(definition)?;
        }
        for call in calls {
            // With the range and the type that a call does not give.
            let symbols = self.symbols(&call.file).unwrap_or_default();
            let symbol = symbols.iter().find(|v| v.name_line == call.name_line);
            let file = self.relative(&call.file);
            let _ = match symbol {
                Some(v) => write!(output, "\n{file}:{}  {}", line_range(v), v.path()),
                None => write!(output, "\n{file}:{}  {}", call.name_line + 1, call.name),
            };
            let code = line_of(&read_lines(&call.file)?, call.name_line);
            let lines: Vec<String> = call.lines.iter().map(|v| (v + 1).to_string()).collect();
            let _ = writeln!(output, "\n  {code}\n  called on line {}", lines.join(", "));
        }
        Ok(output)
    }

    fn find_references(&mut self, definition: &Definition) -> Result<String> {
        let limit = self.limit;
        let server = self.server_for(&definition.file)?;
        let (mut places, outside) =
            server.references(&definition.file, &definition.symbol, limit)?;
        places.retain(|v| !dotfiles::is_blacklisted(&self.root, &v.file));
        let mut output = self.describe(definition, &read_lines(&definition.file)?);

        let count = places.len();
        let mut files: BTreeMap<PathBuf, Vec<Place>> = BTreeMap::new();
        for place in places {
            files.entry(place.file.clone()).or_default().push(place);
        }
        let _ = writeln!(output, "\nUses: {count}, in {} file(s)", files.len());
        if outside > 0 {
            let _ = writeln!(output, "Uses outside the project: {outside}");
        }
        if count == 0 {
            output += &self.describe_doubt(definition)?;
        }
        for (file, places) in files {
            let _ = writeln!(output, "\n{}", self.relative(&file));
            let lines = read_lines(&file)?;
            // Without its symbols, such as for another language, the lines are still useful.
            let symbols = self.symbols(&file).unwrap_or_default();
            let mut groups: Vec<(Option<&Symbol>, Vec<usize>)> = vec![];
            for place in places {
                // The last one that contains it is the innermost.
                let around = symbols
                    .iter()
                    .rfind(|v| v.is_in_outline() && v.contains(place.line));
                match groups.last_mut() {
                    Some((last, lines)) if *last == around => lines.push(place.line),
                    _ => groups.push((around, vec![place.line])),
                }
            }
            for (around, used) in groups {
                write_reference_group(&mut output, around, &used, &lines, count);
            }
        }
        Ok(output)
    }
}

fn is_config_running(servers: &[LanguageServer], config: Option<&LanguageServerConfig>) -> bool {
    servers
        .iter()
        .any(|v| v.is_running() && config == Some(&v.config))
}

fn append_symbol_code(output: &mut String, lines: &[String], symbol: &Symbol) {
    let code = lines.iter().enumerate().take(symbol.end + 1);
    for (i, line) in code.skip(symbol.start) {
        let _ = writeln!(output, "{:>5}  {line}", i + 1);
    }
}

fn write_reference_group(
    output: &mut String,
    around: Option<&Symbol>,
    used: &[usize],
    lines: &[String],
    count: usize,
) {
    match around {
        Some(v) => {
            let _ = write!(output, "  in {} ({})", v.path(), line_range(v));
        }
        None => *output += "  at the top level",
    }
    if count > MAX_REFERENCES_WITH_CODE {
        let used: Vec<String> = used.iter().map(|v| (v + 1).to_string()).collect();
        let _ = writeln!(output, ": {}", used.join(", "));
        return;
    }
    *output += "\n";
    for line in used {
        let _ = writeln!(output, "    {}: {}", line + 1, line_of(lines, *line));
    }
}

struct Found {
    definitions: Vec<Definition>,
    /// Those that were looked into, out of `total`.
    files: Vec<PathBuf>,
    total: usize,
    problem: Option<String>,
}

impl Found {
    /// What makes the answer incomplete, if anything.
    fn warning(&self) -> String {
        let mut warning = String::new();
        if self.total > self.files.len() {
            let _ = write!(
                warning,
                "\nIncomplete: only {} of the {} files with this name were looked into. Give \
                 `file` to choose.",
                self.files.len(),
                self.total
            );
        }
        if let Some(problem) = &self.problem {
            let _ = write!(warning, "\nIncomplete: {problem}");
        }
        warning
    }
}

fn read_lines(path: &Path) -> Result<Vec<String>> {
    let bytes = std::fs::read(path).with_context(|| format!("Unable to read {path:?}"))?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.lines().map(str::to_string).collect())
}

fn line_range(symbol: &Symbol) -> String {
    format!("{}-{}", symbol.start + 1, symbol.end + 1)
}

fn line_of(lines: &[String], index: usize) -> String {
    let line = lines.get(index).map_or("", |v| v.trim());
    match line.char_indices().nth(MAX_LINE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{describe_code_tools, is_code_tool};
    use crate::domain::client::{FunctionDeclaration, JsonSchema};
    use crate::domain::config::settings::{HarnessSettings, LanguageServerConfig};

    use serde_json::Value;

    fn decl(name: &str) -> FunctionDeclaration {
        FunctionDeclaration {
            name: name.to_string(),
            description: format!("{name} tool."),
            parameters: JsonSchema::default(),
        }
    }

    fn python(command: &str, options: Value) -> LanguageServerConfig {
        LanguageServerConfig {
            command: command.to_string(),
            languages: [("py".to_string(), "python".to_string())].into(),
            initialization_options: options,
        }
    }

    #[test]
    fn the_tools_are_only_offered_with_a_language_server() {
        let dir = std::env::temp_dir().join(format!("penpen-lsp-filter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let rs_only = dir.join("rs_only");
        let with_py = dir.join("with_py");
        std::fs::create_dir_all(&rs_only).unwrap();
        std::fs::create_dir_all(&with_py).unwrap();
        std::fs::write(rs_only.join("main.rs"), "fn main() {}").unwrap();
        std::fs::write(with_py.join("app.py"), "def main(): pass").unwrap();

        let mut settings = HarnessSettings::default();
        let all: Vec<FunctionDeclaration> = [
            "run_read",
            "outline_file",
            "find_symbol",
            "trace_calls",
            "rename_symbol",
        ]
        .into_iter()
        .map(decl)
        .collect();
        let mut functions = all.clone();
        describe_code_tools(&mut functions, &settings, &with_py);
        assert!(!functions.iter().any(|v| is_code_tool(&v.name)));
        let description = |functions: &[FunctionDeclaration], name: &str| {
            let function = functions.iter().find(|v| v.name == name).unwrap();
            function.description.clone()
        };
        let unchanged = description(&all, "run_read");
        assert_eq!(description(&functions, "run_read"), unchanged);

        settings.language_servers = vec![LanguageServerConfig {
            command: "pylsp".into(),
            languages: Default::default(),
            initialization_options: Value::Null,
        }];
        let mut functions = all.clone();
        describe_code_tools(&mut functions, &settings, &with_py);
        assert!(!functions.iter().any(|v| is_code_tool(&v.name)));

        // Configured for Python, but the project only has Rust files: tools must be hidden.
        settings.language_servers = vec![python("pylsp", Value::Null)];
        let mut functions = all.clone();
        describe_code_tools(&mut functions, &settings, &rs_only);
        assert!(!functions.iter().any(|v| is_code_tool(&v.name)));
        assert_eq!(description(&functions, "run_read"), unchanged);

        // Configured for Python and the project contains a `.py` file: tools are offered
        // with the extension restriction at the front of each code tool description.
        let mut functions = all.clone();
        describe_code_tools(&mut functions, &settings, &with_py);
        assert_eq!(functions.len(), all.len());
        for name in ["outline_file", "trace_calls"] {
            assert!(
                description(&functions, name).starts_with("For .py files only."),
                "{name}: {}",
                description(&functions, name)
            );
        }
        assert!(description(&functions, "run_read").contains(".py files"));

        // An agent without `find_symbol` is not told to use it.
        let mut functions = vec![decl("run_read"), decl("rename_symbol")];
        describe_code_tools(&mut functions, &settings, &with_py);
        assert!(description(&functions, "rename_symbol").starts_with("For .py files only."));
        assert_eq!(description(&functions, "run_read"), unchanged);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    mod with_a_server {
        use super::super::super::client::Limit;
        use super::super::super::server::LanguageServer;
        use super::super::{CodeReader, Value, json};
        use super::python;
        use crate::domain::config::settings::LanguageServerConfig;

        use anyhow::Result;

        use std::fs;
        use std::path::PathBuf;
        use std::process::Command;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        const FAKE_SERVER: &str = include_str!("fake_server.py");

        struct Project {
            dir: PathBuf,
            config: LanguageServerConfig,
            servers: Vec<LanguageServer>,
            timeout: Duration,
            cancelled: AtomicBool,
        }

        impl Project {
            /// The server takes `indexing_secs` to read the project.
            fn new(tag: &str, indexing_secs: f64) -> Self {
                let id = std::process::id();
                let base = std::env::temp_dir().join(format!("penpen-lsp-{tag}-{id}"));
                let _ = fs::remove_dir_all(&base);
                let dir = base.join("project");
                fs::create_dir_all(&dir).unwrap();
                fs::write(base.join("server.py"), FAKE_SERVER).unwrap();
                let git = Command::new("git").arg("init").current_dir(&dir).output();
                assert!(git.unwrap().status.success());
                let command = format!("python3 '{}'", base.join("server.py").display());
                let project = Self {
                    dir,
                    config: python(
                        &command,
                        json!({"indexing_secs": indexing_secs, "has_calls": true}),
                    ),
                    servers: vec![],
                    timeout: Duration::from_secs(20),
                    cancelled: AtomicBool::new(false),
                };
                project.write("a.py", "def hello():\n    pass\n");
                project.write("b.py", "x = 1\ndef main():\n    hello()\n");
                project
            }

            fn write(&self, file: &str, text: &str) {
                fs::write(self.dir.join(file), text).unwrap();
            }

            fn call(&mut self, name: &str, arguments: Value) -> Result<String> {
                let limit = Limit {
                    deadline: Instant::now() + self.timeout,
                    cancelled: &self.cancelled,
                };
                let configs = [self.config.clone()];
                CodeReader::new(&configs, &self.dir, &mut self.servers, &limit)?
                    .eval(name, &arguments)
            }

            fn references(&mut self) -> Result<String> {
                self.call("find_references", json!({"symbol": "hello"}))
            }
        }

        impl Drop for Project {
            fn drop(&mut self) {
                self.servers.clear();
                let _ = fs::remove_dir_all(self.dir.parent().unwrap());
            }
        }

        #[test]
        fn references_wait_for_the_index_and_follow_the_files() {
            let mut project = Project::new("fresh", 1.5);
            let output = project.references().unwrap();
            assert!(output.contains("a.py:1-2  hello"), "{output}");
            assert!(output.contains("Uses: 1, in 1 file(s)"), "{output}");
            assert!(
                output.contains("b.py\n  in main (2-3)\n    3: hello()"),
                "{output}"
            );

            project.write("b.py", "def main():\n    pass\n");
            project.write("c.py", "def other():\n    return hello()\n");
            let output = project.references().unwrap();
            assert!(output.contains("Uses: 1, in 1 file(s)"), "{output}");
            assert!(output.contains("c.py\n  in other (1-2)"), "{output}");

            fs::remove_file(project.dir.join("c.py")).unwrap();
            let output = project.references().unwrap();
            assert!(output.contains("Uses: 0"), "{output}");
            // The same one all along.
            assert_eq!(project.servers.len(), 1);
        }

        #[test]
        fn definitions_do_not_wait_for_the_index() {
            let mut project = Project::new("definitions", 60.0);
            let arguments = json!({"symbol": "a.hello", "with_code": true});
            let output = project.call("find_symbol", arguments).unwrap();
            assert!(output.contains("    2      pass"), "{output}");
            let output = project.call("outline_file", json!({"file": "b.py"}));
            assert_eq!(output.unwrap(), "b.py (3 lines)\n2-3  def main():\n");

            project.write("c.py", "def hello():\n    pass\n");
            let output = project.references().unwrap();
            assert!(output.starts_with("Several symbols"), "{output}");
            assert!(output.contains("c.py:1-2"), "{output}");

            let missing = json!({"symbol": "nowhere"});
            let output = project.call("find_symbol", missing).unwrap();
            assert!(output.contains("is in no file"), "{output}");
        }

        fn trace(project: &mut Project, direction: &str) -> Result<String> {
            let arguments = json!({"symbol": "main", "direction": direction});
            project.call("trace_calls", arguments)
        }

        #[test]
        fn calls_are_followed_both_ways() {
            let mut project = Project::new("calls", 0.5);
            project.write("c.py", "def start():\n    main()\n    main()\n");
            let output = trace(&mut project, "outgoing").unwrap();
            assert!(output.contains("Functions it calls: 1"), "{output}");
            assert!(
                output.contains("a.py:1-2  hello\n  def hello():\n  called on line 3"),
                "{output}"
            );
            let output = trace(&mut project, "incoming").unwrap();
            assert!(output.contains("Functions that call it: 1"), "{output}");
            assert!(output.contains("c.py:1-3  start"), "{output}");
            assert!(output.contains("called on line 2, 3"), "{output}");
            assert!(trace(&mut project, "sideways").is_err());
        }

        #[test]
        fn a_server_without_calls_gives_uses_instead() {
            let mut project = Project::new("no-calls", 0.0);
            project.config.initialization_options["has_calls"] = false.into();
            project.write("c.py", "def start():\n    main()\n");
            let output = trace(&mut project, "incoming").unwrap();
            assert!(output.contains("cannot list calls"), "{output}");
            assert!(output.contains("in start (1-2)"), "{output}");
            let error = trace(&mut project, "outgoing").unwrap_err().to_string();
            assert!(error.contains("with_code"), "{error}");
        }

        #[test]
        fn a_rename_is_shown_before_it_is_written() {
            let mut project = Project::new("rename", 0.0);
            let limit = Limit {
                deadline: Instant::now() + project.timeout,
                cancelled: &project.cancelled,
            };
            let configs = [project.config.clone()];
            let mut reader =
                CodeReader::new(&configs, &project.dir, &mut project.servers, &limit).unwrap();
            let arguments = json!({"symbol": "hello", "new_name": "greet"});
            let rename = reader.prepare_rename(&arguments).unwrap();
            let text = rename.describe();
            assert!(text.contains("a.py: 1\n  b.py: 1"), "{text}");
            let read = |file: &str| fs::read_to_string(project.dir.join(file)).unwrap();
            assert!(read("a.py").contains("hello"));
            rename.apply().unwrap();
            assert_eq!(read("a.py"), "def greet():\n    pass\n");
            assert_eq!(read("b.py"), "x = 1\ndef main():\n    greet()\n");
        }

        #[test]
        fn a_project_that_the_server_cannot_load_is_an_error() {
            let mut project = Project::new("not-loaded", 0.0);
            project.config.initialization_options["problem"] = "no Cargo.toml".into();
            let references = project.references();
            let calls = trace(&mut project, "incoming");
            for result in [references, calls] {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("no Cargo.toml"), "{error}");
            }
            // These only need the file itself.
            let output = project.call("outline_file", json!({"file": "b.py"}));
            assert!(output.unwrap().contains("def main()"));
        }

        #[test]
        fn no_use_is_doubtful_when_the_name_is_elsewhere() {
            let mut project = Project::new("blind", 0.0);
            project.config.initialization_options["is_blind"] = true.into();
            let output = project.references().unwrap();
            assert!(output.contains("Uses: 0"), "{output}");
            assert!(output.contains("name is also in b.py"), "{output}");
            project.write("b.py", "def main():\n    pass\n");
            let output = project.references().unwrap();
            assert!(!output.contains("name is also in"), "{output}");
        }

        /// An incomplete answer would look like a small scope.
        #[test]
        fn an_index_that_takes_too_long_is_an_error() {
            let mut project = Project::new("slow", 60.0);
            project.timeout = Duration::from_secs(3);
            let error = project.references().unwrap_err().to_string();
            assert!(error.contains("still indexing"), "{error}");
            assert!(project.servers[0].is_running(), "it must go on indexing");
        }

        #[test]
        fn waiting_stops_when_the_user_interrupts() {
            let mut project = Project::new("interrupted", 60.0);
            project.cancelled.store(true, Ordering::SeqCst);
            let start = Instant::now();
            let error = project.references().unwrap_err().to_string();
            assert!(error.contains("Interrupted"), "{error}");
            assert!(start.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn a_server_that_fails_says_why() {
            let mut project = Project::new("broken", 0.0);
            for (command, expected) in [
                ("penpen-no-such-server", "is not installed"),
                ("sh -c 'echo bad setup >&2; exit 3'", "bad setup"),
            ] {
                project.config.command = command.to_string();
                let error = project.references().unwrap_err().to_string();
                assert!(error.contains(expected), "{error}");
            }
        }

        #[test]
        fn files_outside_the_project_are_refused() {
            let mut project = Project::new("outside", 0.0);
            let outside = project.dir.join("link.py");
            std::os::unix::fs::symlink("../server.py", outside).unwrap();
            for file in ["../server.py", "/etc/passwd", "link.py"] {
                let error = project.call("outline_file", json!({"file": file}));
                let error = error.unwrap_err().to_string();
                assert!(error.contains("outside the project"), "{error}");
            }
            let output = project.call("find_symbol", json!({"symbol": "read_message"}));
            assert!(output.unwrap().contains("No definition"));
        }
    }
}
