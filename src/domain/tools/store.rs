//! Port for loading custom tool declarations and toolkit manifests, plus built-in/external
//! tool execution.
use crate::base::AbortSignal;
use crate::domain::client::FunctionDeclaration;
use crate::domain::config::settings::{SearchSettings, Settings};
use crate::domain::tools::registry::{Functions, Toolkits};

use anyhow::Result;
use serde_json::Value;

use std::collections::HashMap;
use std::fmt::Debug;
use std::path::PathBuf;

/// Port for reading custom tool declarations and toolkit definitions.
pub trait ToolStore: Debug + Send + Sync {
    /// Loads all external tool declarations from storage.
    fn load_functions(&self) -> Result<Functions>;

    /// Loads toolkit definitions from storage.
    fn load_toolkits(&self) -> Result<Toolkits>;
}

/// Invocation descriptor for an external tool process.
pub struct ToolCommand {
    pub name: String,
    pub args: Vec<String>,
    pub envs: HashMap<String, String>,
    /// Without a terminal: the folder it runs in, and what stops it.
    pub unattended: Option<(PathBuf, AbortSignal)>,
}

impl ToolCommand {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            args: vec![],
            envs: Default::default(),
            unattended: None,
        }
    }
}

/// Result of running an external tool process.
pub struct ToolRun {
    pub exit_code: i32,
    pub output: Option<String>,
}

/// Port for built-in tools (e.g. web search/fetch) and external tool execution.
#[async_trait::async_trait]
pub trait ToolRuntime: Debug + Send + Sync {
    /// Registers built-in tools into `functions` and `toolkits`.
    fn register_builtin_tools(
        &self,
        functions: &mut Functions,
        toolkits: &mut Toolkits,
        search: &SearchSettings,
    );

    /// Refreshes built-in tool descriptions against the current search settings.
    fn describe_builtin_tools(
        &self,
        functions: &mut [FunctionDeclaration],
        has_own: &dyn Fn(&str) -> bool,
        search: &SearchSettings,
    );

    /// Name of the active web search provider, if configured.
    fn search_provider_name(&self, search: &SearchSettings) -> Option<String>;

    /// Display title override for a built-in tool call.
    fn builtin_call_title(&self, name: &str, search: &SearchSettings) -> Option<String>;

    /// Whether `name` is a built-in tool handled by [`Self::try_eval_builtin`].
    fn is_builtin(&self, name: &str) -> bool;

    /// Evaluates a built-in tool call, or returns `None` if `name` is not handled here.
    async fn try_eval_builtin(
        &self,
        name: &str,
        arguments: &Value,
        settings: &Settings,
    ) -> Option<Result<Value>>;

    /// Runs an external tool command.
    fn run_external(&self, command: ToolCommand) -> Result<ToolRun>;
}
