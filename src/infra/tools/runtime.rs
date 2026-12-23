//! Production [`ToolRuntime`] adapter backed by built-in web tools and external commands.
use super::external::run_tool_command;
use super::web_fetch::{WEB_FETCH, eval_web_fetch, web_fetch_declaration};
use super::web_search::{
    WEB_SEARCH, describe_web_search, eval_web_search, search_provider, web_search_declaration,
    web_search_title,
};
use crate::domain::client::FunctionDeclaration;
use crate::domain::config::settings::{SearchSettings, Settings};
use crate::domain::tools::Toolkit;
use crate::domain::tools::registry::{Functions, Toolkits};
use crate::domain::tools::store::{ToolCommand, ToolRun, ToolRuntime};

use anyhow::Result;
use serde_json::Value;

/// Default [`ToolRuntime`] for built-in web tools and external tool processes.
#[derive(Debug, Default, Clone, Copy)]
pub struct InfraToolRuntime;

#[async_trait::async_trait]
impl ToolRuntime for InfraToolRuntime {
    fn register_builtin_tools(
        &self,
        functions: &mut Functions,
        toolkits: &mut Toolkits,
        search: &SearchSettings,
    ) {
        functions.add_built_in(web_fetch_declaration());
        let mut web = vec![WEB_FETCH.to_string()];
        // Without a key, it would only give errors to the model.
        if search_provider(search).is_some() {
            functions.add_built_in(web_search_declaration());
            web.push(WEB_SEARCH.to_string());
        }
        let web = Toolkit {
            description: "Search the web and read its pages.".into(),
            tools: web,
        };
        toolkits.add_built_in("web", web);
    }

    fn describe_builtin_tools(
        &self,
        functions: &mut [FunctionDeclaration],
        has_own: &dyn Fn(&str) -> bool,
        search: &SearchSettings,
    ) {
        if !has_own(WEB_SEARCH) {
            describe_web_search(functions, search);
        }
    }

    fn search_provider_name(&self, search: &SearchSettings) -> Option<String> {
        search_provider(search).map(|v| format!("{v:?}").to_lowercase())
    }

    fn builtin_call_title(&self, name: &str, search: &SearchSettings) -> Option<String> {
        (name == WEB_SEARCH).then(|| web_search_title(search))
    }

    fn is_builtin(&self, name: &str) -> bool {
        matches!(name, WEB_SEARCH | WEB_FETCH)
    }

    async fn try_eval_builtin(
        &self,
        name: &str,
        arguments: &Value,
        settings: &Settings,
    ) -> Option<Result<Value>> {
        match name {
            WEB_SEARCH => Some(eval_web_search(&settings.tools, &settings.search, arguments).await),
            WEB_FETCH => Some(eval_web_fetch(&settings.tools, &settings.files, arguments).await),
            _ => None,
        }
    }

    fn run_external(&self, command: ToolCommand) -> Result<ToolRun> {
        run_tool_command(command)
    }
}
