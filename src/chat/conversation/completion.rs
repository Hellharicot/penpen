use crate::chat::{Conversation, complete_agent_variables, list_agents};
use crate::client::{ModelType, list_models};
use crate::config::paths;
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
                ":role" => map_completion_values(Self::list_roles(true)),
                ":model" => list_models(&self.settings.providers.read(), ModelType::Chat)
                    .into_iter()
                    .map(|v| (v.id(), Some(v.description())))
                    .collect(),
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
                        "compress_keep_last",
                        "compress_model",
                        "compress_merge",
                        "merge_prompt",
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
                "dry_run" => complete_bool(self.settings.run.read().dry_run),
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
                    values.extend(
                        self.tool_registry
                            .read()
                            .functions
                            .declarations()
                            .iter()
                            .map(|v| v.name.clone()),
                    );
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
                // Any value is accepted: the Mistral API validates it.
                "reasoning" => vec![],
                _ => vec![],
            };
            values = candidates.into_iter().map(|v| (v, None)).collect();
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
