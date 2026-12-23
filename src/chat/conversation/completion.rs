use super::set_command::SETTABLE;
use crate::base::fuzzy_filter;
use crate::chat::Conversation;
use crate::domain::config::settings::AutoMode;
use crate::infra::storage::agents::{list_agents, list_user_agents};

use std::collections::HashSet;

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
                ":session" | ":tab" => {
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
                ":agent" | ":a" => map_completion_values(list_agents()),
                ":auto" => {
                    let mut opts: Vec<_> = AutoMode::ALL
                        .iter()
                        .map(|m| (m.name().to_string(), Some(m.description().to_string())))
                        .collect();
                    opts.push((
                        "default ".to_string(),
                        Some("set default auto-mode for new sessions (chat / code)".to_string()),
                    ));
                    opts
                }
                ":set" => {
                    let mut values = SETTABLE.to_vec();
                    values.sort_unstable();
                    values
                        .into_iter()
                        .map(|v| {
                            let desc = match v {
                                "temperature" => Some("sampling randomness (0.0..2.0 or null)"),
                                "top_p" => Some("nucleus sampling (0.0..1.0 or null)"),
                                "max_output_tokens" => Some("max tokens per reply (or null)"),
                                "reasoning" => Some("reasoning effort (none, low, medium, high)"),
                                "use_tools" => Some("enabled tools/toolkits (all or comma list)"),
                                _ => None,
                            };
                            (format!("{v} "), desc.map(str::to_string))
                        })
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
                // Common reasoning levels; arbitrary provider values remain accepted.
                "reasoning" => vec![
                    "none".to_string(),
                    "minimal".to_string(),
                    "low".to_string(),
                    "medium".to_string(),
                    "high".to_string(),
                    "xhigh".to_string(),
                    "max".to_string(),
                    "null".to_string(),
                ],
                "temperature" | "top_p" => vec!["null".to_string()],
                _ => vec![],
            };
            values = candidates.into_iter().map(|v| (v, None)).collect();
        } else if cmd == ":auto" && args[0] == "default" && args.len() == 2 {
            values = vec![
                (
                    "chat ".to_string(),
                    Some("default for CHAT mode".to_string()),
                ),
                (
                    "code ".to_string(),
                    Some("default for CODE mode".to_string()),
                ),
                (
                    "all ".to_string(),
                    Some("default for both CHAT and CODE".to_string()),
                ),
                (
                    "reset".to_string(),
                    Some("reset interactive default to config.yaml".to_string()),
                ),
            ];
            values.extend(
                AutoMode::ALL
                    .iter()
                    .map(|m| (m.name().to_string(), Some(m.description().to_string()))),
            );
        } else if cmd == ":auto" && args[0] == "default" && args.len() == 3 {
            values = AutoMode::ALL
                .iter()
                .map(|m| (m.name().to_string(), Some(m.description().to_string())))
                .collect();
            values.push((
                "reset".to_string(),
                Some("reset interactive default to config.yaml".to_string()),
            ));
        } else if args[0] == "delete" {
            // The only action that takes the name of what is there.
            values = match cmd {
                ":session" => map_completion_values(self.list_sessions()),
                ":agent" => map_completion_values(list_user_agents()),
                _ => vec![],
            };
        }
        fuzzy_filter(values, |v| v.0.as_str(), filter)
    }
}
