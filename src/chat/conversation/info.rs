use super::set_command::SETTABLE;
use crate::chat::{Conversation, RoleLike};
use crate::client::is_debug;
use crate::config::{log_config, paths};
use crate::function::search_provider;

use anyhow::Result;

use std::path::Path;

pub(in crate::chat) fn format_option_value<T>(value: &Option<T>) -> String
where
    T: std::fmt::Display,
{
    match value {
        Some(value) => value.to_string(),
        None => "null".to_string(),
    }
}

impl Conversation {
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

    /// What `:set` changes, with the values now.
    pub fn settable(&self) -> Vec<(&'static str, String)> {
        let mut items = self.info_items();
        items.retain(|(key, _)| SETTABLE.contains(key));
        items
    }

    pub fn sysinfo(&self) -> Result<String> {
        let items = self.info_items().into_iter();
        Ok(items
            .map(|(name, value)| format!("{name:<24}{value}\n"))
            .collect())
    }

    fn info_items(&self) -> Vec<(&'static str, String)> {
        let display_path = |path: &Path| path.display().to_string();
        let wrap = self
            .settings
            .display
            .read()
            .wrap
            .clone()
            .map_or_else(|| String::from("no"), |v| v.to_string());
        let (rag_reranker_model, rag_top_k) = match &self.rag {
            Some(rag) => rag.get_config(),
            None => (
                self.settings.rag.read().reranker_model.clone(),
                self.settings.rag.read().top_k,
            ),
        };
        let role = self.extract_role();
        let mut items = vec![
            ("model", role.model().id()),
            (
                "temperature",
                format_option_value(&role.temperature().or(role.model().data().temperature)),
            ),
            (
                "top_p",
                format_option_value(&role.top_p().or(role.model().data().top_p)),
            ),
            ("use_tools", format_option_value(&role.use_tools())),
            (
                "search",
                search_provider(&self.settings.search.read())
                    .map_or("null".into(), |v| format!("{v:?}").to_lowercase()),
            ),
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
            (
                "save_session",
                format_option_value(&self.settings.sessions.read().save_session),
            ),
            (
                "compress_threshold",
                self.settings.sessions.read().compress_threshold.to_string(),
            ),
            (
                "compress_keep_last",
                self.settings.sessions.read().compress_keep_last.to_string(),
            ),
            (
                "compress_model",
                format_option_value(&self.settings.sessions.read().compress_model),
            ),
            (
                "compress_merge",
                self.settings.sessions.read().compress_merge.to_string(),
            ),
            (
                "rag_reranker_model",
                format_option_value(&rag_reranker_model),
            ),
            ("rag_top_k", rag_top_k.to_string()),
            ("debug", is_debug().to_string()),
            (
                "function_calling",
                self.settings.tools.read().function_calling.to_string(),
            ),
            ("stream", self.settings.run.read().stream.to_string()),
            ("save", self.settings.sessions.read().save.to_string()),
            ("keybindings", self.settings.repl.read().keybindings.clone()),
            ("wrap", wrap),
            (
                "wrap_code",
                self.settings.display.read().wrap_code.to_string(),
            ),
            (
                "highlight",
                self.settings.display.read().highlight.to_string(),
            ),
            (
                "show_thinking",
                self.settings.display.read().show_thinking.to_string(),
            ),
            (
                "theme",
                format_option_value(&self.settings.display.read().theme),
            ),
            ("approval", self.settings.approval().name().to_string()),
            ("config_file", display_path(&paths::config_file())),
            ("clients_file", display_path(&paths::clients_file())),
            (
                "available_models",
                display_path(&paths::available_models_file()),
            ),
            ("env_file", display_path(&paths::env_file())),
            ("roles_dir", display_path(&paths::roles_dir())),
            ("sessions_dir", display_path(&self.sessions_dir())),
            ("rags_dir", display_path(&paths::rags_dir())),
            ("tools_dir", display_path(&paths::tools_dir())),
            ("agents_dir", display_path(&paths::agents_dir())),
            ("messages_file", display_path(&self.messages_file())),
        ];
        if let Some((_, log_path)) = log_config() {
            items.push(("log_path", display_path(&log_path)));
        }
        items
    }
}
