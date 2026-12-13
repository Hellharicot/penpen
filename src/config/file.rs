//! The on-disk schema of `config.yaml`: flat, so parse errors keep exact locations.
use crate::config::env::{read_env_bool, read_env_value};
use crate::config::providers::ProviderEntry;
use crate::config::settings::{
    DEFAULT_ACTIVITY_LOG, DEFAULT_ACTIVITY_LOG_MAX_LINES, DEFAULT_COMPRESS_KEEP_LAST,
    DEFAULT_COMPRESS_MERGE, DEFAULT_COMPRESS_THRESHOLD, DEFAULT_LANGUAGE_SERVER_TIMEOUT_SECS,
    DEFAULT_MAX_ROUNDS,
    DEFAULT_MAX_TOOL_OUTPUT_CHARS,
    DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST,
    DEFAULT_ORACLE_TIMEOUT_SECS, DEFAULT_SYSTEM_PROMPT_DATE,
    DisplaySettings, HarnessSettings, LanguageServerConfig, ModelDefaults, ProviderSettings,
    RagSettings, ReplSettings, RunFlags, ServeSettings, SessionSettings, Settings, ToolSettings,
};
use crate::utils::{IS_STDOUT_TERMINAL, NO_COLOR, get_env_name};

use anyhow::{Context, Result, bail};
use parking_lot::RwLock;
use serde::Deserialize;
use serde_json::json;
use terminal_colorsaurus::{ColorScheme, QueryOptions, color_scheme};

use std::collections::HashMap;
use std::env;
use std::fs::read_to_string;
use std::path::Path;
use std::sync::{Arc, OnceLock};

pub(crate) const CLIENTS_FIELD: &str = "clients";

/// Terminal dark/light theme detected once at startup via OSC color queries.
/// Reused by hot reloads so the background watcher never talks to the terminal
/// while `reedline` owns stdin/stdout.
static DETECTED_TERMINAL_THEME: OnceLock<Option<&'static str>> = OnceLock::new();

#[derive(Debug, Deserialize)]
#[serde(default)]
pub(crate) struct ConfigFile {
    pub chat_model: String,
    pub code_model: Option<String>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    dry_run: bool,
    stream: bool,
    save: bool,
    keybindings: String,
    editor: Option<String>,
    pub wrap: Option<String>,
    wrap_code: bool,
    function_calling: bool,
    pub use_tools: Option<String>,
    repl_prelude: Option<String>,
    cmd_prelude: Option<String>,
    agent_prelude: Option<String>,
    save_session: Option<bool>,
    compress_threshold: usize,
    compress_keep_last: usize,
    compress_model: Option<String>,
    summarize_prompt: Option<String>,
    compress_merge: bool,
    merge_prompt: Option<String>,
    rag_embedding_model: Option<String>,
    rag_reranker_model: Option<String>,
    rag_top_k: usize,
    rag_chunk_size: Option<usize>,
    rag_chunk_overlap: Option<usize>,
    rag_template: Option<String>,
    document_loaders: HashMap<String, String>,
    highlight: bool,
    show_thinking: bool,
    theme: Option<String>,
    tool_color: Option<String>,
    left_prompt: Option<String>,
    right_prompt: Option<String>,
    serve_addr: Option<String>,
    user_agent: Option<String>,
    save_shell_history: bool,
    sync_models_url: Option<String>,
    clients: Vec<ProviderEntry>,
    read_commands: Vec<String>,
    test_commands: Vec<String>,
    oracle_timeout_secs: u64,
    language_servers: Vec<LanguageServerConfig>,
    language_server_timeout_secs: u64,
    max_tool_output_chars: usize,
    tool_output_mask_keep_last: usize,
    max_rounds: i64,
    activity_log: bool,
    activity_log_max_lines: usize,
    system_prompt_date: bool,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            chat_model: Default::default(),
            code_model: None,
            temperature: None,
            top_p: None,
            dry_run: false,
            stream: true,
            save: false,
            keybindings: "emacs".into(),
            editor: None,
            wrap: None,
            wrap_code: false,
            function_calling: true,
            use_tools: None,
            repl_prelude: None,
            cmd_prelude: None,
            agent_prelude: None,
            save_session: None,
            compress_threshold: DEFAULT_COMPRESS_THRESHOLD,
            compress_keep_last: DEFAULT_COMPRESS_KEEP_LAST,
            compress_model: None,
            summarize_prompt: None,
            compress_merge: DEFAULT_COMPRESS_MERGE,
            merge_prompt: None,
            rag_embedding_model: None,
            rag_reranker_model: None,
            rag_top_k: 5,
            rag_chunk_size: None,
            rag_chunk_overlap: None,
            rag_template: None,
            document_loaders: Default::default(),
            highlight: true,
            show_thinking: true,
            theme: None,
            tool_color: None,
            left_prompt: None,
            right_prompt: None,
            serve_addr: None,
            user_agent: None,
            save_shell_history: true,
            sync_models_url: None,
            clients: vec![],
            read_commands: vec![],
            test_commands: vec![],
            oracle_timeout_secs: DEFAULT_ORACLE_TIMEOUT_SECS,
            language_servers: vec![],
            language_server_timeout_secs: DEFAULT_LANGUAGE_SERVER_TIMEOUT_SECS,
            max_tool_output_chars: DEFAULT_MAX_TOOL_OUTPUT_CHARS,
            tool_output_mask_keep_last: DEFAULT_TOOL_OUTPUT_MASK_KEEP_LAST,
            max_rounds: DEFAULT_MAX_ROUNDS,
            activity_log: DEFAULT_ACTIVITY_LOG,
            activity_log_max_lines: DEFAULT_ACTIVITY_LOG_MAX_LINES,
            system_prompt_date: DEFAULT_SYSTEM_PROMPT_DATE,
        }
    }
}

fn shared<T>(part: T) -> Arc<RwLock<T>> {
    Arc::new(RwLock::new(part))
}

/// They would be ignored without a word: another model would run, and the prompt would miss
/// a part.
pub(super) fn reject_old_names(content: &str) -> Result<()> {
    let Ok(config) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(content) else {
        return Ok(());
    };
    if config.get("dev_model").is_some() {
        bail!("`dev_model` is now `code_model`: rename it");
    }
    for field in ["left_prompt", "right_prompt"] {
        let prompt = config.get(field).and_then(|v| v.as_str()).unwrap_or("");
        for (old, new) in [
            ("dev_pilot", "code_pilot"),
            ("dev_branch", "code_branch"),
            ("mode.dev", "mode.code"),
        ] {
            if prompt.contains(old) {
                bail!("`{old}` is now `{new}`: rename it in `{field}`");
            }
        }
    }
    Ok(())
}

impl ConfigFile {
    pub(crate) fn load_from_file(config_path: &Path) -> Result<Self> {
        let err = || format!("Failed to load config at '{}'", config_path.display());
        let content = read_to_string(config_path).with_context(err)?;
        if let Ok(value) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&content)
            && value.get("model").is_some()
        {
            bail!(
                "Invalid config: the field `model` is no longer supported. \
                     Please migrate your config.yaml: rename `model` to `chat_model` \
                     (and optionally add `code_model` for CODE mode)."
            );
        }
        reject_old_names(&content).with_context(err)?;
        let config: Self = serde_yaml_ng::from_str(&content).with_context(err)?;
        for entry in &config.clients {
            entry.reject_patch().with_context(err)?;
        }
        reject_patch_envs()?;

        Ok(config)
    }

    pub(crate) fn load_dynamic(model_id: &str) -> Result<Self> {
        let provider = match model_id.split_once(':') {
            Some((v, _)) => v,
            _ => model_id,
        };
        let config = json!({
            "chat_model": model_id.to_string(),
            "save": false,
            "clients": [{ "type": provider }],
        });
        let config =
            serde_json::from_value(config).with_context(|| "Failed to load config from env")?;
        Ok(config)
    }

    pub(crate) fn load_envs(&mut self) {
        if let Ok(v) = env::var(get_env_name("model")) {
            self.chat_model = v;
        }
        if let Some(v) = read_env_value::<f64>(&get_env_name("temperature")) {
            self.temperature = v;
        }
        if let Some(v) = read_env_value::<f64>(&get_env_name("top_p")) {
            self.top_p = v;
        }

        if let Some(Some(v)) = read_env_bool(&get_env_name("dry_run")) {
            self.dry_run = v;
        }
        if let Some(Some(v)) = read_env_bool(&get_env_name("stream")) {
            self.stream = v;
        }
        if let Some(Some(v)) = read_env_bool(&get_env_name("save")) {
            self.save = v;
        }
        if let Ok(v) = env::var(get_env_name("keybindings"))
            && v == "vi"
        {
            self.keybindings = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("editor")) {
            self.editor = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("wrap")) {
            self.wrap = v;
        }
        if let Some(Some(v)) = read_env_bool(&get_env_name("wrap_code")) {
            self.wrap_code = v;
        }

        if let Some(Some(v)) = read_env_bool(&get_env_name("function_calling")) {
            self.function_calling = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("use_tools")) {
            self.use_tools = v;
        }

        if let Some(v) = read_env_value::<String>(&get_env_name("repl_prelude")) {
            self.repl_prelude = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("cmd_prelude")) {
            self.cmd_prelude = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("agent_prelude")) {
            self.agent_prelude = v;
        }

        if let Some(v) = read_env_bool(&get_env_name("save_session")) {
            self.save_session = v;
        }
        if let Some(Some(v)) = read_env_value::<usize>(&get_env_name("compress_threshold")) {
            self.compress_threshold = v;
        }
        if let Some(Some(v)) = read_env_value::<usize>(&get_env_name("compress_keep_last")) {
            self.compress_keep_last = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("compress_model")) {
            self.compress_model = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("summarize_prompt")) {
            self.summarize_prompt = v;
        }
        if let Some(Some(v)) = read_env_bool(&get_env_name("compress_merge")) {
            self.compress_merge = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("merge_prompt")) {
            self.merge_prompt = v;
        }

        if let Some(v) = read_env_value::<String>(&get_env_name("rag_embedding_model")) {
            self.rag_embedding_model = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("rag_reranker_model")) {
            self.rag_reranker_model = v;
        }
        if let Some(Some(v)) = read_env_value::<usize>(&get_env_name("rag_top_k")) {
            self.rag_top_k = v;
        }
        if let Some(v) = read_env_value::<usize>(&get_env_name("rag_chunk_size")) {
            self.rag_chunk_size = v;
        }
        if let Some(v) = read_env_value::<usize>(&get_env_name("rag_chunk_overlap")) {
            self.rag_chunk_overlap = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("rag_template")) {
            self.rag_template = v;
        }

        if let Ok(v) = env::var(get_env_name("document_loaders"))
            && let Ok(v) = serde_json::from_str(&v)
        {
            self.document_loaders = v;
        }

        if let Some(Some(v)) = read_env_bool(&get_env_name("highlight")) {
            self.highlight = v;
        }
        if let Some(Some(v)) = read_env_bool(&get_env_name("show_thinking")) {
            self.show_thinking = v;
        }
        if *NO_COLOR {
            self.highlight = false;
        }
        if self.highlight && self.theme.is_none() {
            if let Some(v) = read_env_value::<String>(&get_env_name("theme")) {
                self.theme = v;
            } else if let Some(Some(theme)) = DETECTED_TERMINAL_THEME.get() {
                self.theme = Some((*theme).into());
            }
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("left_prompt")) {
            self.left_prompt = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("right_prompt")) {
            self.right_prompt = v;
        }

        if let Some(v) = read_env_value::<String>(&get_env_name("serve_addr")) {
            self.serve_addr = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("user_agent")) {
            self.user_agent = v;
        }
        if let Some(Some(v)) = read_env_bool(&get_env_name("save_shell_history")) {
            self.save_shell_history = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("sync_models_url")) {
            self.sync_models_url = v;
        }
        if let Some(Some(v)) = read_env_bool(&get_env_name("system_prompt_date")) {
            self.system_prompt_date = v;
        }
    }

    /// Probes the terminal once to infer a dark/light theme when none is set.
    ///
    /// Must only be called before an interactive line editor (`reedline`) takes
    /// over stdin/stdout: sending OSC color queries from a background reload
    /// races with `reedline` reading the terminal and leaks the response into
    /// the input buffer.
    pub(crate) fn detect_terminal_theme(&mut self) {
        if self.highlight && self.theme.is_none() && *IS_STDOUT_TERMINAL {
            let detected = *DETECTED_TERMINAL_THEME.get_or_init(|| {
                color_scheme(QueryOptions::default())
                    .ok()
                    .map(|scheme| match scheme {
                        ColorScheme::Dark => "dark",
                        ColorScheme::Light => "light",
                    })
            });
            self.theme = detected.map(Into::into);
        }
    }

    pub(crate) fn setup_document_loaders(&mut self) {
        [("pdf", "pdftotext $1 -"), ("docx", "pandoc --to plain $1")]
            .into_iter()
            .for_each(|(k, v)| {
                let (k, v) = (k.to_string(), v.to_string());
                self.document_loaders.entry(k).or_insert(v);
            });
    }

    pub(crate) fn setup_user_agent(&mut self) {
        if let Some("auto") = self.user_agent.as_deref() {
            self.user_agent = Some(format!(
                "{}/{}",
                env!("CARGO_CRATE_NAME"),
                env!("CARGO_PKG_VERSION")
            ));
        }
    }

    /// Distributes the flat schema into its parts.
    pub(crate) fn into_parts(self) -> (Settings, ModelDefaults) {
        let settings = Settings {
            providers: shared(ProviderSettings {
                clients: self.clients,
                user_agent: self.user_agent,
                sync_models_url: self.sync_models_url,
            }),
            display: shared(DisplaySettings {
                highlight: self.highlight,
                show_thinking: self.show_thinking,
                theme: self.theme,
                tool_color: self.tool_color,
                wrap: self.wrap,
                wrap_code: self.wrap_code,
            }),
            repl: shared(ReplSettings {
                keybindings: self.keybindings,
                editor: self.editor,
                left_prompt: self.left_prompt,
                right_prompt: self.right_prompt,
                repl_prelude: self.repl_prelude,
                cmd_prelude: self.cmd_prelude,
                agent_prelude: self.agent_prelude,
                save_shell_history: self.save_shell_history,
            }),
            sessions: shared(SessionSettings {
                save: self.save,
                save_session: self.save_session,
                compress_threshold: self.compress_threshold,
                compress_keep_last: self.compress_keep_last,
                compress_model: self.compress_model,
                summarize_prompt: self.summarize_prompt,
                compress_merge: self.compress_merge,
                merge_prompt: self.merge_prompt,
            }),
            rag: shared(RagSettings {
                embedding_model: self.rag_embedding_model,
                reranker_model: self.rag_reranker_model,
                top_k: self.rag_top_k,
                chunk_size: self.rag_chunk_size,
                chunk_overlap: self.rag_chunk_overlap,
                template: self.rag_template,
                document_loaders: self.document_loaders,
            }),
            tools: shared(ToolSettings {
                function_calling: self.function_calling,
                max_tool_output_chars: self.max_tool_output_chars,
                tool_output_mask_keep_last: self.tool_output_mask_keep_last,
            }),
            harness: shared(HarnessSettings {
                read_commands: self.read_commands,
                test_commands: self.test_commands,
                oracle_timeout_secs: self.oracle_timeout_secs,
                language_servers: self.language_servers,
                language_server_timeout_secs: self.language_server_timeout_secs,
                max_rounds: self.max_rounds,
                activity_log: self.activity_log,
                activity_log_max_lines: self.activity_log_max_lines,
            }),
            run: shared(RunFlags {
                dry_run: self.dry_run,
                stream: self.stream,
                system_prompt_date: self.system_prompt_date,
            }),
            serve: shared(ServeSettings {
                serve_addr: self.serve_addr,
            }),
        };
        let defaults = ModelDefaults {
            chat_model: self.chat_model,
            code_model: self.code_model,
            temperature: self.temperature,
            top_p: self.top_p,
            use_tools: self.use_tools,
        };
        (settings, defaults)
    }
}

fn reject_patch_envs() -> Result<()> {
    let prefix = get_env_name("patch_");
    match env::vars().find(|(name, _)| name.starts_with(&prefix)) {
        Some((name, _)) => bail!(
            "The environment variable `{name}` is no longer supported. \
             Use `extensions` in config.yaml instead."
        ),
        None => Ok(()),
    }
}
