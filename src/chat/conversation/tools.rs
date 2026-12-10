use crate::chat::{Conversation, Role, RoleLike};
use crate::client::FunctionDeclaration;

use std::collections::HashSet;

impl Conversation {
    pub fn select_functions(&self, role: &Role) -> Option<Vec<FunctionDeclaration>> {
        let function_calling = self.settings.tools.read().function_calling;
        let tools = self.tool_registry.read();
        let mut functions = vec![];
        if function_calling {
            if let Some(use_tools) = role.use_tools() {
                let mut tool_names: HashSet<String> = Default::default();
                let declaration_names: HashSet<String> = tools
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
                        if let Some(tk) = tools.toolkits.get(item) {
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
                functions = tools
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

            if !tools.toolkits.is_empty() && !functions.is_empty() {
                let allowed_tools: HashSet<String> =
                    functions.iter().map(|f| f.name.clone()).collect();
                functions.retain(|f| {
                    !tools.toolkits.contains_tool(&f.name)
                        || tools
                            .toolkits
                            .is_tool_active(&f.name, &tools.active_toolkits)
                });
                if let Some(loader) = tools
                    .toolkits
                    .loader_declaration(&tools.active_toolkits, &allowed_tools)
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
}
