use super::set_command::SETTABLE;
use crate::domain::conversation::role::RoleLike;
use crate::infra::chat::Conversation;

use anyhow::Result;

use std::path::Path;

pub(in crate::infra::chat) fn format_option_value<T>(value: &Option<T>) -> String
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
        if let Some(session) = &self.session {
            if session.is_named() || !session.is_empty() {
                return session.export();
            }
            if session.role_name().is_some() {
                return Ok(session.to_role().export());
            }
        }
        self.sysinfo()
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
        let mut items = self.model_and_session_info_items();
        self.push_display_info_items(&mut items);
        self.push_path_info_items(&mut items);
        items
    }

    fn model_and_session_info_items(&self) -> Vec<(&'static str, String)> {
        let role = self.extract_role();
        let (
            compress_threshold,
            compress_keep_last,
            compress_merge,
            compress_model,
            summarize_agent,
            merge_agent,
        ) = {
            let sessions = self.settings.sessions.read();
            let session = self.session.as_ref();
            (
                session
                    .and_then(|s| s.compress_threshold())
                    .unwrap_or(sessions.compress_threshold),
                session
                    .and_then(|s| s.compress_keep_last())
                    .unwrap_or(sessions.compress_keep_last),
                session
                    .and_then(|s| s.compress_merge())
                    .unwrap_or(sessions.compress_merge),
                sessions.compress_model.clone(),
                sessions.summarize_agent.clone(),
                sessions.merge_agent.clone(),
            )
        };
        let keep_last_turns = self.settings.tools.read().tool_output_mask_keep_last;
        vec![
            ("model", role.model().id()),
            (
                "temperature",
                format_option_value(&role.temperature().or(role.model().data().temperature)),
            ),
            (
                "top_p",
                format_option_value(&role.top_p().or(role.model().data().top_p)),
            ),
            ("tools", format_option_value(&role.use_tools())),
            (
                "search",
                self.tool_runtime
                    .search_provider_name(&self.settings.search.read())
                    .unwrap_or_else(|| "null".into()),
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
                crate::base::reasoning_level(role.model().reasoning()),
            ),
            (
                "save_session",
                format_option_value(&self.settings.sessions.read().save_session),
            ),
            ("compress_threshold", compress_threshold.to_string()),
            ("compress_keep_last", compress_keep_last.to_string()),
            ("compress_model", format_option_value(&compress_model)),
            ("compress_merge", compress_merge.to_string()),
            ("summarize_agent", format_option_value(&summarize_agent)),
            ("merge_agent", format_option_value(&merge_agent)),
            ("keep_last_turns", keep_last_turns.to_string()),
        ]
    }

    fn push_display_info_items(&self, items: &mut Vec<(&'static str, String)>) {
        let wrap = self
            .settings
            .display
            .read()
            .wrap
            .clone()
            .map_or_else(|| String::from("no"), |v| v.to_string());
        let default_auto = self.settings.tui.read().default_auto_mode;
        items.extend([
            ("debug", self.is_debug().to_string()),
            (
                "function_calling",
                self.settings.tools.read().function_calling.to_string(),
            ),
            ("stream", self.settings.run.read().stream.to_string()),
            ("keybindings", self.settings.tui.read().keybindings.clone()),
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
                "show_tools",
                self.settings.display.read().show_tools.to_string(),
            ),
            ("ask_before", self.settings.ask_before().name().to_string()),
            ("auto_mode", self.settings.auto_mode().name().to_string()),
            (
                "default_auto_mode",
                format!(
                    "chat={}, code={}",
                    default_auto.chat.name(),
                    default_auto.code.name()
                ),
            ),
        ]);
    }

    fn push_path_info_items(&self, items: &mut Vec<(&'static str, String)>) {
        let display_path = |path: &Path| path.display().to_string();
        let paths = self.config_store.paths();
        items.extend([
            ("config_file", display_path(&paths.config_file)),
            ("clients_file", display_path(&paths.clients_file)),
            ("tools_file", display_path(&paths.tools_file)),
            ("tui_file", display_path(&paths.tui_file)),
            ("code_file", display_path(&paths.code_file)),
            (
                "available_models",
                display_path(&paths.available_models_file),
            ),
            ("env_file", display_path(&paths.env_file)),
            ("sessions_dir", display_path(&self.sessions_dir())),
            ("tools_dir", display_path(&paths.tools_dir)),
            ("agents_dir", display_path(&paths.agents_dir)),
        ]);
        if let Some(log_path) = &paths.log_path {
            items.push(("log_path", display_path(log_path)));
        }
    }
}
