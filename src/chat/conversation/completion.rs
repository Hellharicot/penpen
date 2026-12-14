use super::set_command::SETTABLE;
use crate::chat::{Conversation, complete_agent_variables, list_agents};
use crate::client::{ModelType, is_debug, list_models};
use crate::config::paths;
use crate::config::settings::Approval;
use crate::function::search_providers_with_key;
use crate::utils::{fuzzy_filter, list_file_names};

use std::collections::HashSet;

pub(in crate::chat) fn complete_bool(value: bool) -> Vec<String> {
    vec![(!value).to_string()]
}

pub(in crate::chat) fn complete_option_bool(value: Option<bool>) -> Vec<String> {
    match value {
        Some(true) => vec!["false".to_string(), "null".to_string()],
        Some(false) => vec!["true".to_string(), "null".to_string()],
        None => vec!["true".to_string(), "false".to_string()],
    }
}

pub(in crate::chat) fn map_completion_values<T: ToString>(
    value: Vec<T>,
) -> Vec<(String, Option<String>)> {
    value.into_iter().map(|v| (v.to_string(), None)).collect()
}

impl Conversation {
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
                ":role" => map_completion_values(Self::list_roles()),
                ":session" => {
                    if args[0].starts_with("_/") {
                        map_completion_values(
                            self.list_saved_temp_sessions()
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
                ":set" => {
                    let mut values = SETTABLE.to_vec();
                    values.sort_unstable();
                    values
                        .into_iter()
                        .map(|v| (format!("{v} "), None))
                        .collect()
                }
                _ => vec![],
            };
        } else if cmd == ":set" && args.len() == 2 {
            let candidates = match args[0] {
                "max_output_tokens" => match self.current_model().max_output_tokens() {
                    Some(v) => vec![v.to_string()],
                    None => vec![],
                },
                "search" => search_providers_with_key()
                    .iter()
                    .map(|v| format!("{v:?}").to_lowercase())
                    .collect(),
                "debug" => complete_bool(is_debug()),
                "stream" => complete_bool(self.settings.run.read().stream),
                "save" => complete_bool(self.settings.sessions.read().save),
                "compress_merge" => complete_bool(self.settings.sessions.read().compress_merge),
                "function_calling" => complete_bool(self.settings.tools.read().function_calling),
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
                    let tools = self.tool_registry.read();
                    values.extend(tools.toolkits.names().map(|v| v.to_string()));
                    let declared = tools.functions.declarations().iter();
                    values.extend(declared.map(|v| v.name.clone()));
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
                        self.settings.sessions.read().save_session
                    };
                    complete_option_bool(save_session)
                }
                "rag_reranker_model" => {
                    list_models(&self.settings.providers.read(), ModelType::Reranker)
                        .iter()
                        .map(|v| v.id())
                        .collect()
                }
                "highlight" => complete_bool(self.settings.display.read().highlight),
                "show_thinking" => complete_bool(self.settings.display.read().show_thinking),
                "approval" => Approval::NAMES.iter().map(|v| v.0.to_string()).collect(),
                // Any value is accepted: the Mistral API validates it.
                "reasoning" => vec![],
                _ => vec![],
            };
            values = candidates.into_iter().map(|v| (v, None)).collect();
        } else if args[0] == "delete" {
            // The only action that takes the name of what is there.
            values = match cmd {
                ":role" => map_completion_values(Self::list_roles()),
                ":session" => map_completion_values(self.list_sessions()),
                ":agent" => map_completion_values(list_agents()),
                ":rag" => map_completion_values(Self::list_rags()),
                _ => vec![],
            };
        } else if cmd == ":agent" {
            if args.len() == 2 {
                let dir = paths::local_path(paths::SESSIONS_DIR_NAME).join(args[0]);
                values = list_file_names(dir, ".yaml")
                    .into_iter()
                    .map(|v| (v, None))
                    .collect();
            }
            values.extend(complete_agent_variables(args[0]));
        };
        fuzzy_filter(values, |v| v.0.as_str(), filter)
    }
}
