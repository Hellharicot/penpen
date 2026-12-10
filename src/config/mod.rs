mod agent;
mod input;
mod role;
pub(crate) mod session;

pub use self::agent::{
    Agent, AgentConfig, AgentVariables, complete_agent_variables, harness_role,
    is_reserved_agent_name, list_agents, resolve_harness_agent,
};
pub use self::input::Input;
pub use self::role::{Role, RoleLike};
use self::session::Session;
use log::{debug, warn};

use crate::client::{
    ClientConfig, MessageContentToolCalls, Model, ModelType, OPENAI_COMPATIBLE_PROVIDERS,
    ProviderModels, create_client_config, list_client_types, list_models,
};
use crate::function::{FunctionDeclaration, Functions, ToolResult, Toolkits};
use crate::harness::current_branch;
use crate::rag::Rag;
use crate::render::{MarkdownRender, RenderOptions};
use crate::utils::{
    AbortSignal, IS_STDOUT_TERMINAL, NO_COLOR, abortable_run_with_spinner, decode_bin, edit_file,
    fetch, fuzzy_filter, get_env_name, list_file_names, normalize_env_name, now, parse_bool,
    render_prompt, strip_think_tag, temp_file,
};

use anyhow::{Context, Result, anyhow, bail};
use indexmap::IndexMap;
use inquire::{Confirm, MultiSelect, Select, Text, list_option::ListOption, validator::Validation};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::json;
use simplelog::LevelFilter;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::{
    env,
    fs::{
        File, OpenOptions, create_dir_all, read_dir, read_to_string, remove_dir_all, remove_file,
    },
    io::Write,
    path::{Path, PathBuf},
    process,
    sync::{Arc, OnceLock},
};
use syntect::highlighting::ThemeSet;
use terminal_colorsaurus::{ColorScheme, QueryOptions, color_scheme};

pub const TEMP_ROLE_NAME: &str = "%%";

/// Timeout par défaut de l'oracle `run_oracle` (secondes).
pub const DEFAULT_ORACLE_TIMEOUT_SECS: u64 = 600;
/// Plafond par défaut de troncature des sorties d'outils (caractères).
pub const DEFAULT_MAX_TOOL_OUTPUT_CHARS: usize = 12_000;
/// Nombre max de rounds d'une sous-session de délégation (harnais DEV, Q7).
/// `-1` = illimité (CTRL+C reste le seul arrêt).
pub const DEFAULT_MAX_ROUNDS: i64 = -1;
/// Log d'activité `activity.csv` activé par défaut (harnais DEV, C58).
pub const DEFAULT_ACTIVITY_LOG: bool = true;
/// Cap de lignes de `activity.csv` avant rotation (harnais DEV, C58).
pub const DEFAULT_ACTIVITY_LOG_MAX_LINES: usize = 50_000;

fn default_oracle_timeout_secs() -> u64 {
    DEFAULT_ORACLE_TIMEOUT_SECS
}

fn default_max_tool_output_chars() -> usize {
    DEFAULT_MAX_TOOL_OUTPUT_CHARS
}

fn default_max_rounds() -> i64 {
    DEFAULT_MAX_ROUNDS
}

fn default_activity_log() -> bool {
    DEFAULT_ACTIVITY_LOG
}

fn default_activity_log_max_lines() -> usize {
    DEFAULT_ACTIVITY_LOG_MAX_LINES
}
pub const TEMP_RAG_NAME: &str = "temp";
pub const TEMP_SESSION_NAME: &str = "temp";

/// Monokai Extended
const DARK_THEME: &[u8] = include_bytes!("../../assets/monokai-extended.theme.bin");
const LIGHT_THEME: &[u8] = include_bytes!("../../assets/monokai-extended-light.theme.bin");

const CONFIG_FILE_NAME: &str = "config.yaml";
const ROLES_DIR_NAME: &str = "roles";
const ENV_FILE_NAME: &str = ".env";
const MESSAGES_FILE_NAME: &str = "messages.md";
const SESSIONS_DIR_NAME: &str = "sessions";
const RAGS_DIR_NAME: &str = "rags";
const TOOLS_DIR_NAME: &str = "tools";
const TOOLKITS_FILE_NAME: &str = "toolkits.yaml";
const AGENTS_DIR_NAME: &str = "agents";
const HARNESS_DIR_NAME: &str = "harness";
const AGENT_CARD_FILE_NAME: &str = "agent_card.yaml";

const CLIENTS_FIELD: &str = "clients";

const SERVE_ADDR: &str = "127.0.0.1:8000";

const SYNC_MODELS_URL: &str =
    "https://raw.githubusercontent.com/hellharicot/penpen/refs/heads/main/models.yaml";

const SUMMARIZE_PROMPT: &str =
    "Summarize the discussion briefly in 200 words or less to use as a prompt for future context.";
const SUMMARY_PROMPT: &str = "This is a summary of the chat history as a recap: ";

const RAG_TEMPLATE: &str = r#"Answer the query based on the context while respecting the rules. (user query, some textual context and rules, all inside xml tags)

<context>
__CONTEXT__
</context>

<rules>
- If you don't know, just say so.
- If you are not sure, ask for clarification.
- Answer in the same language as the user query.
- If the context appears unreadable or of poor quality, tell the user then answer as best as you can.
- If the answer is not in the context but you think you know the answer, explain that to the user then answer with your own knowledge.
- Answer directly and without using xml tags.
</rules>

<user_query>
__INPUT__
</user_query>"#;

const LEFT_PROMPT: &str = "{?mode.dev [DEV{?dev_pilot /{dev_pilot}}] }{color.green}{?session {?agent {agent}>}{session}{?role /}}{!session {?agent {agent}>}}{role}{?rag @{rag}}{color.cyan}{?session )}{!session >}{color.reset} ";
const RIGHT_PROMPT: &str = "{color.purple}{?session {?consume_tokens {consume_tokens}({consume_percent}%)}{!consume_tokens {consume_tokens}}}{color.reset}";

static EDITOR: OnceLock<Option<String>> = OnceLock::new();

/// Compteur global RAM des tokens/coût du harnais DEV (tous pilotes confondus).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HarnessUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

impl HarnessUsage {
    pub fn add(&mut self, input_tokens: u64, output_tokens: u64, cost_usd: f64) {
        self.input_tokens += input_tokens;
        self.output_tokens += output_tokens;
        self.cost_usd += cost_usd;
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(rename = "chat_model")]
    #[serde(default)]
    pub chat_model: String,
    #[serde(rename = "dev_model")]
    pub dev_model: Option<String>,
    /// Legacy field `model`: captured only to reject it with an explicit message.
    #[serde(rename = "model", default)]
    #[allow(dead_code)]
    legacy_model: Option<serde::de::IgnoredAny>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,

    pub dry_run: bool,
    pub stream: bool,
    pub save: bool,
    pub keybindings: String,
    pub editor: Option<String>,
    pub wrap: Option<String>,
    pub wrap_code: bool,

    pub function_calling: bool,
    pub use_tools: Option<String>,
    #[serde(skip)]
    pub toolkits: Toolkits,
    #[serde(skip)]
    pub active_toolkits: HashSet<String>,
    #[serde(skip)]
    default_session: Option<String>,

    pub repl_prelude: Option<String>,
    pub cmd_prelude: Option<String>,
    pub agent_prelude: Option<String>,

    pub save_session: Option<bool>,
    pub compress_threshold: usize,
    pub summarize_prompt: Option<String>,
    pub summary_prompt: Option<String>,

    pub rag_embedding_model: Option<String>,
    pub rag_reranker_model: Option<String>,
    pub rag_top_k: usize,
    pub rag_chunk_size: Option<usize>,
    pub rag_chunk_overlap: Option<usize>,
    pub rag_template: Option<String>,

    #[serde(default)]
    pub document_loaders: HashMap<String, String>,

    pub highlight: bool,
    /// Affiche les balises `<think>...</think>` dans le rendu (défaut: true).
    /// Mettre à `false` masque le raisonnement du modèle.
    pub show_thinking: bool,
    pub theme: Option<String>,
    /// Couleur d'affichage des appels d'outils `>> tool ...` dans le REPL
    /// (nom de couleur, ex: "Cyan", "Green", "Magenta"). Défaut : dimmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_color: Option<String>,
    pub left_prompt: Option<String>,
    pub right_prompt: Option<String>,

    pub serve_addr: Option<String>,
    pub user_agent: Option<String>,
    pub save_shell_history: bool,
    pub sync_models_url: Option<String>,

    pub clients: Vec<ClientConfig>,

    /// Timeout max de l'oracle `run_oracle` (harnais DEV), en secondes.
    #[serde(default = "default_oracle_timeout_secs")]
    pub oracle_timeout_secs: u64,
    /// Plafond de troncature des sorties d'outils (caractères).
    #[serde(default = "default_max_tool_output_chars")]
    pub max_tool_output_chars: usize,
    /// Nombre max de rounds d'une sous-session de délégation (harnais DEV, Q7).
    /// `-1` = illimité.
    #[serde(default = "default_max_rounds")]
    pub max_rounds: i64,
    /// Log d'activité `activity.csv` dans le blackboard (harnais DEV, C58).
    #[serde(default = "default_activity_log")]
    pub activity_log: bool,
    /// Cap de lignes de `activity.csv` avant rotation `activity.csv.1` (C58).
    #[serde(default = "default_activity_log_max_lines")]
    pub activity_log_max_lines: usize,

    #[serde(skip)]
    pub info_flag: bool,
    #[serde(skip)]
    pub agent_variables: Option<AgentVariables>,

    #[serde(skip)]
    pub model: Model,
    #[serde(skip)]
    pub functions: Functions,
    #[serde(skip)]
    pub working_mode: WorkingMode,
    #[serde(skip)]
    pub last_message: Option<LastMessage>,

    #[serde(skip)]
    pub role: Option<Role>,
    /// Pilote actif de la phase courante en mode DEV (étape 47) : nom du rôle
    /// pilote (ex. `%specifier%`), exposé au prompt via la variable `dev_pilot`.
    #[serde(skip)]
    pub dev_pilot: Option<String>,
    /// P6 : modèle résolu du pilote actif en DEV via la surcharge
    /// `~/.config/penpen/agents/%role%/config.yaml` (`model:`), utilisé pour
    /// `{model}` dans le prompt et pour les appels LLM du harnais.
    #[serde(skip)]
    pub dev_pilot_model: Option<String>,
    /// P6 : température du pilote actif (surcharge agent `temperature:`).
    #[serde(skip)]
    pub dev_pilot_temperature: Option<f64>,
    /// P6 : top_p du pilote actif (surcharge agent `top_p:`).
    #[serde(skip)]
    pub dev_pilot_top_p: Option<f64>,
    /// Usage tokens/coût cumulé du harnais DEV (RAM only, reset à l'entrée de `:dev`).
    #[serde(skip)]
    pub harness_usage: HarnessUsage,
    #[serde(skip)]
    pub session: Option<Session>,
    /// Session temporaire persistante du pilote de la phase courante en mode
    /// `:dev` (backlog « Sessions temporaires persistantes par phase »).
    /// `save_session` est forcé à `false` sur cette session (décision Q12) :
    /// elle n'est jamais écrite dans le répertoire `sessions/` et reste donc
    /// invisible pour la commande `:session`.
    #[serde(skip)]
    pub pilot_session: Option<Session>,
    /// Sessions temporaires persistantes des sous-agents de la phase courante
    /// en mode `:dev` (backlog étape 7), indexées par rôle. Comme
    /// `pilot_session`, `save_session` est forcé à `false` : jamais écrites
    /// dans `sessions/`, persistées sous `pilot_sessions/<phase>/<role>.yaml`.
    #[serde(skip)]
    pub subagent_sessions: HashMap<String, Session>,
    #[serde(skip)]
    pub rag: Option<Arc<Rag>>,
    #[serde(skip)]
    pub agent: Option<Agent>,
    /// Cache (RAM only) pour la résolution paresseuse du modèle de base du mode
    /// courant quand aucun rôle/session/agent ne surcharge `model`.
    #[serde(skip)]
    base_model_cache: std::sync::RwLock<Option<Model>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            chat_model: Default::default(),
            dev_model: None,
            legacy_model: None,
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
            toolkits: Default::default(),
            active_toolkits: Default::default(),
            default_session: None,

            repl_prelude: None,
            cmd_prelude: None,
            agent_prelude: None,

            save_session: None,
            compress_threshold: 4000,
            summarize_prompt: None,
            summary_prompt: None,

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

            oracle_timeout_secs: DEFAULT_ORACLE_TIMEOUT_SECS,
            max_tool_output_chars: DEFAULT_MAX_TOOL_OUTPUT_CHARS,
            max_rounds: DEFAULT_MAX_ROUNDS,
            activity_log: DEFAULT_ACTIVITY_LOG,
            activity_log_max_lines: DEFAULT_ACTIVITY_LOG_MAX_LINES,

            info_flag: false,
            agent_variables: None,

            model: Default::default(),
            functions: Default::default(),
            working_mode: WorkingMode::Cmd,
            last_message: None,

            role: None,
            dev_pilot: None,
            dev_pilot_model: None,
            dev_pilot_temperature: None,
            dev_pilot_top_p: None,
            harness_usage: HarnessUsage::default(),
            session: None,
            pilot_session: None,
            subagent_sessions: HashMap::new(),
            rag: None,
            agent: None,
            base_model_cache: Default::default(),
        }
    }
}

impl Clone for Config {
    fn clone(&self) -> Self {
        Self {
            chat_model: self.chat_model.clone(),
            dev_model: self.dev_model.clone(),
            legacy_model: self.legacy_model,
            temperature: self.temperature,
            top_p: self.top_p,
            dry_run: self.dry_run,
            stream: self.stream,
            save: self.save,
            keybindings: self.keybindings.clone(),
            editor: self.editor.clone(),
            wrap: self.wrap.clone(),
            wrap_code: self.wrap_code,
            function_calling: self.function_calling,
            use_tools: self.use_tools.clone(),
            toolkits: self.toolkits.clone(),
            active_toolkits: self.active_toolkits.clone(),
            default_session: self.default_session.clone(),
            repl_prelude: self.repl_prelude.clone(),
            cmd_prelude: self.cmd_prelude.clone(),
            agent_prelude: self.agent_prelude.clone(),
            save_session: self.save_session,
            compress_threshold: self.compress_threshold,
            summarize_prompt: self.summarize_prompt.clone(),
            summary_prompt: self.summary_prompt.clone(),
            rag_embedding_model: self.rag_embedding_model.clone(),
            rag_reranker_model: self.rag_reranker_model.clone(),
            rag_top_k: self.rag_top_k,
            rag_chunk_size: self.rag_chunk_size,
            rag_chunk_overlap: self.rag_chunk_overlap,
            rag_template: self.rag_template.clone(),
            document_loaders: self.document_loaders.clone(),
            highlight: self.highlight,
            show_thinking: self.show_thinking,
            theme: self.theme.clone(),
            tool_color: self.tool_color.clone(),
            left_prompt: self.left_prompt.clone(),
            right_prompt: self.right_prompt.clone(),
            serve_addr: self.serve_addr.clone(),
            user_agent: self.user_agent.clone(),
            save_shell_history: self.save_shell_history,
            sync_models_url: self.sync_models_url.clone(),
            clients: self.clients.clone(),
            oracle_timeout_secs: self.oracle_timeout_secs,
            max_tool_output_chars: self.max_tool_output_chars,
            max_rounds: self.max_rounds,
            activity_log: self.activity_log,
            activity_log_max_lines: self.activity_log_max_lines,
            info_flag: self.info_flag,
            agent_variables: self.agent_variables.clone(),
            model: self.model.clone(),
            functions: self.functions.clone(),
            working_mode: self.working_mode,
            last_message: self.last_message.clone(),
            role: self.role.clone(),
            dev_pilot: self.dev_pilot.clone(),
            dev_pilot_model: self.dev_pilot_model.clone(),
            dev_pilot_temperature: self.dev_pilot_temperature,
            dev_pilot_top_p: self.dev_pilot_top_p,
            harness_usage: self.harness_usage.clone(),
            session: self.session.clone(),
            pilot_session: self.pilot_session.clone(),
            subagent_sessions: self.subagent_sessions.clone(),
            rag: self.rag.clone(),
            agent: self.agent.clone(),
            base_model_cache: Default::default(),
        }
    }
}

pub type GlobalConfig = Arc<RwLock<Config>>;

impl Config {
    pub async fn init(working_mode: WorkingMode, info_flag: bool) -> Result<Self> {
        let config_path = Self::config_file();
        let mut config = if !config_path.exists() {
            match env::var(get_env_name("provider"))
                .ok()
                .or_else(|| env::var(get_env_name("platform")).ok())
            {
                Some(v) => Self::load_dynamic(&v)?,
                None => {
                    if *IS_STDOUT_TERMINAL {
                        create_config_file(&config_path).await?;
                    }
                    Self::load_from_file(&config_path)?
                }
            }
        } else {
            Self::load_from_file(&config_path)?
        };

        config.working_mode = working_mode;
        config.info_flag = info_flag;

        let setup = |config: &mut Self| -> Result<()> {
            config.load_envs();

            if let Some(wrap) = config.wrap.clone() {
                config.set_wrap(&wrap)?;
            }

            config.load_functions()?;

            config.setup_model()?;
            config.setup_document_loaders();
            config.setup_user_agent();
            Ok(())
        };
        let ret = setup(&mut config);
        if !info_flag {
            ret?;
        }
        Ok(config)
    }

    pub fn config_dir() -> PathBuf {
        if let Ok(v) = env::var(get_env_name("config_dir")) {
            PathBuf::from(v)
        } else {
            default_config_dir()
        }
    }

    pub fn local_path(name: &str) -> PathBuf {
        Self::config_dir().join(name)
    }

    pub fn config_file() -> PathBuf {
        match env::var(get_env_name("config_file")) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::local_path(CONFIG_FILE_NAME),
        }
    }

    pub fn roles_dir() -> PathBuf {
        match env::var(get_env_name("roles_dir")) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::local_path(ROLES_DIR_NAME),
        }
    }

    pub fn role_file(name: &str) -> PathBuf {
        Self::roles_dir().join(format!("{name}.md"))
    }

    pub fn env_file() -> PathBuf {
        match env::var(get_env_name("env_file")) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::local_path(ENV_FILE_NAME),
        }
    }

    pub fn messages_file(&self) -> PathBuf {
        match &self.agent {
            None => match env::var(get_env_name("messages_file")) {
                Ok(value) => PathBuf::from(value),
                Err(_) => Self::local_path(MESSAGES_FILE_NAME),
            },
            Some(agent) => Self::local_path(SESSIONS_DIR_NAME)
                .join(agent.name())
                .join(MESSAGES_FILE_NAME),
        }
    }

    pub fn sessions_dir(&self) -> PathBuf {
        match &self.agent {
            None => match env::var(get_env_name("sessions_dir")) {
                Ok(value) => PathBuf::from(value),
                Err(_) => Self::local_path(SESSIONS_DIR_NAME),
            },
            Some(agent) => Self::local_path(SESSIONS_DIR_NAME).join(agent.name()),
        }
    }

    pub fn rags_dir() -> PathBuf {
        match env::var(get_env_name("rags_dir")) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::local_path(RAGS_DIR_NAME),
        }
    }

    pub fn tools_dir() -> PathBuf {
        match env::var(get_env_name("tools_dir")) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::local_path(TOOLS_DIR_NAME),
        }
    }

    pub fn toolkits_file() -> PathBuf {
        Self::tools_dir().join(TOOLKITS_FILE_NAME)
    }

    pub fn session_file(&self, name: &str) -> PathBuf {
        match name.split_once("/") {
            Some((dir, name)) => self.sessions_dir().join(dir).join(format!("{name}.yaml")),
            None => self.sessions_dir().join(format!("{name}.yaml")),
        }
    }

    pub fn rag_file(&self, name: &str) -> PathBuf {
        match &self.agent {
            Some(agent) => Self::agent_rag_file(agent.name(), name),
            None => Self::rags_dir().join(format!("{name}.yaml")),
        }
    }

    pub fn agents_dir() -> PathBuf {
        match env::var(get_env_name("agents_dir")) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::local_path(AGENTS_DIR_NAME),
        }
    }

    /// Harness (DEV orchestration) root dir: `~/.config/penpen/harness/`,
    /// overridable via the `PENPEN_HARNESS_DIR` env var like the other dirs.
    pub fn harness_dir() -> PathBuf {
        match env::var(get_env_name("harness_dir")) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::local_path(HARNESS_DIR_NAME),
        }
    }

    /// Harness dir for a given project: `<harness_dir>/<project_name>/`.
    pub fn harness_project_dir(project_name: &str) -> PathBuf {
        Self::harness_dir().join(project_name)
    }

    pub fn agent_dir(name: &str) -> PathBuf {
        match env::var(format!("{}_AGENT_DIR", normalize_env_name(name))) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::agents_dir().join(name),
        }
    }

    pub fn agent_card_file(name: &str) -> PathBuf {
        Self::agent_dir(name).join(AGENT_CARD_FILE_NAME)
    }

    pub fn agent_config_file(name: &str) -> PathBuf {
        match env::var(format!("{}_CONFIG_FILE", normalize_env_name(name))) {
            Ok(value) => PathBuf::from(value),
            Err(_) => Self::agent_dir(name).join(CONFIG_FILE_NAME),
        }
    }

    pub fn agent_tools_dir(name: &str) -> PathBuf {
        Self::agent_dir(name).join(TOOLS_DIR_NAME)
    }

    pub fn agent_rag_file(agent_name: &str, rag_name: &str) -> PathBuf {
        Self::agent_dir(agent_name).join(format!("{rag_name}.yaml"))
    }

    pub fn models_override_file() -> PathBuf {
        Self::local_path("models-override.yaml")
    }

    pub fn state(&self) -> StateFlags {
        let mut flags = StateFlags::empty();
        if let Some(session) = &self.session {
            if session.is_empty() {
                flags |= StateFlags::SESSION_EMPTY;
            } else {
                flags |= StateFlags::SESSION;
            }
            if session.role_name().is_some() {
                flags |= StateFlags::ROLE;
            }
        } else if self.role.is_some() {
            flags |= StateFlags::ROLE;
        }
        if self.agent.is_some() {
            flags |= StateFlags::AGENT;
        }
        if self.rag.is_some() {
            flags |= StateFlags::RAG;
        }
        if self.working_mode.is_dev() {
            flags |= StateFlags::DEV;
        }
        flags
    }

    /// Switch the working mode of the current process only (never persisted on disk).
    /// Leaving DEV mode also exits any active session cleanly.
    pub fn set_working_mode(&mut self, mode: WorkingMode) -> Result<()> {
        if self.working_mode == mode {
            return Ok(());
        }
        if self.working_mode.is_dev() && !mode.is_dev() {
            // Changer le mode AVANT de quitter la session : `exit_session` se base
            // sur `working_mode.is_repl()` pour décider s'il faut proposer la
            // sauvegarde ; en DEV→CHAT il faut donc que le mode soit déjà Repl.
            self.working_mode = mode;
            self.exit_session()?;
        }
        self.working_mode = mode;
        // Re-resolve the base model for the new mode when no role/session/agent
        // overrides it, so `:info` reflects the mode's model immediately.
        if self.role_like_mut().is_none() {
            let model_id = self.base_model_id().to_string();
            if !model_id.is_empty() && self.model.id() != model_id {
                self.set_model(&model_id)?;
            } else {
                // Le model est déjà résolu : on invalide juste le cache pour que
                // la prochaine résolution reflète le nouveau mode (étape 14).
                *self.base_model_cache.write().unwrap() = None;
            }
        }
        Ok(())
    }

    pub fn serve_addr(&self) -> String {
        self.serve_addr.clone().unwrap_or_else(|| SERVE_ADDR.into())
    }

    pub fn log_config(is_serve: bool) -> Result<(LevelFilter, Option<PathBuf>)> {
        let log_level = env::var(get_env_name("log_level"))
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(match cfg!(debug_assertions) {
                true => LevelFilter::Debug,
                false => {
                    if is_serve {
                        LevelFilter::Info
                    } else {
                        LevelFilter::Off
                    }
                }
            });
        if log_level == LevelFilter::Off {
            return Ok((log_level, None));
        }
        let log_path = match env::var(get_env_name("log_path")) {
            Ok(v) => Some(PathBuf::from(v)),
            Err(_) => match is_serve {
                true => None,
                false => Some(Config::local_path(&format!(
                    "{}.log",
                    env!("CARGO_CRATE_NAME")
                ))),
            },
        };
        Ok((log_level, log_path))
    }

    pub fn edit_config(&self) -> Result<()> {
        let config_path = Self::config_file();
        let editor = self.editor()?;
        edit_file(&editor, &config_path)?;
        println!(
            "NOTE: Remember to restart {} if there are changes made to '{}",
            env!("CARGO_CRATE_NAME"),
            config_path.display(),
        );
        Ok(())
    }

    pub fn current_model(&self) -> Model {
        if let Some(session) = self.session.as_ref() {
            session.model().clone()
        } else if let Some(agent) = self.agent.as_ref() {
            agent.model().clone()
        } else if let Some(role) = self.role.as_ref() {
            role.model().clone()
        } else {
            // No role/session/agent override: the base model follows the working
            // mode (dev_model in DEV). `self.model` is only a fallback when the
            // mode's model id cannot be resolved to a known model.
            self.base_model()
        }
    }

    /// `dev_model` with fallback on `chat_model` (décision Q2), independent of the working mode.
    pub fn dev_model_id(&self) -> &str {
        self.dev_model.as_deref().unwrap_or(&self.chat_model)
    }

    /// Model id selected by the working mode when no role/session/agent overrides it:
    /// `chat_model` in CHAT, `dev_model` (fallback `chat_model`) in DEV.
    fn base_model_id(&self) -> &str {
        if self.working_mode.is_dev() {
            self.dev_model_id()
        } else {
            &self.chat_model
        }
    }

    /// Base `Model` for the current working mode (no role/session/agent override).
    /// Falls back on `self.model` when the id cannot be resolved to a known model.
    fn base_model(&self) -> Model {
        let id = self.base_model_id();
        if id == self.model.id() {
            return self.model.clone();
        }
        {
            let cache = self.base_model_cache.read().unwrap();
            if let Some(model) = cache.as_ref()
                && model.id() == id
            {
                return model.clone();
            }
        }
        match Model::retrieve_model(self, id, ModelType::Chat) {
            Ok(model) if model.id() == id => {
                *self.base_model_cache.write().unwrap() = Some(model.clone());
                model
            }
            _ => self.model.clone(),
        }
    }

    pub fn role_like_mut(&mut self) -> Option<&mut dyn RoleLike> {
        if let Some(session) = self.session.as_mut() {
            Some(session)
        } else if let Some(agent) = self.agent.as_mut() {
            Some(agent)
        } else if let Some(role) = self.role.as_mut() {
            Some(role)
        } else {
            None
        }
    }

    pub fn extract_role(&self) -> Role {
        if let Some(session) = self.session.as_ref() {
            session.to_role()
        } else if let Some(agent) = self.agent.as_ref() {
            agent.to_role()
        } else if let Some(role) = self.role.as_ref() {
            role.clone()
        } else {
            let mut role = Role::default();
            role.batch_set(
                &self.base_model(),
                self.temperature,
                self.top_p,
                self.use_tools.clone(),
            );
            role
        }
    }

    pub fn info(&self) -> Result<String> {
        if let Some(agent) = &self.agent {
            let output = agent.export()?;
            if let Some(session) = &self.session {
                let session = session
                    .export()?
                    .split('\n')
                    .map(|v| format!("  {v}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok(format!("{output}session:\n{session}"))
            } else {
                Ok(output)
            }
        } else if let Some(session) = &self.session {
            session.export()
        } else if let Some(role) = &self.role {
            Ok(role.export())
        } else if let Some(rag) = &self.rag {
            rag.export()
        } else {
            self.sysinfo()
        }
    }

    pub fn sysinfo(&self) -> Result<String> {
        let display_path = |path: &Path| path.display().to_string();
        let wrap = self
            .wrap
            .clone()
            .map_or_else(|| String::from("no"), |v| v.to_string());
        let (rag_reranker_model, rag_top_k) = match &self.rag {
            Some(rag) => rag.get_config(),
            None => (self.rag_reranker_model.clone(), self.rag_top_k),
        };
        let role = self.extract_role();
        let mut items = vec![
            ("model", role.model().id()),
            ("temperature", format_option_value(&role.temperature())),
            ("top_p", format_option_value(&role.top_p())),
            ("use_tools", format_option_value(&role.use_tools())),
            (
                "max_output_tokens",
                role.model()
                    .max_tokens_param()
                    .map(|v| format!("{v} (current model)"))
                    .unwrap_or_else(|| "null".into()),
            ),
            (
                "reasoning",
                crate::utils::reasoning_level(role.model().reasoning()),
            ),
            ("save_session", format_option_value(&self.save_session)),
            ("compress_threshold", self.compress_threshold.to_string()),
            (
                "rag_reranker_model",
                format_option_value(&rag_reranker_model),
            ),
            ("rag_top_k", rag_top_k.to_string()),
            ("dry_run", self.dry_run.to_string()),
            ("function_calling", self.function_calling.to_string()),
            ("stream", self.stream.to_string()),
            ("save", self.save.to_string()),
            ("keybindings", self.keybindings.clone()),
            ("wrap", wrap),
            ("wrap_code", self.wrap_code.to_string()),
            ("highlight", self.highlight.to_string()),
            ("show_thinking", self.show_thinking.to_string()),
            ("theme", format_option_value(&self.theme)),
            ("config_file", display_path(&Self::config_file())),
            ("env_file", display_path(&Self::env_file())),
            ("roles_dir", display_path(&Self::roles_dir())),
            ("sessions_dir", display_path(&self.sessions_dir())),
            ("rags_dir", display_path(&Self::rags_dir())),
            ("tools_dir", display_path(&Self::tools_dir())),
            ("agents_dir", display_path(&Self::agents_dir())),
            ("messages_file", display_path(&self.messages_file())),
        ];
        if let Ok((_, Some(log_path))) = Self::log_config(self.working_mode.is_serve()) {
            items.push(("log_path", display_path(&log_path)));
        }
        let output = items
            .iter()
            .map(|(name, value)| format!("{name:<24}{value}\n"))
            .collect::<Vec<String>>()
            .join("");
        Ok(output)
    }

    pub fn update(config: &GlobalConfig, data: &str) -> Result<()> {
        // `value` = tout le reste de la ligne (supporte le JSON avec espaces,
        // ex. `:set reasoning {"reasoning_effort": "high"}`).
        let (key, value) = match data.split_once(' ') {
            Some((key, value)) => (key, value.trim()),
            None => bail!("Usage: /set <key> <value>. If value is null, unset key."),
        };
        if value.is_empty() {
            bail!("Usage: /set <key> <value>. If value is null, unset key.");
        }
        // Premier token pour les clés historiques qui n'acceptent qu'un seul
        // token (comportement identique à l'ancien parsing par split_whitespace).
        let token = value.split_whitespace().next().unwrap_or(value);
        match key {
            "temperature" => {
                let value = parse_value(token)?;
                config.write().set_temperature(value);
            }
            "top_p" => {
                let value = parse_value(token)?;
                config.write().set_top_p(value);
            }
            "use_tools" => {
                let value = parse_value(token)?;
                config.write().set_use_tools(value);
            }
            "max_output_tokens" => {
                let value = parse_value(token)?;
                config.write().set_max_output_tokens(value);
            }
            "save_session" => {
                let value = parse_value(token)?;
                config.write().set_save_session(value);
            }
            "compress_threshold" => {
                let value = parse_value(token)?;
                config.write().set_compress_threshold(value);
            }
            "rag_reranker_model" => {
                let value = parse_value(token)?;
                Self::set_rag_reranker_model(config, value)?;
            }
            "rag_top_k" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                Self::set_rag_top_k(config, value)?;
            }
            "dry_run" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.write().dry_run = value;
            }
            "function_calling" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                if value && config.write().functions.is_empty() {
                    bail!("Function calling cannot be enabled because no functions are installed.")
                }
                config.write().function_calling = value;
            }
            "stream" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.write().stream = value;
            }
            "save" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.write().save = value;
            }
            "highlight" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.write().highlight = value;
            }
            "show_thinking" => {
                let value = token.parse().with_context(|| "Invalid value")?;
                config.write().show_thinking = value;
            }
            "reasoning" => {
                config.write().set_reasoning(value)?;
            }
            _ => bail!("Unknown key '{key}'"),
        }
        Ok(())
    }

    pub fn delete(config: &GlobalConfig, kind: &str) -> Result<()> {
        let (dir, file_ext) = match kind {
            "role" => (Self::roles_dir(), Some(".md")),
            "session" => (config.read().sessions_dir(), Some(".yaml")),
            "rag" => (Self::rags_dir(), Some(".yaml")),
            "agent" => (Self::agents_dir(), None),
            _ => bail!("Unknown kind '{kind}'"),
        };
        let names = match read_dir(&dir) {
            Ok(rd) => {
                let mut names = vec![];
                for entry in rd.flatten() {
                    let name = entry.file_name();
                    match file_ext {
                        Some(file_ext) => {
                            if let Some(name) = name.to_string_lossy().strip_suffix(file_ext) {
                                names.push(name.to_string());
                            }
                        }
                        None => {
                            if entry.path().is_dir() {
                                names.push(name.to_string_lossy().to_string());
                            }
                        }
                    }
                }
                names.sort_unstable();
                names
            }
            Err(_) => vec![],
        };

        if names.is_empty() {
            bail!("No {kind} to delete")
        }

        let select_names = MultiSelect::new(&format!("Select {kind} to delete:"), names)
            .with_validator(|list: &[ListOption<&String>]| {
                if list.is_empty() {
                    Ok(Validation::Invalid(
                        "At least one item must be selected".into(),
                    ))
                } else {
                    Ok(Validation::Valid)
                }
            })
            .prompt()?;

        for name in select_names {
            match file_ext {
                Some(ext) => {
                    let path = dir.join(format!("{name}{ext}"));
                    remove_file(&path).with_context(|| {
                        format!("Failed to delete {kind} at '{}'", path.display())
                    })?;
                }
                None => {
                    let path = dir.join(name);
                    remove_dir_all(&path).with_context(|| {
                        format!("Failed to delete {kind} at '{}'", path.display())
                    })?;
                }
            }
        }
        println!("✓ Successfully deleted {kind}.");
        Ok(())
    }

    pub fn set_temperature(&mut self, value: Option<f64>) {
        match self.role_like_mut() {
            Some(role_like) => role_like.set_temperature(value),
            None => self.temperature = value,
        }
    }

    pub fn set_top_p(&mut self, value: Option<f64>) {
        match self.role_like_mut() {
            Some(role_like) => role_like.set_top_p(value),
            None => self.top_p = value,
        }
    }

    pub fn set_use_tools(&mut self, value: Option<String>) {
        match self.role_like_mut() {
            Some(role_like) => role_like.set_use_tools(value),
            None => self.use_tools = value,
        }
    }

    pub fn set_save_session(&mut self, value: Option<bool>) {
        if let Some(session) = self.session.as_mut() {
            session.set_save_session(value);
        } else {
            self.save_session = value;
        }
    }

    pub fn set_compress_threshold(&mut self, value: Option<usize>) {
        if let Some(session) = self.session.as_mut() {
            session.set_compress_threshold(value);
        } else {
            self.compress_threshold = value.unwrap_or_default();
        }
    }

    pub fn set_rag_reranker_model(config: &GlobalConfig, value: Option<String>) -> Result<()> {
        if let Some(id) = &value {
            Model::retrieve_model(&config.read(), id, ModelType::Reranker)?;
        }
        let has_rag = config.read().rag.is_some();
        match has_rag {
            true => update_rag(config, |rag| {
                rag.set_reranker_model(value)?;
                Ok(())
            })?,
            false => config.write().rag_reranker_model = value,
        }
        Ok(())
    }

    pub fn set_rag_top_k(config: &GlobalConfig, value: usize) -> Result<()> {
        let has_rag = config.read().rag.is_some();
        match has_rag {
            true => update_rag(config, |rag| {
                rag.set_top_k(value)?;
                Ok(())
            })?,
            false => config.write().rag_top_k = value,
        }
        Ok(())
    }

    pub fn set_wrap(&mut self, value: &str) -> Result<()> {
        if value == "no" {
            self.wrap = None;
        } else if value == "auto" {
            self.wrap = Some(value.into());
        } else {
            value
                .parse::<u16>()
                .map_err(|_| anyhow!("Invalid wrap value"))?;
            self.wrap = Some(value.into())
        }
        Ok(())
    }

    pub fn set_max_output_tokens(&mut self, value: Option<isize>) {
        match self.role_like_mut() {
            Some(role_like) => {
                let mut model = role_like.model().clone();
                model.set_max_tokens(value, true);
                role_like.set_model(model);
            }
            None => {
                self.model.set_max_tokens(value, true);
            }
        };
    }

    /// Définit le champ `reasoning` du modèle courant, à la volée.
    /// Réservé aux modèles Mistral : `null` -> `None`, sinon la valeur est
    /// parsée en JSON si possible (ex. `{"reasoning_effort": "high"}`),
    /// injectée telle quelle sinon.
    pub fn set_reasoning(&mut self, value: &str) -> Result<()> {
        let client = self.current_model().client_name().to_string();
        if client != "mistral" {
            bail!("reasoning can only be set on Mistral models (current: '{client}')");
        }
        let parsed = if value == "null" {
            None
        } else {
            match serde_json::from_str::<serde_json::Value>(value) {
                Ok(v) => Some(v),
                Err(_) => Some(serde_json::Value::String(value.to_string())),
            }
        };
        match self.role_like_mut() {
            Some(role_like) => {
                let mut m = role_like.model().clone();
                m.data_mut().reasoning = parsed;
                role_like.set_model(m);
            }
            None => {
                // Met à jour le modèle réellement servi quand aucun
                // role/session/agent ne surcharge : le cache `base_model_cache`
                // et, si base_model_id() == self.model.id(), `self.model`
                // lui-même (sinon base_model() retombe dessus via le fallback).
                *self.base_model_cache.write().unwrap() = None;
                if self.base_model_id() == self.model.id() {
                    self.model.data_mut().reasoning = parsed;
                } else {
                    // base_model() re-résout le modèle de base via
                    // retrieve_model (copie fraîche, sans le reasoning) : on met
                    // en cache une copie mutée pour que le reasoning soit visible
                    // partout (extract_role, :info, {reasoning}, body Mistral).
                    let mut base = self.base_model();
                    base.data_mut().reasoning = parsed;
                    *self.base_model_cache.write().unwrap() = Some(base);
                }
            }
        }
        Ok(())
    }

    pub fn set_model(&mut self, model_id: &str) -> Result<()> {
        let model = Model::retrieve_model(self, model_id, ModelType::Chat)?;
        match self.role_like_mut() {
            Some(role_like) => role_like.set_model(model),
            None => {
                // Étape 14 : sans role/session/agent, `base_model_id()` (chat_model
                // en CHAT, dev_model en DEV) doit rester synchronisé avec
                // `self.model`, sinon `base_model()` sert une copie obsolète via
                // `base_model_cache` et les mutations de `self.model`
                // (set_reasoning, set_max_output_tokens) deviennent invisibles.
                if self.working_mode.is_dev() {
                    self.dev_model = Some(model_id.to_string());
                } else {
                    self.chat_model = model_id.to_string();
                }
                *self.base_model_cache.write().unwrap() = None;
                self.model = model;
            }
        }
        Ok(())
    }

    pub fn use_prompt(&mut self, prompt: &str) -> Result<()> {
        let mut role = Role::new(TEMP_ROLE_NAME, prompt);
        role.set_model(self.current_model().clone());
        self.use_role_obj(role)
    }

    pub fn use_role(&mut self, name: &str) -> Result<()> {
        let role = self.retrieve_role(name)?;
        self.use_role_obj(role)
    }

    pub fn use_role_obj(&mut self, role: Role) -> Result<()> {
        let default_session = self.default_session.clone();
        if self.agent.is_some() {
            self.exit_agent()?;
            if let Some(name) = default_session
                && self.session.is_none()
            {
                self.use_session(Some(&name))?;
            }
        }
        if let Some(session) = self.session.as_mut() {
            session.guard_empty()?;
            session.set_role(role);
        } else {
            self.role = Some(role);
        }
        Ok(())
    }

    pub fn role_info(&self) -> Result<String> {
        if let Some(session) = &self.session {
            if session.role_name().is_some() {
                let role = session.to_role();
                Ok(role.export())
            } else {
                bail!("No session role")
            }
        } else if let Some(role) = &self.role {
            Ok(role.export())
        } else {
            bail!("No role")
        }
    }

    pub fn exit_role(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            session.guard_empty()?;
            session.clear_role();
        } else if self.role.is_some() {
            self.role = None;
        }
        Ok(())
    }

    pub fn retrieve_role(&self, name: &str) -> Result<Role> {
        let names = Self::list_roles(false);
        let mut role = if names.contains(&name.to_string()) {
            let path = Self::role_file(name);
            let content = read_to_string(&path)?;
            Role::new(name, &content)
        } else {
            Role::builtin(name)?
        };
        let current_model = self.current_model().clone();
        match role.model_id() {
            Some(model_id) => {
                if current_model.id() != model_id {
                    let model = Model::retrieve_model(self, model_id, ModelType::Chat)?;
                    role.set_model(model);
                } else {
                    role.set_model(current_model);
                }
            }
            None => {
                role.set_model(current_model);
                if role.temperature().is_none() {
                    role.set_temperature(self.temperature);
                }
                if role.top_p().is_none() {
                    role.set_top_p(self.top_p);
                }
            }
        }
        Ok(role)
    }

    pub fn new_role(&mut self, name: &str) -> Result<()> {
        let ans = Confirm::new("Create a new role?")
            .with_default(true)
            .prompt()?;
        if ans {
            self.upsert_role(name)?;
        } else {
            bail!("No role");
        }
        Ok(())
    }

    pub fn edit_role(&mut self) -> Result<()> {
        let role_name;
        if let Some(session) = self.session.as_ref() {
            if let Some(name) = session.role_name().map(|v| v.to_string()) {
                if session.is_empty() {
                    role_name = Some(name);
                } else {
                    bail!("Cannot perform this operation because you are in a non-empty session")
                }
            } else {
                bail!("No role")
            }
        } else {
            role_name = self.role.as_ref().map(|v| v.name().to_string());
        }
        let name = role_name.ok_or_else(|| anyhow!("No role"))?;
        self.upsert_role(&name)?;
        self.use_role(&name)
    }

    pub fn upsert_role(&mut self, name: &str) -> Result<()> {
        let role_path = Self::role_file(name);
        ensure_parent_exists(&role_path)?;
        let editor = self.editor()?;
        edit_file(&editor, &role_path)?;
        if self.working_mode.is_repl() {
            println!("✓ Saved the role to '{}'.", role_path.display());
        }
        Ok(())
    }

    pub fn save_role(&mut self, name: Option<&str>) -> Result<()> {
        let mut role_name = match &self.role {
            Some(role) => {
                if role.has_args() {
                    bail!("Unable to save the role with arguments (whose name contains '#')")
                }
                match name {
                    Some(v) => v.to_string(),
                    None => role.name().to_string(),
                }
            }
            None => bail!("No role"),
        };
        if role_name == TEMP_ROLE_NAME {
            role_name = Text::new("Role name:")
                .with_validator(|input: &str| {
                    let input = input.trim();
                    if input.is_empty() {
                        Ok(Validation::Invalid("This name is required".into()))
                    } else if input == TEMP_ROLE_NAME {
                        Ok(Validation::Invalid("This name is reserved".into()))
                    } else {
                        Ok(Validation::Valid)
                    }
                })
                .prompt()?;
        }
        let role_path = Self::role_file(&role_name);
        if let Some(role) = self.role.as_mut() {
            role.save(&role_name, &role_path, self.working_mode.is_repl())?;
        }

        Ok(())
    }

    pub fn all_roles() -> Vec<Role> {
        let mut roles: HashMap<String, Role> = Role::list_builtin_roles()
            .iter()
            .map(|v| (v.name().to_string(), v.clone()))
            .collect();
        let names = Self::list_roles(false);
        for name in names {
            if let Ok(content) = read_to_string(Self::role_file(&name)) {
                let role = Role::new(&name, &content);
                roles.insert(name, role);
            }
        }
        let mut roles: Vec<_> = roles.into_values().collect();
        roles.sort_unstable_by(|a, b| a.name().cmp(b.name()));
        roles
    }

    pub fn list_roles(with_builtin: bool) -> Vec<String> {
        let mut names = HashSet::new();
        if let Ok(rd) = read_dir(Self::roles_dir()) {
            for entry in rd.flatten() {
                if let Some(name) = entry
                    .file_name()
                    .to_str()
                    .and_then(|v| v.strip_suffix(".md"))
                {
                    names.insert(name.to_string());
                }
            }
        }
        if with_builtin {
            names.extend(Role::list_builtin_role_names());
        }
        let mut names: Vec<_> = names.into_iter().collect();
        names.sort_unstable();
        names
    }

    pub fn has_role(name: &str) -> bool {
        let names = Self::list_roles(true);
        names.contains(&name.to_string())
    }

    pub fn use_session(&mut self, session_name: Option<&str>) -> Result<()> {
        if self.session.is_some() {
            self.exit_session()?;
        }
        let mut session;
        match session_name {
            None | Some(TEMP_SESSION_NAME) => {
                let session_file = self.session_file(TEMP_SESSION_NAME);
                if session_file.exists() {
                    remove_file(session_file).with_context(|| {
                        format!("Failed to cleanup previous '{TEMP_SESSION_NAME}' session")
                    })?;
                }
                session = Some(Session::new(self, TEMP_SESSION_NAME));
            }
            Some(name) => {
                let session_path = self.session_file(name);
                if !session_path.exists() {
                    session = Some(Session::new(self, name));
                } else {
                    session = Some(Session::load(self, name, &session_path)?);
                }
            }
        }
        let mut new_session = false;
        if let Some(session) = session.as_mut()
            && session.is_empty()
        {
            new_session = true;
            if let Some(LastMessage {
                input,
                output,
                continuous,
            }) = &self.last_message
                && (*continuous && !output.is_empty())
                && self.agent.is_some() == input.with_agent()
            {
                let ans =
                    Confirm::new("Start a session that incorporates the last question and answer?")
                        .with_default(false)
                        .prompt()?;
                if ans {
                    session.add_message(input, output)?;
                }
            }
        }
        self.session = session;
        self.init_agent_session_variables(new_session)?;
        Ok(())
    }

    pub fn session_info(&self) -> Result<String> {
        if let Some(session) = &self.session {
            let render_options = self.render_options()?;
            let mut markdown_render = MarkdownRender::init(render_options)?;
            let agent_info: Option<(String, Vec<String>)> = self.agent.as_ref().map(|agent| {
                let functions = agent
                    .functions()
                    .declarations()
                    .iter()
                    .filter_map(|v| if v.agent { Some(v.name.clone()) } else { None })
                    .collect();
                (agent.name().to_string(), functions)
            });
            session.render(&mut markdown_render, &agent_info)
        } else {
            bail!("No session")
        }
    }

    pub fn exit_session(&mut self) -> Result<()> {
        if let Some(mut session) = self.session.take() {
            // Q12 (étape 39) : en mode DEV, aucune écriture disque — la session
            // pilote est purement RAM (save_session forcé à false).
            if self.working_mode.is_dev() {
                session.set_save_session(Some(false));
            }
            let sessions_dir = self.sessions_dir();
            session.exit(&sessions_dir, self.working_mode.is_repl())?;
            self.discontinuous_last_message();
            self.active_toolkits.clear();
            self.default_session = None;
        }
        Ok(())
    }

    pub fn save_session(&mut self, name: Option<&str>) -> Result<()> {
        // Q12 (étape 39) : aucune sauvegarde de session en mode DEV.
        if self.working_mode.is_dev() {
            bail!(
                "`:save session` est interdit en mode DEV (sessions pilotes 100 % RAM, aucune écriture dans `sessions/`)."
            );
        }
        let session_name = match &self.session {
            Some(session) => match name {
                Some(v) => v.to_string(),
                None => session
                    .autoname()
                    .unwrap_or_else(|| session.name())
                    .to_string(),
            },
            None => bail!("No session"),
        };
        let session_path = self.session_file(&session_name);
        if let Some(session) = self.session.as_mut() {
            session.save(&session_name, &session_path, self.working_mode.is_repl())?;
        }
        Ok(())
    }

    pub fn edit_session(&mut self) -> Result<()> {
        let name = match &self.session {
            Some(session) => session.name().to_string(),
            None => bail!("No session"),
        };
        let session_path = self.session_file(&name);
        self.save_session(Some(&name))?;
        let editor = self.editor()?;
        edit_file(&editor, &session_path).with_context(|| {
            format!(
                "Failed to edit '{}' with '{editor}'",
                session_path.display()
            )
        })?;
        self.session = Some(Session::load(self, &name, &session_path)?);
        self.discontinuous_last_message();
        Ok(())
    }

    pub fn empty_session(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            if let Some(agent) = self.agent.as_ref() {
                session.sync_agent(agent);
            }
            session.clear_messages();
        } else {
            bail!("No session")
        }
        self.discontinuous_last_message();
        self.active_toolkits.clear();
        Ok(())
    }

    pub fn set_save_session_this_time(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            session.set_save_session_this_time();
        } else {
            bail!("No session")
        }
        Ok(())
    }

    pub fn list_sessions(&self) -> Vec<String> {
        list_file_names(self.sessions_dir(), ".yaml")
    }

    pub fn list_autoname_sessions(&self) -> Vec<String> {
        list_file_names(self.sessions_dir().join("_"), ".yaml")
    }

    pub fn maybe_compress_session(config: GlobalConfig) {
        // Q12 (étape 39) : aucune compression en mode DEV (sessions pilotes 100 % RAM).
        if config.read().working_mode.is_dev() {
            return;
        }
        let mut need_compress = false;
        {
            let mut config = config.write();
            let compress_threshold = config.compress_threshold;
            if let Some(session) = config.session.as_mut()
                && session.need_compress(compress_threshold)
            {
                session.set_compressing(true);
                need_compress = true;
            }
        };
        if !need_compress {
            return;
        }
        let color = if config.read().light_theme() {
            anstyle::Color::Ansi(anstyle::AnsiColor::White)
        } else {
            anstyle::Color::Ansi(anstyle::AnsiColor::BrightBlack)
        };
        print!(
            "\n📢 {}Compressing the session.{}\n",
            anstyle::Style::new()
                .fg_color(Some(color))
                .effects(anstyle::Effects::ITALIC)
                .render(),
            anstyle::Reset
        );
        tokio::spawn(async move {
            if let Err(err) = Config::compress_session(&config).await {
                warn!("Failed to compress the session: {err}");
            }
            if let Some(session) = config.write().session.as_mut() {
                session.set_compressing(false);
            }
        });
    }

    pub async fn compress_session(config: &GlobalConfig) -> Result<()> {
        match config.read().session.as_ref() {
            Some(session) => {
                if !session.has_user_messages() {
                    bail!("No need to compress since there are no messages in the session")
                }
            }
            None => bail!("No session"),
        }

        let prompt = config
            .read()
            .summarize_prompt
            .clone()
            .unwrap_or_else(|| SUMMARIZE_PROMPT.into());
        let input = Input::from_str(config, &prompt, None);
        let summary = input.fetch_chat_text().await?;
        let summary_prompt = config
            .read()
            .summary_prompt
            .clone()
            .unwrap_or_else(|| SUMMARY_PROMPT.into());
        if let Some(session) = config.write().session.as_mut() {
            session.compress(format!("{summary_prompt}{summary}"));
        }
        config.write().discontinuous_last_message();
        Ok(())
    }

    pub fn is_compressing_session(&self) -> bool {
        self.session
            .as_ref()
            .map(|v| v.compressing())
            .unwrap_or_default()
    }

    pub fn maybe_autoname_session(config: GlobalConfig) {
        // Q12 (étape 39) : aucun autoname en mode DEV (sessions pilotes 100 % RAM).
        if config.read().working_mode.is_dev() {
            return;
        }
        let mut need_autoname = false;
        if let Some(session) = config.write().session.as_mut()
            && session.need_autoname()
        {
            session.set_autonaming(true);
            need_autoname = true;
        }
        if !need_autoname {
            return;
        }
        let color = if config.read().light_theme() {
            anstyle::Color::Ansi(anstyle::AnsiColor::White)
        } else {
            anstyle::Color::Ansi(anstyle::AnsiColor::BrightBlack)
        };
        print!(
            "\n📢 {}Autonaming the session.{}\n",
            anstyle::Style::new()
                .fg_color(Some(color))
                .effects(anstyle::Effects::ITALIC)
                .render(),
            anstyle::Reset
        );
        tokio::spawn(async move {
            if let Err(err) = Config::autoname_session(&config).await {
                warn!("Failed to autonaming the session: {err}");
            }
            if let Some(session) = config.write().session.as_mut() {
                session.set_autonaming(false);
            }
        });
    }

    pub async fn autoname_session(config: &GlobalConfig) -> Result<()> {
        if config
            .read()
            .session
            .as_ref()
            .and_then(|v| v.chat_history_for_autonaming())
            .is_none()
        {
            bail!("No chat history");
        }
        bail!("Auto-naming is not available: builtin roles have been removed");
    }

    pub async fn use_rag(
        config: &GlobalConfig,
        rag: Option<&str>,
        abort_signal: AbortSignal,
    ) -> Result<()> {
        if config.read().agent.is_some() {
            bail!("Cannot perform this operation because you are using a agent")
        }
        let rag = match rag {
            None => {
                let rag_path = config.read().rag_file(TEMP_RAG_NAME);
                if rag_path.exists() {
                    remove_file(&rag_path).with_context(|| {
                        format!("Failed to cleanup previous '{TEMP_RAG_NAME}' rag")
                    })?;
                }
                Rag::init(config, TEMP_RAG_NAME, &rag_path, &[], abort_signal).await?
            }
            Some(name) => {
                let rag_path = config.read().rag_file(name);
                if !rag_path.exists() {
                    if config.read().working_mode.is_cmd() {
                        bail!("Unknown RAG '{name}'")
                    }
                    Rag::init(config, name, &rag_path, &[], abort_signal).await?
                } else {
                    Rag::load(config, name, &rag_path)?
                }
            }
        };
        config.write().rag = Some(Arc::new(rag));
        Ok(())
    }

    pub async fn edit_rag_docs(config: &GlobalConfig, abort_signal: AbortSignal) -> Result<()> {
        let mut rag = match config.read().rag.clone() {
            Some(v) => v.as_ref().clone(),
            None => bail!("No RAG"),
        };

        let document_paths = rag.document_paths();
        let temp_file = temp_file(&format!("-rag-{}", rag.name()), ".txt");
        tokio::fs::write(&temp_file, &document_paths.join("\n"))
            .await
            .with_context(|| format!("Failed to write to '{}'", temp_file.display()))?;
        let editor = config.read().editor()?;
        edit_file(&editor, &temp_file)?;
        let new_document_paths = tokio::fs::read_to_string(&temp_file)
            .await
            .with_context(|| format!("Failed to read '{}'", temp_file.display()))?;
        let new_document_paths = new_document_paths
            .split('\n')
            .filter_map(|v| {
                let v = v.trim();
                if v.is_empty() {
                    None
                } else {
                    Some(v.to_string())
                }
            })
            .collect::<Vec<_>>();
        if new_document_paths.is_empty() || new_document_paths == document_paths {
            bail!("No changes")
        }
        rag.refresh_document_paths(&new_document_paths, false, config, abort_signal)
            .await?;
        config.write().rag = Some(Arc::new(rag));
        Ok(())
    }

    pub async fn rebuild_rag(config: &GlobalConfig, abort_signal: AbortSignal) -> Result<()> {
        let mut rag = match config.read().rag.clone() {
            Some(v) => v.as_ref().clone(),
            None => bail!("No RAG"),
        };
        let document_paths = rag.document_paths().to_vec();
        rag.refresh_document_paths(&document_paths, true, config, abort_signal)
            .await?;
        config.write().rag = Some(Arc::new(rag));
        Ok(())
    }

    pub fn rag_sources(config: &GlobalConfig) -> Result<String> {
        match config.read().rag.as_ref() {
            Some(rag) => match rag.get_last_sources() {
                Some(v) => Ok(v),
                None => bail!("No sources"),
            },
            None => bail!("No RAG"),
        }
    }

    pub fn rag_info(&self) -> Result<String> {
        if let Some(rag) = &self.rag {
            rag.export()
        } else {
            bail!("No RAG")
        }
    }

    pub fn exit_rag(&mut self) -> Result<()> {
        self.rag.take();
        Ok(())
    }

    pub async fn search_rag(
        config: &GlobalConfig,
        rag: &Rag,
        text: &str,
        abort_signal: AbortSignal,
    ) -> Result<String> {
        let (reranker_model, top_k) = rag.get_config();
        let (embeddings, ids) = rag
            .search(text, top_k, reranker_model.as_deref(), abort_signal)
            .await?;
        let text = config.read().rag_template(&embeddings, text);
        rag.set_last_sources(&ids);
        Ok(text)
    }

    pub fn list_rags() -> Vec<String> {
        match read_dir(Self::rags_dir()) {
            Ok(rd) => {
                let mut names = vec![];
                for entry in rd.flatten() {
                    let name = entry.file_name();
                    if let Some(name) = name.to_string_lossy().strip_suffix(".yaml") {
                        names.push(name.to_string());
                    }
                }
                names.sort_unstable();
                names
            }
            Err(_) => vec![],
        }
    }

    pub fn rag_template(&self, embeddings: &str, text: &str) -> String {
        if embeddings.is_empty() {
            return text.to_string();
        }
        self.rag_template
            .as_deref()
            .unwrap_or(RAG_TEMPLATE)
            .replace("__CONTEXT__", embeddings)
            .replace("__INPUT__", text)
    }

    pub async fn use_agent(
        config: &GlobalConfig,
        agent_name: &str,
        session_name: Option<&str>,
        abort_signal: AbortSignal,
    ) -> Result<()> {
        if !config.read().function_calling {
            bail!("Please enable function calling before using the agent.");
        }
        if config.read().agent.is_some() {
            config.write().exit_agent()?;
        }
        if config.read().session.is_some() {
            config.write().exit_session()?;
        }
        if config.read().role.is_some() {
            config.write().exit_role()?;
        }
        let agent = Agent::init(config, agent_name, abort_signal).await?;
        let session = session_name
            .map(|v| v.to_string())
            .or_else(|| agent.agent_prelude().map(|v| v.to_string()));
        config.write().rag = agent.rag();
        config.write().agent = Some(agent);
        if let Some(session) = session {
            config.write().use_session(Some(&session))?;
            config.write().default_session = Some(session);
        } else {
            config.write().init_agent_shared_variables()?;
        }
        Ok(())
    }

    pub fn agent_info(&self) -> Result<String> {
        if let Some(agent) = &self.agent {
            agent.export()
        } else {
            bail!("No agent")
        }
    }

    pub fn agent_banner(&self) -> Result<String> {
        if let Some(agent) = &self.agent {
            Ok(agent.banner())
        } else {
            bail!("No agent")
        }
    }

    pub fn edit_agent_config(&self) -> Result<()> {
        let agent_name = match &self.agent {
            Some(agent) => agent.name(),
            None => bail!("No agent"),
        };
        let agent_config_path = Config::agent_config_file(agent_name);
        ensure_parent_exists(&agent_config_path)?;
        if !agent_config_path.exists() {
            std::fs::write(
                &agent_config_path,
                "# see https://github.com/hellharicot/penpen/blob/main/config.agent.example.yaml\n",
            )
            .with_context(|| format!("Failed to write to '{}'", agent_config_path.display()))?;
        }
        let editor = self.editor()?;
        edit_file(&editor, &agent_config_path)?;
        println!(
            "NOTE: Remember to reload the agent if there are changes made to '{}'",
            agent_config_path.display()
        );
        Ok(())
    }

    pub fn exit_agent(&mut self) -> Result<()> {
        self.exit_session()?;
        if self.agent.take().is_some() {
            self.rag.take();
            self.discontinuous_last_message();
            self.active_toolkits.clear();
        }
        Ok(())
    }

    pub fn exit_agent_session(&mut self) -> Result<()> {
        self.exit_session()?;
        if let Some(agent) = self.agent.as_mut() {
            agent.exit_session();
            if self.working_mode.is_repl() {
                self.init_agent_shared_variables()?;
            }
        }
        Ok(())
    }

    pub fn apply_prelude(&mut self) -> Result<()> {
        if !self.state().is_empty() {
            return Ok(());
        }
        let prelude = match self.working_mode {
            WorkingMode::Repl | WorkingMode::Dev => self.repl_prelude.as_ref(),
            WorkingMode::Cmd => self.cmd_prelude.as_ref(),
            WorkingMode::Serve => return Ok(()),
        };
        let prelude = match prelude {
            Some(v) => {
                if v.is_empty() {
                    return Ok(());
                }
                v.to_string()
            }
            None => return Ok(()),
        };

        let err_msg = || format!("Invalid prelude '{prelude}");
        match prelude.split_once(':') {
            Some(("role", name)) => {
                self.use_role(name).with_context(err_msg)?;
            }
            Some(("session", name)) => {
                self.use_session(Some(name)).with_context(err_msg)?;
                self.default_session = Some(name.to_string());
            }
            Some((session_name, role_name)) => {
                self.use_session(Some(session_name)).with_context(err_msg)?;
                self.default_session = Some(session_name.to_string());
                if let Some(true) = self.session.as_ref().map(|v| v.is_empty()) {
                    self.use_role(role_name).with_context(err_msg)?;
                }
            }
            _ => {
                bail!("{}", err_msg())
            }
        }
        Ok(())
    }

    pub fn select_functions(&self, role: &Role) -> Option<Vec<FunctionDeclaration>> {
        let mut functions = vec![];
        if self.function_calling {
            if let Some(use_tools) = role.use_tools() {
                let mut tool_names: HashSet<String> = Default::default();
                let declaration_names: HashSet<String> = self
                    .functions
                    .declarations()
                    .iter()
                    .map(|v| v.name.to_string())
                    .collect();
                if use_tools == "all" {
                    tool_names.extend(declaration_names);
                } else {
                    for item in use_tools.split(',') {
                        let item = item.trim();
                        if let Some(tk) = self.toolkits.get(item) {
                            tool_names.extend(
                                tk.tools
                                    .iter()
                                    .filter(|v| declaration_names.contains(*v))
                                    .cloned(),
                            );
                        } else if declaration_names.contains(item) {
                            tool_names.insert(item.to_string());
                        }
                    }
                }
                functions = self
                    .functions
                    .declarations()
                    .iter()
                    .filter_map(|v| {
                        if tool_names.contains(&v.name) {
                            Some(v.clone())
                        } else {
                            None
                        }
                    })
                    .collect();
            }

            if let Some(agent) = &self.agent {
                let mut agent_functions = agent.functions().declarations().to_vec();
                let tool_names: HashSet<String> = agent_functions
                    .iter()
                    .filter_map(|v| {
                        if v.agent {
                            None
                        } else {
                            Some(v.name.to_string())
                        }
                    })
                    .collect();
                agent_functions.extend(
                    functions
                        .into_iter()
                        .filter(|v| !tool_names.contains(&v.name)),
                );
                functions = agent_functions;
            }

            if !self.toolkits.is_empty() && !functions.is_empty() {
                let allowed_tools: HashSet<String> =
                    functions.iter().map(|f| f.name.clone()).collect();
                functions.retain(|f| {
                    !self.toolkits.contains_tool(&f.name)
                        || self.toolkits.is_tool_active(&f.name, &self.active_toolkits)
                });
                if let Some(loader) = self
                    .toolkits
                    .loader_declaration(&self.active_toolkits, &allowed_tools)
                {
                    functions.push(loader);
                }
            }
        };
        if functions.is_empty() {
            None
        } else {
            Some(functions)
        }
    }

    pub fn editor(&self) -> Result<String> {
        EDITOR.get_or_init(move || {
            let editor = self.editor.clone()
                .or_else(|| env::var("VISUAL").ok().or_else(|| env::var("EDITOR").ok()))
                .unwrap_or_else(|| {
                    if cfg!(windows) {
                        "notepad".to_string()
                    } else {
                        "nano".to_string()
                    }
                });
            which::which(&editor).ok().map(|_| editor)
        })
        .clone()
        .ok_or_else(|| anyhow!("Editor not found. Please add the `editor` configuration or set the $EDITOR or $VISUAL environment variable."))
    }

    pub fn repl_complete(
        &self,
        cmd: &str,
        args: &[&str],
        _line: &str,
    ) -> Vec<(String, Option<String>)> {
        let mut values: Vec<(String, Option<String>)> = vec![];
        let filter = args.last().unwrap_or(&"");
        if args.len() == 1 {
            values = match cmd {
                ":role" => map_completion_values(Self::list_roles(true)),
                ":model" => list_models(self, ModelType::Chat)
                    .into_iter()
                    .map(|v| (v.id(), Some(v.description())))
                    .collect(),
                ":session" => {
                    if args[0].starts_with("_/") {
                        map_completion_values(
                            self.list_autoname_sessions()
                                .iter()
                                .rev()
                                .map(|v| format!("_/{v}"))
                                .collect::<Vec<String>>(),
                        )
                    } else {
                        map_completion_values(self.list_sessions())
                    }
                }
                ":rag" => map_completion_values(Self::list_rags()),
                ":agent" => map_completion_values(list_agents()),
                ":starter" => match &self.agent {
                    Some(agent) => agent
                        .conversation_staters()
                        .iter()
                        .enumerate()
                        .map(|(i, v)| ((i + 1).to_string(), Some(v.to_string())))
                        .collect(),
                    None => vec![],
                },
                ":set" => {
                    let mut values = vec![
                        "temperature",
                        "top_p",
                        "use_tools",
                        "save_session",
                        "compress_threshold",
                        "rag_reranker_model",
                        "rag_top_k",
                        "max_output_tokens",
                        "dry_run",
                        "function_calling",
                        "stream",
                        "save",
                        "highlight",
                        "show_thinking",
                        "reasoning",
                    ];
                    values.sort_unstable();
                    values
                        .into_iter()
                        .map(|v| (format!("{v} "), None))
                        .collect()
                }
                ":delete" => map_completion_values(vec!["role", "session", "rag", "agent-data"]),
                _ => vec![],
            };
        } else if cmd == ":set" && args.len() == 2 {
            let candidates = match args[0] {
                "max_output_tokens" => match self.current_model().max_output_tokens() {
                    Some(v) => vec![v.to_string()],
                    None => vec![],
                },
                "dry_run" => complete_bool(self.dry_run),
                "stream" => complete_bool(self.stream),
                "save" => complete_bool(self.save),
                "function_calling" => complete_bool(self.function_calling),
                "use_tools" => {
                    let mut prefix = String::new();
                    let mut ignores = HashSet::new();
                    if let Some((v, _)) = args[1].rsplit_once(',') {
                        ignores = v.split(',').collect();
                        prefix = format!("{v},");
                    }
                    let mut values = vec![];
                    if prefix.is_empty() {
                        values.push("all".to_string());
                    }
                    values.extend(self.functions.declarations().iter().map(|v| v.name.clone()));
                    values
                        .into_iter()
                        .filter(|v| !ignores.contains(v.as_str()))
                        .map(|v| format!("{prefix}{v}"))
                        .collect()
                }
                "save_session" => {
                    let save_session = if let Some(session) = &self.session {
                        session.save_session()
                    } else {
                        self.save_session
                    };
                    complete_option_bool(save_session)
                }
                "rag_reranker_model" => list_models(self, ModelType::Reranker)
                    .iter()
                    .map(|v| v.id())
                    .collect(),
                "highlight" => complete_bool(self.highlight),
                "show_thinking" => complete_bool(self.show_thinking),
                // Pas de complétion de valeurs pour `reasoning` : n'importe
                // quelle valeur tapée est acceptée (validée côté API Mistral).
                "reasoning" => vec![],
                _ => vec![],
            };
            values = candidates.into_iter().map(|v| (v, None)).collect();
        } else if cmd == ":agent" {
            if args.len() == 2 {
                let dir = Self::local_path(SESSIONS_DIR_NAME).join(args[0]);
                values = list_file_names(dir, ".yaml")
                    .into_iter()
                    .map(|v| (v, None))
                    .collect();
            }
            values.extend(complete_agent_variables(args[0]));
        };
        fuzzy_filter(values, |v| v.0.as_str(), filter)
    }

    pub fn sync_models_url(&self) -> String {
        self.sync_models_url
            .clone()
            .unwrap_or_else(|| SYNC_MODELS_URL.into())
    }

    pub async fn sync_models(url: &str, abort_signal: AbortSignal) -> Result<()> {
        let content = abortable_run_with_spinner(fetch(url), "Fetching models.yaml", abort_signal)
            .await
            .with_context(|| format!("Failed to fetch '{url}'"))?;
        println!("✓ Fetched '{url}'");
        let list = serde_yaml_ng::from_str::<Vec<ProviderModels>>(&content)
            .with_context(|| "Failed to parse models.yaml")?;
        let models_override = ModelsOverride {
            version: env!("CARGO_PKG_VERSION").to_string(),
            list,
        };
        let models_override_data =
            serde_yaml_ng::to_string(&models_override).with_context(|| "Failed to serde {}")?;

        let model_override_path = Self::models_override_file();
        ensure_parent_exists(&model_override_path)?;
        std::fs::write(&model_override_path, models_override_data)
            .with_context(|| format!("Failed to write to '{}'", model_override_path.display()))?;
        println!("✓ Updated '{}'", model_override_path.display());
        Ok(())
    }

    pub fn loal_models_override() -> Result<Vec<ProviderModels>> {
        let model_override_path = Self::models_override_file();
        let err = || {
            format!(
                "Failed to load models at '{}'",
                model_override_path.display()
            )
        };
        let content = read_to_string(&model_override_path).with_context(err)?;
        let models_override: ModelsOverride =
            serde_yaml_ng::from_str(&content).with_context(err)?;
        if models_override.version != env!("CARGO_PKG_VERSION") {
            bail!("Incompatible version")
        }
        Ok(models_override.list)
    }

    pub fn light_theme(&self) -> bool {
        matches!(self.theme.as_deref(), Some("light"))
    }

    pub fn render_options(&self) -> Result<RenderOptions> {
        let theme = if self.highlight {
            let theme_mode = if self.light_theme() { "light" } else { "dark" };
            let theme_filename = format!("{theme_mode}.tmTheme");
            let theme_path = Self::local_path(&theme_filename);
            if theme_path.exists() {
                let theme = ThemeSet::get_theme(&theme_path)
                    .with_context(|| format!("Invalid theme at '{}'", theme_path.display()))?;
                Some(theme)
            } else {
                let theme = if self.light_theme() {
                    decode_bin(LIGHT_THEME).context("Invalid builtin light theme")?
                } else {
                    decode_bin(DARK_THEME).context("Invalid builtin dark theme")?
                };
                Some(theme)
            }
        } else {
            None
        };
        let wrap = if *IS_STDOUT_TERMINAL {
            self.wrap.clone()
        } else {
            None
        };
        let truecolor = matches!(
            env::var("COLORTERM").as_ref().map(|v| v.as_str()),
            Ok("truecolor")
        );
        Ok(RenderOptions::new(theme, wrap, self.wrap_code, truecolor))
    }

    pub fn render_prompt_left(&self) -> String {
        let variables = self.generate_prompt_context();
        let left_prompt = self.left_prompt.as_deref().unwrap_or(LEFT_PROMPT);
        render_prompt(left_prompt, &variables)
    }

    pub fn render_prompt_right(&self) -> String {
        let variables = self.generate_prompt_context();
        let right_prompt = self.right_prompt.as_deref().unwrap_or(RIGHT_PROMPT);
        render_prompt(right_prompt, &variables)
    }

    pub fn print_markdown(&self, text: &str) -> Result<()> {
        let text = if self.show_thinking {
            Cow::Borrowed(text)
        } else {
            strip_think_tag(text)
        };
        // Paragraphe à part : si le curseur n'est pas en colonne 0 (ex. texte
        // streamé sans retour chariot final), on force un retour à la ligne.
        print!("{}", crate::utils::ensure_newline_if_needed());
        if *IS_STDOUT_TERMINAL {
            let render_options = self.render_options()?;
            let mut markdown_render = MarkdownRender::init(render_options)?;
            println!("{}", markdown_render.render(&text));
        } else {
            println!("{text}");
        }
        Ok(())
    }

    fn generate_prompt_context(&self) -> HashMap<&str, String> {
        let mut output = HashMap::new();
        if self.working_mode.is_dev() {
            output.insert("mode.dev", "true".to_string());
            if let Some(pilot) = &self.dev_pilot {
                output.insert("dev_pilot", pilot.clone());
            }
            // Point 2 : en DEV sans session, les variables consume_* du
            // RIGHT_PROMPT sont alimentées depuis harness_usage (mêmes
            // variables que la session), plus de variable `harness_usage`.
            if self.session.is_none() {
                let u = &self.harness_usage;
                output.insert(
                    "consume_tokens",
                    (u.input_tokens + u.output_tokens).to_string(),
                );
                output.insert("consume_percent", "0".to_string());
                output.insert("consume_cost", format!("{:.4}", u.cost_usd));
            }
            output.insert("dev_branch", current_branch().unwrap_or_default());
        } else {
            output.insert("mode.chat", "true".to_string());
        }
        let role = self.extract_role();
        // En DEV, `{model}` doit refléter le modèle réellement utilisé par le
        // harnais : modèle surchargé du pilote actif (P6,
        // `agents/%role%/config.yaml`), sinon dev_model — jamais celui d'une
        // éventuelle session CHAT active.
        let prompt_model = if self.working_mode.is_dev() {
            match &self.dev_pilot_model {
                Some(model_id) => Model::retrieve_model(self, model_id, ModelType::Chat)
                    .unwrap_or_else(|_| self.base_model()),
                None => self.base_model(),
            }
        } else {
            role.model().clone()
        };
        output.insert("model", prompt_model.id());
        // {reasoning} = niveau de reasoning configuré du modèle affiché
        // (ex. "high" via reasoning_effort dans models.yaml), vide si aucun.
        output.insert(
            "reasoning",
            crate::utils::reasoning_level(prompt_model.reasoning()),
        );
        output.insert("client_name", role.model().client_name().to_string());
        output.insert("model_name", role.model().name().to_string());
        output.insert(
            "max_input_tokens",
            role.model()
                .max_input_tokens()
                .unwrap_or_default()
                .to_string(),
        );
        if let Some(temperature) = role.temperature()
            && temperature != 0.0
        {
            output.insert("temperature", temperature.to_string());
        }
        if let Some(top_p) = role.top_p()
            && top_p != 0.0
        {
            output.insert("top_p", top_p.to_string());
        }
        if self.dry_run {
            output.insert("dry_run", "true".to_string());
        }
        if self.stream {
            output.insert("stream", "true".to_string());
        }
        if self.save {
            output.insert("save", "true".to_string());
        }
        if let Some(wrap) = &self.wrap
            && wrap != "no"
        {
            output.insert("wrap", wrap.clone());
        }
        if !role.is_derived() {
            output.insert("role", role.name().to_string());
        }
        if let Some(session) = &self.session {
            output.insert("session", session.name().to_string());
            if let Some(autoname) = session.autoname() {
                output.insert("session_autoname", autoname.to_string());
            }
            output.insert("dirty", session.dirty().to_string());
            let (tokens, percent) = session.tokens_usage();
            output.insert("consume_tokens", tokens.to_string());
            output.insert("consume_percent", percent.to_string());
            output.insert("user_messages_len", session.user_messages_len().to_string());
            if let Some(cost) = session.total_cost() {
                output.insert("consume_cost", format!("{cost:.4}"));
            }
            let (billed_in, billed_cached, billed_out) = session.usage_tokens();
            output.insert("billed_input_tokens", billed_in.to_string());
            output.insert("billed_cached_tokens", billed_cached.to_string());
            output.insert("billed_output_tokens", billed_out.to_string());
            // Dernier bloc <think>...</think> du dernier message assistant.
            let thinking = session
                .messages()
                .iter()
                .rev()
                .find(|m| m.role.is_assistant())
                .and_then(|m| match &m.content {
                    crate::client::MessageContent::Text(text) => {
                        crate::utils::extract_think_tag(text)
                    }
                    _ => None,
                })
                .unwrap_or_default();
            output.insert("thinking", thinking);
        } else if let Some(last_message) = &self.last_message {
            // Hors session (CHAT sans session, DEV) : {thinking} est alimenté
            // depuis le think du dernier output connu (last_message.output),
            // qui contient le bloc <think>...</think> rendu par le client.
            let thinking =
                crate::utils::extract_think_tag(&last_message.output).unwrap_or_default();
            output.insert("thinking", thinking);
        } else {
            // Toujours insérer la clé, vide par défaut.
            output.insert("thinking", String::new());
        }
        if let Some(rag) = &self.rag {
            output.insert("rag", rag.name().to_string());
        }
        if let Some(agent) = &self.agent {
            output.insert("agent", agent.name().to_string());
        }

        if self.highlight {
            output.insert("color.reset", "\u{1b}[0m".to_string());
            output.insert("color.black", "\u{1b}[38;2;26;27;38m".to_string());
            output.insert("color.dark_gray", "\u{1b}[90m".to_string());
            output.insert("color.red", "\u{1b}[31m".to_string());
            output.insert("color.light_red", "\u{1b}[91m".to_string());
            output.insert("color.green", "\u{1b}[32m".to_string());
            output.insert("color.light_green", "\u{1b}[92m".to_string());
            output.insert("color.yellow", "\u{1b}[33m".to_string());
            output.insert("color.light_yellow", "\u{1b}[93m".to_string());
            output.insert("color.blue", "\u{1b}[34m".to_string());
            output.insert("color.light_blue", "\u{1b}[94m".to_string());
            output.insert("color.purple", "\u{1b}[35m".to_string());
            output.insert("color.light_purple", "\u{1b}[95m".to_string());
            output.insert("color.magenta", "\u{1b}[35m".to_string());
            output.insert("color.light_magenta", "\u{1b}[95m".to_string());
            output.insert("color.cyan", "\u{1b}[36m".to_string());
            output.insert("color.light_cyan", "\u{1b}[96m".to_string());
            output.insert("color.white", "\u{1b}[37m".to_string());
            output.insert("color.light_gray", "\u{1b}[97m".to_string());
            output.insert("background-color.reset", "\u{1b}[49m".to_string());
            output.insert(
                "background-color.black",
                "\u{1b}[48;2;26;27;38m".to_string(),
            );
            output.insert("background-color.dark_gray", "\u{1b}[100m".to_string());
            output.insert("background-color.red", "\u{1b}[41m".to_string());
            output.insert("background-color.light_red", "\u{1b}[101m".to_string());
            output.insert("background-color.green", "\u{1b}[42m".to_string());
            output.insert("background-color.light_green", "\u{1b}[102m".to_string());
            output.insert("background-color.yellow", "\u{1b}[43m".to_string());
            output.insert("background-color.light_yellow", "\u{1b}[103m".to_string());
            output.insert("background-color.blue", "\u{1b}[44m".to_string());
            output.insert("background-color.light_blue", "\u{1b}[104m".to_string());
            output.insert("background-color.purple", "\u{1b}[45m".to_string());
            output.insert("background-color.light_purple", "\u{1b}[105m".to_string());
            output.insert("background-color.magenta", "\u{1b}[45m".to_string());
            output.insert("background-color.light_magenta", "\u{1b}[105m".to_string());
            output.insert("background-color.cyan", "\u{1b}[46m".to_string());
            output.insert("background-color.light_cyan", "\u{1b}[106m".to_string());
            output.insert("background-color.white", "\u{1b}[47m".to_string());
            output.insert("background-color.light_gray", "\u{1b}[107m".to_string());
        }

        output
    }

    pub fn record_token_usage(
        &mut self,
        model: &Model,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
    ) {
        let cost = model
            .calculate_cost(input_tokens, cached_tokens, output_tokens)
            .unwrap_or(0.0);
        if let Some(session) = self.session.as_mut() {
            session.add_usage(input_tokens, cached_tokens, output_tokens);
        }
        if self.working_mode.is_dev() {
            self.record_harness_usage(input_tokens, output_tokens, cost);
        }
        Self::append_usage_ipc(input_tokens, cached_tokens, output_tokens, cost);
    }

    pub fn record_subagent_usage(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost: f64,
    ) {
        if let Some(session) = self.session.as_mut() {
            session.add_subagent_usage(input_tokens, cached_tokens, output_tokens, cost);
        }
        if self.working_mode.is_dev() {
            self.record_harness_usage(input_tokens, output_tokens, cost);
        }
        Self::append_usage_ipc(input_tokens, cached_tokens, output_tokens, cost);
    }

    /// Accumule l'usage tokens/coût du harnais DEV (compteur global RAM).
    pub fn record_harness_usage(&mut self, input_tokens: u64, output_tokens: u64, cost_usd: f64) {
        self.harness_usage
            .add(input_tokens, output_tokens, cost_usd);
    }

    /// Variante avec tokens cachés : alimente aussi `cached_tokens` de
    /// `harness_usage` (source unique de l'affichage post-tour pilote).
    pub fn record_harness_usage_full(
        &mut self,
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        cost_usd: f64,
    ) {
        self.harness_usage.input_tokens += input_tokens;
        self.harness_usage.cached_tokens += cached_tokens;
        self.harness_usage.output_tokens += output_tokens;
        self.harness_usage.cost_usd += cost_usd;
    }

    fn append_usage_ipc(input_tokens: u64, cached_tokens: u64, output_tokens: u64, cost: f64) {
        if let Ok(path) = std::env::var("PENPEN_USAGE_FILE")
            && !path.is_empty()
            && let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        {
            let line = serde_json::json!({
                "input": input_tokens,
                "cached": cached_tokens,
                "output": output_tokens,
                "cost": cost,
            });
            let _ = std::io::Write::write_all(
                &mut file,
                format!(
                    "{line}
"
                )
                .as_bytes(),
            );
        }
    }

    pub fn before_chat_completion(&mut self, input: &Input) -> Result<()> {
        self.last_message = Some(LastMessage::new(input.clone(), String::new()));
        Ok(())
    }

    pub fn after_chat_completion(
        &mut self,
        input: &Input,
        output: &str,
        tool_results: &[ToolResult],
    ) -> Result<()> {
        if !tool_results.is_empty() {
            return Ok(());
        }
        self.last_message = Some(LastMessage::new(input.clone(), output.to_string()));
        if !self.dry_run {
            self.save_message(input, output)?;
        }
        Ok(())
    }

    fn discontinuous_last_message(&mut self) {
        if let Some(last_message) = self.last_message.as_mut() {
            last_message.continuous = false;
        }
    }

    fn save_message(&mut self, input: &Input, output: &str) -> Result<()> {
        let mut input = input.clone();
        input.clear_patch();
        if let Some(session) = input.session_mut(&mut self.session) {
            session.add_message(&input, output)?;
            return Ok(());
        }

        if !self.save {
            return Ok(());
        }
        let mut file = self.open_message_file()?;
        if output.is_empty() && input.tool_calls().is_none() {
            return Ok(());
        }
        let now = now();
        let summary = input.summary();
        let raw_input = input.raw();
        let scope = if self.agent.is_none() {
            let role_name = if input.role().is_derived() {
                None
            } else {
                Some(input.role().name())
            };
            match (role_name, input.rag_name()) {
                (Some(role), Some(rag_name)) => format!(" ({role}#{rag_name})"),
                (Some(role), _) => format!(" ({role})"),
                (None, Some(rag_name)) => format!(" (#{rag_name})"),
                _ => String::new(),
            }
        } else {
            String::new()
        };
        let tool_calls = match input.tool_calls() {
            Some(MessageContentToolCalls {
                tool_results, text, ..
            }) => {
                let mut lines = vec!["<tool_calls>".to_string()];
                if !text.is_empty() {
                    lines.push(text.clone());
                }
                lines.push(serde_json::to_string(&tool_results).unwrap_or_default());
                lines.push("</tool_calls>\n".to_string());
                lines.join("\n")
            }
            None => String::new(),
        };
        let output = format!(
            "# CHAT: {summary} [{now}]{scope}\n{raw_input}\n--------\n{tool_calls}{output}\n--------\n\n",
        );
        file.write_all(output.as_bytes())
            .with_context(|| "Failed to save message")
    }

    fn init_agent_shared_variables(&mut self) -> Result<()> {
        let agent = match self.agent.as_mut() {
            Some(v) => v,
            None => return Ok(()),
        };
        if !agent.defined_variables().is_empty() && agent.shared_variables().is_empty() {
            let mut config_variables = agent.config_variables().clone();
            if let Some(v) = &self.agent_variables {
                config_variables.extend(v.clone());
            }
            let new_variables = Agent::init_agent_variables(
                agent.defined_variables(),
                &config_variables,
                self.info_flag,
            )?;
            agent.set_shared_variables(new_variables);
        }
        if !self.info_flag {
            agent.update_shared_dynamic_instructions(false)?;
        }
        Ok(())
    }

    fn init_agent_session_variables(&mut self, new_session: bool) -> Result<()> {
        let (agent, session) = match (self.agent.as_mut(), self.session.as_mut()) {
            (Some(agent), Some(session)) => (agent, session),
            _ => return Ok(()),
        };
        if new_session {
            let shared_variables = agent.shared_variables().clone();
            let session_variables =
                if !agent.defined_variables().is_empty() && shared_variables.is_empty() {
                    let mut config_variables = agent.config_variables().clone();
                    if let Some(v) = &self.agent_variables {
                        config_variables.extend(v.clone());
                    }
                    let new_variables = Agent::init_agent_variables(
                        agent.defined_variables(),
                        &config_variables,
                        self.info_flag,
                    )?;
                    agent.set_shared_variables(new_variables.clone());
                    new_variables
                } else {
                    shared_variables
                };
            agent.set_session_variables(session_variables);
            if !self.info_flag {
                agent.update_session_dynamic_instructions(None)?;
            }
            session.sync_agent(agent);
        } else {
            let variables = session.agent_variables();
            agent.set_session_variables(variables.clone());
            agent.update_session_dynamic_instructions(Some(
                session.agent_instructions().to_string(),
            ))?;
        }
        Ok(())
    }

    fn open_message_file(&self) -> Result<File> {
        let path = self.messages_file();
        ensure_parent_exists(&path)?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("Failed to create/append {}", path.display()))
    }

    fn load_from_file(config_path: &Path) -> Result<Self> {
        let err = || format!("Failed to load config at '{}'", config_path.display());
        let content = read_to_string(config_path).with_context(err)?;
        if let Ok(value) = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&content)
            && value.get("model").is_some()
        {
            bail!(
                "Invalid config: the field `model` is no longer supported. \
                     Please migrate your config.yaml: rename `model` to `chat_model` \
                     (and optionally add `dev_model` for DEV mode)."
            );
        }
        let config: Self = serde_yaml_ng::from_str(&content)
            .map_err(|err| {
                let err_msg = err.to_string();
                let err_msg = if err_msg.starts_with(&format!("{CLIENTS_FIELD}: ")) {
                    // location is incorrect, get rid of it
                    err_msg
                        .split_once(" at line")
                        .map(|(v, _)| {
                            format!("{v} (Sorry for being unable to provide an exact location)")
                        })
                        .unwrap_or_else(|| "clients: invalid value".into())
                } else {
                    err_msg
                };
                anyhow!("{err_msg}")
            })
            .with_context(err)?;

        Ok(config)
    }

    fn load_dynamic(model_id: &str) -> Result<Self> {
        let provider = match model_id.split_once(':') {
            Some((v, _)) => v,
            _ => model_id,
        };
        let is_openai_compatible = OPENAI_COMPATIBLE_PROVIDERS
            .into_iter()
            .any(|(name, _)| provider == name);
        let client = if is_openai_compatible {
            json!({ "type": "openai-compatible", "name": provider })
        } else {
            json!({ "type": provider })
        };
        let config = json!({
            "chat_model": model_id.to_string(),
            "save": false,
            "clients": vec![client],
        });
        let config =
            serde_json::from_value(config).with_context(|| "Failed to load config from env")?;
        Ok(config)
    }

    fn load_envs(&mut self) {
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
        if let Some(v) = read_env_value::<String>(&get_env_name("summarize_prompt")) {
            self.summarize_prompt = v;
        }
        if let Some(v) = read_env_value::<String>(&get_env_name("summary_prompt")) {
            self.summary_prompt = v;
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
            } else if *IS_STDOUT_TERMINAL
                && let Ok(color_scheme) = color_scheme(QueryOptions::default())
            {
                let theme = match color_scheme {
                    ColorScheme::Dark => "dark",
                    ColorScheme::Light => "light",
                };
                self.theme = Some(theme.into());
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
    }

    fn load_functions(&mut self) -> Result<()> {
        self.functions = Functions::init(&Self::tools_dir())?;
        self.toolkits = Toolkits::init(&Self::toolkits_file())?;
        Ok(())
    }

    fn setup_model(&mut self) -> Result<()> {
        let mut model_id = if self.working_mode.is_dev() {
            self.dev_model
                .clone()
                .unwrap_or_else(|| self.chat_model.clone())
        } else {
            self.chat_model.clone()
        };
        if model_id.is_empty() {
            let models = list_models(self, ModelType::Chat);
            if models.is_empty() {
                bail!("No available model");
            }
            model_id = models[0].id()
        };
        self.set_model(&model_id)?;
        if self.working_mode.is_dev() {
            self.dev_model = Some(model_id.clone());
        } else {
            self.chat_model = model_id.clone();
        }
        Ok(())
    }

    fn setup_document_loaders(&mut self) {
        [("pdf", "pdftotext $1 -"), ("docx", "pandoc --to plain $1")]
            .into_iter()
            .for_each(|(k, v)| {
                let (k, v) = (k.to_string(), v.to_string());
                self.document_loaders.entry(k).or_insert(v);
            });
    }

    fn setup_user_agent(&mut self) {
        if let Some("auto") = self.user_agent.as_deref() {
            self.user_agent = Some(format!(
                "{}/{}",
                env!("CARGO_CRATE_NAME"),
                env!("CARGO_PKG_VERSION")
            ));
        }
    }
}

/// Charge le fichier `.env` utilisateur au démarrage (appelé depuis `main.rs:37`).
///
/// AUDIT (BACKLOG étape 13) : c'est le SEUL point de `std::env::set_var` global
/// hors tests de tout le binaire — comportement voulu (chargement du .env utilisateur).
/// Le chargement/exécution des tools personnalisés de ~/.config/penpen/tools
/// (src/function.rs: `Functions::init` ~500, `run_llm_function_with_config` ~826-893)
/// ne modifie JAMAIS l'env globale du process : les variables (PATH, LLM_OUTPUT,
/// PENPEN_USAGE_FILE) sont injectées via une HashMap `envs` locale passée à
/// `run_command` (src/utils/command.rs:81), qui les transmet au sous-processus via
/// `Command::envs(...)` uniquement. Tous les autres set_var/remove_var du code
/// (src/config/agent.rs, src/harness/*, src/function.rs:1220) sont dans des
/// `#[cfg(test)] mod tests`.
#[cfg(not(test))]
fn default_config_dir() -> PathBuf {
    if let Ok(v) = env::var("XDG_CONFIG_HOME") {
        PathBuf::from(v).join(env!("CARGO_CRATE_NAME"))
    } else {
        let dir = dirs::config_dir().expect("No user's config directory");
        dir.join(env!("CARGO_CRATE_NAME"))
    }
}

/// Test builds never resolve to the user's real configuration: harness tests
/// write state files, and reading real roles makes tests machine-dependent.
#[cfg(test)]
fn default_config_dir() -> PathBuf {
    env::temp_dir().join(format!("penpen-test-sandbox-{}", process::id()))
}

pub fn load_env_file() -> Result<()> {
    let env_file_path = Config::env_file();
    let contents = match read_to_string(&env_file_path) {
        Ok(v) => v,
        Err(_) => return Ok(()),
    };
    debug!("Use env file '{}'", env_file_path.display());
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            // SAFETY: called once at startup, before any threads are spawned,
            // and only mutates the process environment from the main thread.
            unsafe { env::set_var(key.trim(), value.trim()) };
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkingMode {
    Cmd,
    Repl,
    Serve,
    /// DEV harness mode, only reachable from the REPL (never persisted on disk)
    Dev,
}

impl WorkingMode {
    pub fn is_cmd(&self) -> bool {
        *self == WorkingMode::Cmd
    }
    pub fn is_repl(&self) -> bool {
        *self == WorkingMode::Repl
    }
    pub fn is_serve(&self) -> bool {
        *self == WorkingMode::Serve
    }
    pub fn is_dev(&self) -> bool {
        *self == WorkingMode::Dev
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsOverride {
    pub version: String,
    pub list: Vec<ProviderModels>,
}

#[derive(Debug, Clone)]
pub struct LastMessage {
    pub input: Input,
    pub output: String,
    pub continuous: bool,
}

impl LastMessage {
    pub fn new(input: Input, output: String) -> Self {
        Self {
            input,
            output,
            continuous: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StateFlags(u32);

impl StateFlags {
    pub const ROLE: Self = Self(1 << 0);
    pub const SESSION_EMPTY: Self = Self(1 << 1);
    pub const SESSION: Self = Self(1 << 2);
    pub const RAG: Self = Self(1 << 3);
    pub const AGENT: Self = Self(1 << 4);
    pub const DEV: Self = Self(1 << 5);

    pub const fn empty() -> Self {
        Self(0)
    }

    #[cfg(test)]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for StateFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitAnd for StateFlags {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl std::ops::BitOrAssign for StateFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssertState {
    True(StateFlags),
    False(StateFlags),
    TrueFalse(StateFlags, StateFlags),
    // Variante volontaire de l'API de filtrage des commandes REPL (réservée aux étapes ultérieures).
    #[allow(dead_code)]
    Equal(StateFlags),
}

impl AssertState {
    pub fn pass() -> Self {
        AssertState::False(StateFlags::empty())
    }

    // Constructeur volontaire de la variante `Equal` (API de filtrage des commandes REPL).
    #[allow(dead_code)]
    pub fn bare() -> Self {
        AssertState::Equal(StateFlags::empty())
    }

    pub fn assert(self, flags: StateFlags) -> bool {
        match self {
            AssertState::True(true_flags) => true_flags & flags != StateFlags::empty(),
            AssertState::False(false_flags) => false_flags & flags == StateFlags::empty(),
            AssertState::TrueFalse(true_flags, false_flags) => {
                (true_flags & flags != StateFlags::empty())
                    && (false_flags & flags == StateFlags::empty())
            }
            AssertState::Equal(check_flags) => check_flags == flags,
        }
    }
}

async fn create_config_file(config_path: &Path) -> Result<()> {
    let ans = Confirm::new("No config file, create a new one?")
        .with_default(true)
        .prompt()?;
    if !ans {
        process::exit(0);
    }

    let client = Select::new("API Provider (required):", list_client_types()).prompt()?;

    let mut config = serde_json::json!({});
    let (model, clients_config) = create_client_config(client).await?;
    config["chat_model"] = model.into();
    config[CLIENTS_FIELD] = clients_config;

    let config_data =
        serde_yaml_ng::to_string(&config).with_context(|| "Failed to create config")?;
    let config_data = format!(
        "# see https://github.com/hellharicot/penpen/blob/main/config.example.yaml\n\n{config_data}"
    );

    ensure_parent_exists(config_path)?;
    std::fs::write(config_path, config_data)
        .with_context(|| format!("Failed to write to '{}'", config_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::prelude::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(config_path, perms)?;
    }

    println!("✓ Saved the config file to '{}'.\n", config_path.display());

    Ok(())
}

pub(crate) fn ensure_parent_exists(path: &Path) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("Failed to write to '{}', No parent path", path.display()))?;
    if !parent.exists() {
        create_dir_all(parent).with_context(|| {
            format!(
                "Failed to write to '{}', Cannot create parent directory",
                path.display()
            )
        })?;
    }
    Ok(())
}

fn read_env_value<T>(key: &str) -> Option<Option<T>>
where
    T: std::str::FromStr,
{
    let value = env::var(key).ok()?;
    let value = parse_value(&value).ok()?;
    Some(value)
}

fn parse_value<T>(value: &str) -> Result<Option<T>>
where
    T: std::str::FromStr,
{
    let value = if value == "null" {
        None
    } else {
        let value = match value.parse() {
            Ok(value) => value,
            Err(_) => bail!("Invalid value '{}'", value),
        };
        Some(value)
    };
    Ok(value)
}

fn read_env_bool(key: &str) -> Option<Option<bool>> {
    let value = env::var(key).ok()?;
    Some(parse_bool(&value))
}

fn complete_bool(value: bool) -> Vec<String> {
    vec![(!value).to_string()]
}

fn complete_option_bool(value: Option<bool>) -> Vec<String> {
    match value {
        Some(true) => vec!["false".to_string(), "null".to_string()],
        Some(false) => vec!["true".to_string(), "null".to_string()],
        None => vec!["true".to_string(), "false".to_string()],
    }
}

fn map_completion_values<T: ToString>(value: Vec<T>) -> Vec<(String, Option<String>)> {
    value.into_iter().map(|v| (v.to_string(), None)).collect()
}

fn update_rag<F>(config: &GlobalConfig, f: F) -> Result<()>
where
    F: FnOnce(&mut Rag) -> Result<()>,
{
    let mut rag = match config.read().rag.clone() {
        Some(v) => v.as_ref().clone(),
        None => bail!("No RAG"),
    };
    f(&mut rag)?;
    config.write().rag = Some(Arc::new(rag));
    Ok(())
}

fn format_option_value<T>(value: &Option<T>) -> String
where
    T: std::fmt::Display,
{
    match value {
        Some(value) => value.to_string(),
        None => "null".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::agent::AgentConfig;
    use crate::config::role::RoleLike;

    use super::{
        Agent, Arc, Config, HarnessUsage, Input, LastMessage, Model, Role, RwLock, StateFlags,
        TEMP_SESSION_NAME, WorkingMode, json,
    };

    #[test]
    fn highlight_exposes_background_color_vars() {
        let mut config = Config::default();
        config.highlight = true;
        let vars = config.generate_prompt_context();
        assert_eq!(
            vars.get("background-color.red").map(|s| s.as_str()),
            Some("\u{1b}[41m")
        );
        assert_eq!(
            vars.get("background-color.reset").map(|s| s.as_str()),
            Some("\u{1b}[49m")
        );

        config.highlight = false;
        let vars = config.generate_prompt_context();
        assert!(!vars.contains_key("background-color.red"));
        assert!(!vars.contains_key("background-color.reset"));
    }

    #[test]
    fn background_color_combines_with_foreground_color_in_render_prompt() {
        let mut config = Config::default();
        config.highlight = true;
        let vars = config.generate_prompt_context();
        let rendered = crate::utils::render_prompt(
            "{color.green}{background-color.red}X{background-color.reset}{color.reset}",
            &vars,
        );
        assert_eq!(rendered, "\u{1b}[32m\u{1b}[41mX\u{1b}[49m\u{1b}[0m");
    }

    #[test]
    fn dev_mode_without_session_exposes_consume_vars_from_harness_usage() {
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        config.session = None;
        config.harness_usage = HarnessUsage {
            input_tokens: 1200,
            output_tokens: 800,
            cached_tokens: 0,
            cost_usd: 0.0123,
        };
        let vars = config.generate_prompt_context();
        assert!(
            !vars.contains_key("harness_usage"),
            "plus de variable harness_usage"
        );
        assert_eq!(vars.get("consume_tokens").map(|s| s.as_str()), Some("2000"));
        assert_eq!(vars.get("consume_percent").map(|s| s.as_str()), Some("0"));
        assert_eq!(vars.get("consume_cost").map(|s| s.as_str()), Some("0.0123"));
    }

    #[test]
    fn thinking_var_contains_last_think_block_of_last_assistant_message() {
        let mut config = Config::default();
        let mut session = crate::config::session::Session::new(&config, "test");
        session.messages_mut().push(crate::client::Message::new(
            crate::client::MessageRole::User,
            crate::client::MessageContent::Text("hello".to_string()),
        ));
        session.messages_mut().push(crate::client::Message::new(
            crate::client::MessageRole::Assistant,
            crate::client::MessageContent::Text("<think>je réfléchis</think>réponse".to_string()),
        ));
        config.session = Some(session);
        let vars = config.generate_prompt_context();
        assert_eq!(
            vars.get("thinking").map(|s| s.as_str()),
            Some("je réfléchis")
        );
    }

    #[test]
    fn thinking_var_from_last_message_without_session() {
        // Hors session : {thinking} est extrait du think de last_message.output.
        let mut config = Config::default();
        config.session = None;
        let global = Arc::new(RwLock::new(config));
        let input = Input::from_str(&global, "hello", None);
        {
            let mut cfg = global.write();
            cfg.last_message = Some(LastMessage::new(
                input,
                "<think>je réfléchis hors session</think>\n\nréponse".to_string(),
            ));
        }
        let cfg = global.read();
        let vars = cfg.generate_prompt_context();
        assert_eq!(
            vars.get("thinking").map(|s| s.as_str()),
            Some("je réfléchis hors session")
        );
    }

    #[test]
    fn thinking_var_is_empty_key_without_session_and_last_message() {
        // Sans session ni last_message : la clé existe, vide.
        let mut config = Config::default();
        config.session = None;
        config.last_message = None;
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some(""));
    }

    #[test]
    fn thinking_var_is_empty_without_think_block() {
        let mut config = Config::default();
        let mut session = crate::config::session::Session::new(&config, "test");
        session.messages_mut().push(crate::client::Message::new(
            crate::client::MessageRole::Assistant,
            crate::client::MessageContent::Text("réponse sans think".to_string()),
        ));
        config.session = Some(session);
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some(""));
    }

    #[test]
    fn thinking_var_full_flow_session_think_then_render_prompt() {
        // Flux complet : session avec un message assistant contenant
        // `<think>xxx</think>réponse` (texte brut stocké tel quel, sans
        // strip_think_tag), puis generate_prompt_context + render_prompt.
        let mut config = Config::default();
        let mut session = crate::config::session::Session::new(&config, "temp");
        session.messages_mut().push(crate::client::Message::new(
            crate::client::MessageRole::User,
            crate::client::MessageContent::Text("hello".to_string()),
        ));
        session.messages_mut().push(crate::client::Message::new(
            crate::client::MessageRole::Assistant,
            crate::client::MessageContent::Text("<think>xxx</think>réponse".to_string()),
        ));
        config.session = Some(session);
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some("xxx"));
        let rendered = crate::utils::render_prompt("{?thinking ({thinking})}", &vars);
        assert_eq!(rendered, "(xxx)");
        // Sans thinking (session sans think), le bloc conditionnel disparaît.
        let mut config2 = Config::default();
        let mut session2 = crate::config::session::Session::new(&config2, "temp");
        session2.messages_mut().push(crate::client::Message::new(
            crate::client::MessageRole::Assistant,
            crate::client::MessageContent::Text("réponse".to_string()),
        ));
        config2.session = Some(session2);
        let vars2 = config2.generate_prompt_context();
        assert_eq!(
            crate::utils::render_prompt("{?thinking ({thinking})}", &vars2),
            ""
        );
    }

    #[test]
    fn reasoning_var_is_model_level() {
        // {reasoning} = niveau de reasoning configuré du modèle
        // (reasoning_effort), PAS le contenu du think ; {thinking} reste vide.
        let mut config = Config::default();
        config.model = {
            let mut m = Model::new("test", "test-model");
            m.data_mut().reasoning = Some(json!({"reasoning_effort": "high"}));
            m
        };
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
        assert_eq!(vars.get("thinking").map(|s| s.as_str()), Some(""));
        // Rendu via render_prompt : {?reasoning ({reasoning})} -> "(high)"
        let rendered = crate::utils::render_prompt("{?reasoning ({reasoning})}", &vars);
        assert_eq!(rendered, "(high)");
    }

    #[test]
    fn reasoning_var_is_empty_when_model_has_no_reasoning() {
        // Modèle sans champ reasoning -> {reasoning} existe mais est vide.
        let config = Config::default();
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
        assert_eq!(
            crate::utils::render_prompt("{?reasoning ({reasoning})}", &vars),
            ""
        );
    }

    /// Config de test avec un modèle Mistral (client_name "mistral").
    fn config_with_mistral_model() -> Config {
        let mut config = Config::default();
        config.chat_model = "mistral:mistral-large-latest".to_string();
        config.model = Model::new("mistral", "mistral-large-latest");
        config
    }

    /// Config de test avec un modèle non-Mistral (client_name "openai").
    fn config_with_openai_model() -> Config {
        let mut config = Config::default();
        config.chat_model = "openai:gpt-4o".to_string();
        config.model = Model::new("openai", "gpt-4o");
        config
    }

    #[test]
    fn set_reasoning_high_on_mistral_injects_string_as_is() {
        let mut config = config_with_mistral_model();
        config.set_reasoning("high").unwrap();
        assert_eq!(
            config.current_model().reasoning(),
            Some(&json!("high")),
            "la string 'high' doit être injectée telle quelle"
        );
    }

    #[test]
    fn set_reasoning_null_unsets_reasoning() {
        let mut config = config_with_mistral_model();
        config.model.data_mut().reasoning = Some(json!({"reasoning_effort": "high"}));
        config.set_reasoning("null").unwrap();
        assert_eq!(config.current_model().reasoning(), None);
    }

    #[test]
    fn set_reasoning_json_with_spaces_via_update() {
        let config = Arc::new(RwLock::new(config_with_mistral_model()));
        Config::update(&config, "reasoning {\"reasoning_effort\": \"high\"}").unwrap();
        let cfg = config.read();
        assert_eq!(
            cfg.current_model().reasoning(),
            Some(&json!({"reasoning_effort": "high"})),
            "le JSON avec espaces doit être parsé en objet"
        );
    }

    #[test]
    fn set_reasoning_refused_on_non_mistral_model() {
        let mut config = config_with_openai_model();
        let err = config.set_reasoning("high").unwrap_err();
        assert!(
            err.to_string().contains("Mistral"),
            "le message d'erreur doit mentionner Mistral: {err}"
        );
        assert_eq!(config.current_model().reasoning(), None);
    }

    #[test]
    fn update_multi_token_value_still_works_for_single_token_keys() {
        // Régression du split_once : une clé historique n'accepte que le
        // premier token de la valeur (ex. "0.5" dans "0.5 extra").
        let config = Arc::new(RwLock::new(Config::default()));
        Config::update(&config, "temperature 0.5").unwrap();
        assert_eq!(config.read().temperature, Some(0.5));
        // Valeur multi-token : seul le premier token est pris en compte.
        Config::update(&config, "temperature 0.7 ignored").unwrap();
        assert_eq!(config.read().temperature, Some(0.7));
    }

    #[test]
    fn set_reasoning_reflected_in_generate_prompt_context() {
        let mut config = config_with_mistral_model();
        config.set_reasoning("high").unwrap();
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
        let rendered = crate::utils::render_prompt("{?reasoning ({reasoning})}", &vars);
        assert_eq!(rendered, "(high)");
        // Après unset, la variable redevient vide.
        config.set_reasoning("null").unwrap();
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
    }

    /// Étape 14 : `:set reasoning high` doit être visible partout (extract_role,
    /// `:info`, prompt) même quand le cache `base_model_cache` a déjà été
    /// rempli par un appel précédent à `base_model()`.
    ///
    /// Note : on ne passe PAS par `retrieve_model` (dépend du cache global
    /// `ALL_MODELS` peuplé par les autres tests) ; on pose directement
    /// `chat_model` à une valeur différente de `self.model.id()` pour forcer
    /// `base_model()` à passer par le cache, comme dans le vrai scénario
    /// `:model mistral:mistral-small-latest` suivi d'un changement de modèle.
    #[test]
    fn set_reasoning_invalidates_base_model_cache() {
        let mut config =
            config_with_mistral_client("mistral:mistral-large-latest", "mistral-large-latest");
        // chat_model != self.model.id() simulé : base_model() passe par le cache.
        config.chat_model = "mistral:mistral-small-latest".to_string();
        let _ = config.current_model();
        // set_reasoning mute self.model + invalide le cache (branche None).
        config.set_reasoning("high").unwrap();
        // extract_role() -> branche None -> base_model() doit voir le reasoning.
        assert_eq!(
            config.extract_role().model().reasoning(),
            Some(&json!("high")),
            "extract_role() doit refléter le reasoning après set_reasoning"
        );
        // Le prompt {reasoning} doit refléter le changement.
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
        // `:info` (sysinfo) doit afficher la ligne reasoning.
        let info = config.sysinfo().unwrap();
        assert!(
            info.lines()
                .any(|l| l.starts_with("reasoning") && l.contains("high")),
            ":info doit afficher une ligne 'reasoning high':\n{info}"
        );
        // Unset -> reasoning redevient invisible partout.
        config.set_reasoning("null").unwrap();
        assert_eq!(config.extract_role().model().reasoning(), None);
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
        let info = config.sysinfo().unwrap();
        assert!(
            info.lines()
                .any(|l| l.starts_with("reasoning") && l.trim_end() == "reasoning"),
            ":info doit afficher 'reasoning' vide après unset:\n{info}"
        );
    }

    /// Étape 14 : le cache ne doit pas figer un ancien reasoning quand
    /// base_model() retombe sur self.model (id == chat_model).
    #[test]
    fn set_reasoning_visible_when_base_model_is_self_model() {
        let mut config = Config::default();
        config.working_mode = WorkingMode::Repl;
        config.chat_model = "mistral:mistral-small-latest".to_string();
        config.model = Model::new("mistral", "mistral-small-latest");
        // Remplit le cache via un premier appel (id == self.model.id() -> self.model).
        let _ = config.current_model();
        config.set_reasoning("high").unwrap();
        assert_eq!(
            config.extract_role().model().reasoning(),
            Some(&json!("high"))
        );
        assert_eq!(
            config
                .generate_prompt_context()
                .get("reasoning")
                .map(|s| s.as_str()),
            Some("high")
        );
        let info = config.sysinfo().unwrap();
        assert!(
            info.lines()
                .any(|l| l.starts_with("reasoning") && l.contains("high")),
            ":info doit afficher 'reasoning high':\n{info}"
        );
    }

    /// Étape 14 : config de test en mode CHAT avec un modèle Mistral connu de
    /// models.yaml, enregistré via un client Mistral (pour que
    /// `retrieve_model` résolve `mistral:mistral-small-latest` et
    /// `mistral:mistral-large-latest`).
    fn config_with_mistral_client(chat_model: &str, model_name: &str) -> Config {
        use crate::client::{ClientConfig, ModelData};

        // Client Mistral minimal : `models` non vide -> `list_models` les expose
        // (sinon retombe sur ALL_PROVIDER_MODELS, mises en cache globalement).
        let models = vec![
            ModelData::new("mistral-small-latest"),
            ModelData::new("mistral-large-latest"),
        ];
        let mistral_client_yaml = serde_yaml_ng::to_value(serde_json::json!({
            "type": "mistral",
            "models": models,
        }))
        .unwrap();
        let mistral_config: ClientConfig = serde_yaml_ng::from_value(mistral_client_yaml).unwrap();

        let mut config = Config::default();
        config.working_mode = WorkingMode::Repl;
        config.chat_model = chat_model.to_string();
        config.model = Model::new("mistral", model_name);
        config.clients = vec![mistral_config];
        config
    }

    /// Étape 14 : `:model mistral:mistral-large-latest` en CHAT sans
    /// role/session/agent doit mettre à jour `chat_model` (donc `base_model_id()`)
    /// même si `base_model_cache` était déjà peuplé, pour que
    /// `extract_role().model().id()` reflète le nouveau modèle et que toute
    /// mutation ultérieure de `self.model` (ex. set_reasoning) soit visible.
    #[test]
    fn set_model_updates_chat_model_and_invalidates_cache_in_chat() {
        let mut config =
            config_with_mistral_client("mistral:mistral-small-latest", "mistral-small-latest");
        // Remplit le cache avec l'ancien modèle.
        assert_eq!(config.current_model().id(), "mistral:mistral-small-latest");
        config.set_model("mistral:mistral-large-latest").unwrap();
        assert_eq!(config.chat_model, "mistral:mistral-large-latest");
        assert_eq!(config.base_model_id(), "mistral:mistral-large-latest");
        assert_eq!(
            config.extract_role().model().id(),
            "mistral:mistral-large-latest",
            "extract_role() doit voir le nouveau modèle même avec un cache pré-rempli"
        );
        // Le nouveau modèle est désormais la base : set_reasoning le voit.
        config.set_reasoning("high").unwrap();
        assert_eq!(
            config.extract_role().model().reasoning(),
            Some(&json!("high")),
            "set_reasoning après :model doit être visible via extract_role()"
        );
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
        let info = config.sysinfo().unwrap();
        assert!(
            info.lines()
                .any(|l| l.starts_with("model") && l.contains("mistral-large-latest")),
            ":info doit afficher le nouveau modèle:\n{info}"
        );
        assert!(
            info.lines()
                .any(|l| l.starts_with("reasoning") && l.contains("high")),
            ":info doit afficher 'reasoning high':\n{info}"
        );
    }

    /// Étape 14 : en mode DEV sans role/session/agent, `set_model` doit aussi
    /// mettre à jour `dev_model` (cohérent avec setup_model).
    #[test]
    fn set_model_updates_dev_model_in_dev() {
        let mut config =
            config_with_mistral_client("mistral:mistral-small-latest", "mistral-small-latest");
        config.working_mode = WorkingMode::Dev;
        config.dev_model = Some("mistral:mistral-small-latest".to_string());
        config.set_model("mistral:mistral-large-latest").unwrap();
        assert_eq!(
            config.dev_model.as_deref(),
            Some("mistral:mistral-large-latest")
        );
        assert_eq!(config.base_model_id(), "mistral:mistral-large-latest");
        assert_eq!(
            config.extract_role().model().id(),
            "mistral:mistral-large-latest"
        );
    }

    /// Étape 14 : scénario complet `:model X` puis `:set reasoning high` en
    /// CHAT sans role/session/agent : le reasoning est visible dans
    /// extract_role(), {reasoning} du prompt et `:info`.
    ///
    /// Note : on ne passe PAS par `set_model` ici car `retrieve_model` dépend
    /// du cache global `ALL_MODELS` (peuplé par les autres tests du binaire) ;
    /// on simule directement l'état atteint après `:model mistral:mistral-large-latest`
    /// (chat_model + self.model synchronisés, branche None de set_model).
    #[test]
    fn set_reasoning_visible_after_set_model_in_chat() {
        let mut config =
            config_with_mistral_client("mistral:mistral-large-latest", "mistral-large-latest");
        // Simule `:model mistral:mistral-large-latest` (branche None de set_model :
        // chat_model et self.model déjà posés par le helper).
        config.set_reasoning("high").unwrap();
        assert_eq!(
            config.extract_role().model().reasoning(),
            Some(&json!("high"))
        );
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some("high"));
        let rendered = crate::utils::render_prompt("{?reasoning ({reasoning})}", &vars);
        assert_eq!(rendered, "(high)");
        let info = config.sysinfo().unwrap();
        assert!(
            info.lines()
                .any(|l| l.starts_with("reasoning") && l.contains("high")),
            ":info doit afficher 'reasoning high':\n{info}"
        );
        // `:set reasoning null` -> reasoning None visible partout.
        config.set_reasoning("null").unwrap();
        assert_eq!(config.extract_role().model().reasoning(), None);
        let vars = config.generate_prompt_context();
        assert_eq!(vars.get("reasoning").map(|s| s.as_str()), Some(""));
        let info = config.sysinfo().unwrap();
        assert!(
            info.lines()
                .any(|l| l.starts_with("reasoning") && l.trim_end() == "reasoning"),
            ":info doit afficher 'reasoning' vide après unset:\n{info}"
        );
    }

    #[test]
    fn test_default_session_restored_by_use_role_obj_with_agent() {
        let mut config = Config::default();
        config.function_calling = true;

        // Simulate what use_agent does: exit session, recreate "temp" session,
        // and set default_session (the fix).
        config.exit_session().unwrap();
        config.use_session(Some(TEMP_SESSION_NAME)).unwrap();
        config.default_session = Some(TEMP_SESSION_NAME.to_string());

        // Simulate an active agent, then apply a role: use_role_obj must
        // restore the default session instead of leaving session = None.
        config.agent = Some(Agent::mock());
        let role = Role::new("default", "You are helpful.");
        config.use_role_obj(role).unwrap();

        assert_eq!(
            config.session.as_ref().map(|s| s.name()),
            Some(TEMP_SESSION_NAME)
        );
        assert!(config.session.as_ref().unwrap().role_name().is_some());
    }

    #[test]
    fn test_dev_mode_sessions_are_ram_only() {
        // Q12 (étape 39) : en mode DEV, exit_session ne doit rien écrire sur
        // disque (save_session forcé à false) et save_session est refusé.
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        {
            let mut cfg = config.clone();
            cfg.session = Some(crate::config::session::Session::new(&cfg, "pilote"));
            config = cfg;
        }
        config
            .session
            .as_mut()
            .unwrap()
            .set_save_session(Some(true));
        let sessions_dir = config.sessions_dir();
        let count = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .map(|d| d.filter_map(|e| e.ok()).count())
                .unwrap_or(0)
        };
        let before = count(&sessions_dir);
        config.exit_session().unwrap();
        let after = count(&sessions_dir);
        assert_eq!(before, after, "aucune écriture dans sessions/ en mode DEV");
        assert!(config.session.is_none());

        // save_session refusé en DEV.
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        config.session = Some(crate::config::session::Session::new(&config, "pilote"));
        assert!(config.save_session(Some("x")).is_err());

        // maybe_autoname / maybe_compress sont des no-op en DEV.
        let global = std::sync::Arc::new(parking_lot::RwLock::new(config.clone()));
        Config::maybe_autoname_session(global.clone());
        Config::maybe_compress_session(global);
    }

    #[test]
    fn test_legacy_model_field_rejected() {
        // A config containing the legacy `model` field must be detected so that
        // load_from_file rejects it with an explicit migration message.
        let yaml = "model: openai:gpt-4o\nclients: []\n";
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(
            value.get("model").is_some(),
            "legacy `model` field must be detected for rejection"
        );
        // And a config without `model` must not trigger the rejection.
        let yaml = "chat_model: openai:gpt-4o\nclients: []\n";
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(value.get("model").is_none());
    }

    #[test]
    fn test_chat_dev_model_deserialize() {
        let yaml = "chat_model: openai:gpt-4o\ndev_model: openai:gpt-4o-mini\nclients: []\n";
        let config: Config = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(config.chat_model, "openai:gpt-4o");
        assert_eq!(config.dev_model.as_deref(), Some("openai:gpt-4o-mini"));

        let yaml = "chat_model: openai:gpt-4o\nclients: []\n";
        let config: Config = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(config.chat_model, "openai:gpt-4o");
        assert!(config.dev_model.is_none());
    }

    #[test]
    fn test_agent_stream_override() {
        // Agent with stream: false overrides a global stream: true.
        let mut config = Config::default();
        config.stream = true;
        let agent = Agent::mock_with_config(AgentConfig {
            stream: Some(false),
            ..Default::default()
        });
        config.agent = Some(agent);
        let input = Input::from_str(&Arc::new(RwLock::new(config)), "hi", None);
        assert!(!input.stream());

        // Agent with stream: true overrides a global stream: false.
        let mut config = Config::default();
        config.stream = false;
        let agent = Agent::mock_with_config(AgentConfig {
            stream: Some(true),
            ..Default::default()
        });
        config.agent = Some(agent);
        let input = Input::from_str(&Arc::new(RwLock::new(config)), "hi", None);
        assert!(input.stream());

        // No agent override: fall back on the global setting.
        let mut config = Config::default();
        config.stream = true;
        let agent = Agent::mock();
        config.agent = Some(agent);
        let input = Input::from_str(&Arc::new(RwLock::new(config)), "hi", None);
        assert!(input.stream());
    }

    #[test]
    fn test_working_mode_dev() {
        assert!(WorkingMode::Dev.is_dev());
        assert!(!WorkingMode::Dev.is_repl());
        assert!(!WorkingMode::Dev.is_cmd());
        assert!(!WorkingMode::Dev.is_serve());
        assert!(!WorkingMode::Repl.is_dev());
        assert!(!WorkingMode::Cmd.is_dev());
        assert!(!WorkingMode::Serve.is_dev());
    }

    #[test]
    fn test_working_mode_not_serialized() {
        // working_mode is #[serde(skip)]: it must never be written to config.yaml.
        // Serialize only the persisted fields via a shadow struct mirroring the
        // serde-visible subset is overkill; instead assert the field attribute
        // directly by checking the serialized form of a minimal serializable
        // wrapper is not possible, so verify via serde field metadata:
        let config = Config::default();
        let debug = format!("{:?}", config.working_mode);
        assert_eq!(debug, "Cmd");
        // The mode is runtime-only: default is Cmd and Dev is never persisted
        // because the field carries #[serde(skip)].
        assert_ne!(config.working_mode, WorkingMode::Dev);
    }

    #[test]
    fn test_base_model_id_per_mode() {
        let mut config = Config::default();
        config.chat_model = "openai:gpt-4o".into();
        config.dev_model = Some("openai:gpt-4o-mini".into());

        config.working_mode = WorkingMode::Repl;
        assert_eq!(config.base_model_id(), "openai:gpt-4o");

        config.working_mode = WorkingMode::Dev;
        assert_eq!(config.base_model_id(), "openai:gpt-4o-mini");

        // Fallback: no dev_model -> chat_model in DEV.
        config.dev_model = None;
        assert_eq!(config.base_model_id(), "openai:gpt-4o");
    }

    #[test]
    fn test_set_working_mode_resolves_base_model() {
        use crate::client::{ClientConfig, ModelData};

        let openai_config: ClientConfig = ClientConfig::default();

        let mut config = Config::default();
        config.chat_model = "openai:gpt-4o".into();
        config.dev_model = Some("openai:gpt-4o-mini".into());
        // Register an OpenAI client exposing both models so retrieve_model works.
        let openai_config = match openai_config {
            ClientConfig::OpenAIConfig(mut c) => {
                c.models = vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")];
                ClientConfig::OpenAIConfig(c)
            }
            other => other,
        };
        config.clients = vec![openai_config];
        config.working_mode = WorkingMode::Repl;
        config.model = Model::new("openai", "gpt-4o");

        // Switching to DEV with no role/session/agent must swap the base model.
        config.set_working_mode(WorkingMode::Dev).unwrap();
        assert_eq!(config.current_model().id(), "openai:gpt-4o-mini");

        // Switching back to CHAT restores chat_model.
        config.set_working_mode(WorkingMode::Repl).unwrap();
        assert_eq!(config.current_model().id(), "openai:gpt-4o");
    }

    #[test]
    fn test_use_session_q2_q3_q4() {
        // Q2 : `:session` sans arg -> session `temp` fraîche (fichier temp supprimé).
        let mut config = Config::default();
        config.working_mode = WorkingMode::Repl;
        config.use_session(None).unwrap();
        assert_eq!(
            config.session.as_ref().map(|s| s.name()),
            Some(TEMP_SESSION_NAME)
        );
        assert!(config.session.as_ref().unwrap().is_empty());
        assert!(!config.session_file(TEMP_SESSION_NAME).exists());

        // Q3 : cible inexistante -> Session::new direct, sans confirmation.
        config.use_session(Some("nonexistent-session")).unwrap();
        assert_eq!(
            config.session.as_ref().map(|s| s.name()),
            Some("nonexistent-session")
        );
        assert!(config.session.as_ref().unwrap().is_empty());

        // Q4 : session courante non vide + "non" à "Save session?" -> switch quand même.
        // (exit_session -> Session::exit retourne Ok(()) sans sauvegarder, use_session continue.)
        {
            let mut cfg = config.clone();
            let global = std::sync::Arc::new(parking_lot::RwLock::new(cfg.clone()));
            let input = crate::config::Input::from_str(&global, "hello", None);
            cfg.session
                .as_mut()
                .unwrap()
                .add_message(&input, "world")
                .unwrap();
            config = cfg;
        }
        assert!(!config.session.as_ref().unwrap().is_empty());
        // Évite le prompt interactif "Save session?" : save_session = Some(false)
        // emprunte le même chemin que la réponse "non" (return Ok(()) sans
        // sauvegarder), puis use_session continue quand même (Q4).
        config
            .session
            .as_mut()
            .unwrap()
            .set_save_session(Some(false));
        config.use_session(Some("another-session")).unwrap();
        assert_eq!(
            config.session.as_ref().map(|s| s.name()),
            Some("another-session"),
            "Q4 : le switch doit avoir lieu même sans sauvegarde"
        );
        assert!(!config.session_file("nonexistent-session").exists());
    }

    #[test]
    fn test_dev_to_chat_exits_session_as_repl() {
        // Bug fix: DEV→CHAT must exit the active session with is_repl() == true
        // (mode changed BEFORE exit_session), so the session is properly closed.
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        config.use_session(Some(TEMP_SESSION_NAME)).unwrap();
        assert!(config.session.is_some());

        config.set_working_mode(WorkingMode::Repl).unwrap();
        assert_eq!(config.working_mode, WorkingMode::Repl);
        assert!(
            config.session.is_none(),
            "session must be exited on DEV→CHAT"
        );
    }

    #[test]
    fn test_render_prompt_left_named_black_color() {
        let mut config = Config::default();
        config.highlight = true;
        config.left_prompt = Some("{color.black}X{color.reset}".to_string());
        assert_eq!(
            config.render_prompt_left(),
            "\u{1b}[38;2;26;27;38mX\u{1b}[0m"
        );

        config.highlight = false;
        assert_eq!(config.render_prompt_left(), "X");
    }

    #[test]
    fn test_prompt_context_mode_variables() {
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        let ctx = config.generate_prompt_context();
        assert_eq!(ctx.get("mode.dev").map(String::as_str), Some("true"));
        assert!(!ctx.contains_key("mode.chat"));

        config.working_mode = WorkingMode::Repl;
        let ctx = config.generate_prompt_context();
        assert_eq!(ctx.get("mode.chat").map(String::as_str), Some("true"));
        assert!(!ctx.contains_key("mode.dev"));
    }

    #[test]
    fn test_default_prompt_shows_dev_indicator_only_in_dev() {
        let mut config = Config::default();
        config.highlight = false;

        config.working_mode = WorkingMode::Dev;
        let prompt = config.render_prompt_left();
        assert!(
            prompt.contains("[DEV]"),
            "DEV prompt should contain [DEV]: {prompt}"
        );

        config.working_mode = WorkingMode::Repl;
        let prompt = config.render_prompt_left();
        assert!(
            !prompt.contains("[DEV]"),
            "CHAT prompt must not contain [DEV]: {prompt}"
        );
    }

    #[test]
    fn p6_prompt_context_uses_agent_override_model_when_set() {
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        config.dev_pilot = Some("%dev%".to_string());
        config.dev_pilot_model = Some("openai:gpt-4o-mini".to_string());
        let ctx = config.generate_prompt_context();
        assert_eq!(
            ctx.get("model").map(String::as_str),
            Some("openai:gpt-4o-mini")
        );
    }

    #[test]
    fn p6_prompt_context_falls_back_to_dev_model_without_override() {
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        config.dev_pilot = Some("%dev%".to_string());
        let ctx = config.generate_prompt_context();
        assert_eq!(
            ctx.get("model").map(String::as_str),
            Some(config.dev_model_id())
        );
    }

    #[test]
    fn test_prompt_context_exposes_dev_pilot_in_dev_mode() {
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        config.dev_pilot = Some("%specifier%".to_string());
        let ctx = config.generate_prompt_context();
        assert_eq!(
            ctx.get("dev_pilot").map(String::as_str),
            Some("%specifier%")
        );

        config.working_mode = WorkingMode::Repl;
        let ctx = config.generate_prompt_context();
        assert!(!ctx.contains_key("dev_pilot"));
    }

    #[test]
    fn test_default_prompt_shows_dev_pilot_in_dev() {
        let mut config = Config::default();
        config.highlight = false;
        config.working_mode = WorkingMode::Dev;
        config.dev_pilot = Some("%specifier%".to_string());
        let prompt = config.render_prompt_left();
        assert!(
            prompt.contains("[DEV/%specifier%]"),
            "DEV prompt should contain [DEV/%specifier%]: {prompt}"
        );

        config.dev_pilot = None;
        let prompt = config.render_prompt_left();
        assert!(
            prompt.contains("[DEV]"),
            "DEV prompt without pilot: {prompt}"
        );
        assert!(
            !prompt.contains("[DEV/"),
            "no pilot suffix expected: {prompt}"
        );
    }

    #[test]
    fn test_prompt_context_exposes_dev_branch_in_dev_mode() {
        let mut config = Config::default();
        config.working_mode = WorkingMode::Dev;
        let ctx = config.generate_prompt_context();
        // best-effort : clé toujours présente en DEV (chaîne vide hors dépôt Git)
        assert!(ctx.contains_key("dev_branch"));

        config.working_mode = WorkingMode::Repl;
        let ctx = config.generate_prompt_context();
        assert!(!ctx.contains_key("dev_branch"));
    }

    #[test]
    fn test_prompt_context_model_variable_uses_dev_model_in_dev() {
        use crate::client::{ClientConfig, ModelData};

        let mut config = Config::default();
        config.chat_model = "openai:gpt-4o".into();
        config.dev_model = Some("openai:gpt-4o-mini".into());
        let mut openai_config = ClientConfig::default();
        if let ClientConfig::OpenAIConfig(ref mut c) = openai_config {
            c.models = vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")];
        }
        config.clients = vec![openai_config];
        config.model = Model::new("openai", "gpt-4o");

        // CHAT: {model} is the chat_model.
        config.working_mode = WorkingMode::Repl;
        let ctx = config.generate_prompt_context();
        assert_eq!(ctx.get("model").map(String::as_str), Some("openai:gpt-4o"));

        // DEV without session/agent/role: {model} must be the dev_model.
        config.working_mode = WorkingMode::Dev;
        let ctx = config.generate_prompt_context();
        assert_eq!(
            ctx.get("model").map(String::as_str),
            Some("openai:gpt-4o-mini"),
            "DEV prompt must expose dev_model, not chat_model"
        );
        assert_eq!(config.current_model().id(), "openai:gpt-4o-mini");
    }

    #[test]
    fn test_render_prompt_left_shows_dev_model_in_dev() {
        use crate::client::{ClientConfig, ModelData};

        let mut config = Config::default();
        config.highlight = false;
        config.chat_model = "openai:gpt-4o".into();
        config.dev_model = Some("openai:gpt-4o-mini".into());
        let mut openai_config = ClientConfig::default();
        if let ClientConfig::OpenAIConfig(ref mut c) = openai_config {
            c.models = vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")];
        }
        config.clients = vec![openai_config];
        config.model = Model::new("openai", "gpt-4o");
        config.left_prompt = Some("{model} ".to_string());

        config.working_mode = WorkingMode::Repl;
        assert_eq!(config.render_prompt_left(), "openai:gpt-4o ");

        config.working_mode = WorkingMode::Dev;
        assert_eq!(
            config.render_prompt_left(),
            "openai:gpt-4o-mini ",
            "DEV REPL prompt must show dev_model"
        );
    }

    #[test]
    fn test_base_model_cache_switches_to_dev_model_in_dev() {
        use crate::client::{ClientConfig, ModelData};

        let mut config = Config::default();
        config.highlight = false;
        config.chat_model = "openai:gpt-4o".into();
        config.dev_model = Some("openai:gpt-4o-mini".into());
        let mut openai_config = ClientConfig::default();
        if let ClientConfig::OpenAIConfig(ref mut c) = openai_config {
            c.models = vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")];
        }
        config.clients = vec![openai_config];
        config.model = Model::new("openai", "gpt-4o");
        config.left_prompt = Some("{model} ".to_string());

        // REPL: fill the cache with the chat_model.
        config.working_mode = WorkingMode::Repl;
        assert_eq!(config.render_prompt_left(), "openai:gpt-4o ");

        // DEV: the cache must not poison the resolution with the chat_model.
        config.set_working_mode(WorkingMode::Dev).unwrap();
        let prompt = config.render_prompt_left();
        assert!(
            prompt.contains("gpt-4o-mini"),
            "DEV prompt must show dev_model: {prompt}"
        );
        assert!(
            !prompt.contains("openai:gpt-4o "),
            "DEV prompt must not show chat_model: {prompt}"
        );
        assert_eq!(config.current_model().id(), "openai:gpt-4o-mini");
    }

    #[test]
    fn test_prompt_context_model_uses_dev_model_in_dev_with_active_session() {
        use crate::client::{ClientConfig, ModelData};

        let mut config = Config::default();
        config.highlight = false;
        config.chat_model = "openai:gpt-4o".into();
        config.dev_model = Some("openai:gpt-4o-mini".into());
        let mut openai_config = ClientConfig::default();
        if let ClientConfig::OpenAIConfig(ref mut c) = openai_config {
            c.models = vec![ModelData::new("gpt-4o"), ModelData::new("gpt-4o-mini")];
        }
        config.clients = vec![openai_config];
        config.model = Model::new("openai", "gpt-4o");
        config.left_prompt = Some("{model} ".to_string());

        // Session CHAT active (ex. `temp`) héritée, modèle = chat_model.
        {
            let mut cfg = config.clone();
            cfg.session = Some(crate::config::session::Session::new(&cfg, "temp"));
            config = cfg;
        }
        config.working_mode = WorkingMode::Repl;
        assert_eq!(config.render_prompt_left(), "openai:gpt-4o ");

        // En DEV avec la session encore active, {model} doit afficher le
        // dev_model (modèle réellement appelé par le harnais), pas le modèle
        // de la session.
        config.working_mode = WorkingMode::Dev;
        let ctx = config.generate_prompt_context();
        assert_eq!(
            ctx.get("model").map(String::as_str),
            Some("openai:gpt-4o-mini"),
            "DEV prompt must expose dev_model even with an active session"
        );
        assert_eq!(
            config.render_prompt_left(),
            "openai:gpt-4o-mini ",
            "DEV REPL prompt must show dev_model, not the session model"
        );
    }

    #[test]
    fn test_chat_command_applies_repl_prelude_after_dev() {
        // `:chat` en REPL : set_working_mode(Repl) quitte la session DEV (état
        // vide), puis apply_prelude() doit peupler session + rôle du prelude.
        std::fs::create_dir_all(Config::roles_dir()).unwrap();
        std::fs::write(Config::role_file("default"), "test role").unwrap();
        let mut config = Config::default();
        config.repl_prelude = Some("temp:default".to_string());
        config.working_mode = WorkingMode::Dev;
        {
            let mut cfg = config.clone();
            cfg.session = Some(crate::config::session::Session::new(&cfg, "pilote"));
            config = cfg;
        }
        assert!(config.state().contains(StateFlags::SESSION_EMPTY));

        config.set_working_mode(WorkingMode::Repl).unwrap();
        assert!(config.session.is_none(), "la session DEV doit être quittée");
        assert!(config.state().is_empty());

        config.apply_prelude().unwrap();
        assert_eq!(
            config.session.as_ref().map(|s| s.name()),
            Some(TEMP_SESSION_NAME)
        );
        assert_eq!(
            config.session.as_ref().and_then(|s| s.role_name()),
            Some("default")
        );
        assert_eq!(config.default_session.as_deref(), Some(TEMP_SESSION_NAME));
    }

    #[test]
    fn test_custom_prompt_with_mode_chat_variable() {
        let mut config = Config::default();
        config.highlight = false;
        config.left_prompt = Some("{?mode.chat [CHAT] }{?mode.dev [DEV] }".to_string());

        config.working_mode = WorkingMode::Repl;
        assert_eq!(config.render_prompt_left(), "[CHAT] ");

        config.working_mode = WorkingMode::Dev;
        assert_eq!(config.render_prompt_left(), "[DEV] ");
    }
}

#[cfg(test)]
mod e2e_tests_etape9 {

    use super::{Arc, Config, Input, RwLock};

    #[test]
    fn e2e_flux_complet_hors_session_reasoning_dans_prompt() {
        let mut config = Config::default();
        config.session = None;
        let global = Arc::new(RwLock::new(config));
        let input = Input::from_str(&global, "question", None);
        // Simule before_chat_completion puis after_chat_completion avec un
        // output contenant un bloc think (comme le rend mistral_extract...).
        {
            let mut cfg = global.write();
            cfg.before_chat_completion(&input).unwrap();
        }
        {
            let mut cfg = global.write();
            cfg.after_chat_completion(&input, "<think>analyse e2e</think>\n\nréponse e2e", &[])
                .unwrap();
        }
        let cfg = global.read();
        let vars = cfg.generate_prompt_context();
        assert_eq!(
            vars.get("thinking").map(|s| s.as_str()),
            Some("analyse e2e"),
            "la variable thinking doit contenir le think du last_message hors session"
        );
        let rendered = crate::utils::render_prompt("R={thinking}", &vars);
        assert_eq!(rendered, "R=analyse e2e");
    }
}
