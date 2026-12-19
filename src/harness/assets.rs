//! Prompts, templates and tool schemas embedded in the binary, and which tools each
//! role may use.

#[cfg(test)]
pub use crate::config::settings::HARNESS_AGENT_ROLES as HARNESS_ROLES;

macro_rules! harness_asset {
    ($name:ident, $path:literal) => {
        pub const $name: &str = include_str!(concat!("../../assets/harness/", $path));
    };
}

harness_asset!(AGENT_CARD_AUDITOR, "agents/auditor/agent_card.yaml");
harness_asset!(AGENT_CARD_BACKLOGGER, "agents/backlogger/agent_card.yaml");
harness_asset!(AGENT_CARD_DEV, "agents/dev/agent_card.yaml");
harness_asset!(AGENT_CARD_EXPLORER, "agents/explorer/agent_card.yaml");
harness_asset!(AGENT_CARD_FIXER, "agents/fixer/agent_card.yaml");
harness_asset!(AGENT_CARD_LEAD, "agents/lead/agent_card.yaml");
harness_asset!(AGENT_CARD_OUTLINER, "agents/outliner/agent_card.yaml");
harness_asset!(AGENT_CARD_PLANNER, "agents/planner/agent_card.yaml");
harness_asset!(AGENT_CARD_REVIEWER, "agents/reviewer/agent_card.yaml");
harness_asset!(AGENT_CARD_SPECIFIER, "agents/specifier/agent_card.yaml");
harness_asset!(AGENT_CARD_TESTER, "agents/tester/agent_card.yaml");

harness_asset!(MESSAGES_AUDITOR, "agents/auditor/messages.md");
harness_asset!(MESSAGES_BACKLOGGER, "agents/backlogger/messages.md");
harness_asset!(MESSAGES_DEV, "agents/dev/messages.md");
harness_asset!(MESSAGES_EXPLORER, "agents/explorer/messages.md");
harness_asset!(MESSAGES_FIXER, "agents/fixer/messages.md");
harness_asset!(MESSAGES_LEAD, "agents/lead/messages.md");
harness_asset!(MESSAGES_OUTLINER, "agents/outliner/messages.md");
harness_asset!(MESSAGES_PLANNER, "agents/planner/messages.md");
harness_asset!(MESSAGES_REVIEWER, "agents/reviewer/messages.md");
harness_asset!(MESSAGES_SPECIFIER, "agents/specifier/messages.md");
harness_asset!(MESSAGES_TESTER, "agents/tester/messages.md");

harness_asset!(BLACKBOARD_ARCHITECTURE, "blackboard/architecture.md");
harness_asset!(BLACKBOARD_AUDIT, "blackboard/audit.md");
harness_asset!(BLACKBOARD_EXPLORATION, "blackboard/exploration.md");
harness_asset!(BLACKBOARD_REVIEW, "blackboard/review.md");

pub fn agent_card(role: &str) -> Option<&'static str> {
    match role {
        "auditor" => Some(AGENT_CARD_AUDITOR),
        "backlogger" => Some(AGENT_CARD_BACKLOGGER),
        "dev" => Some(AGENT_CARD_DEV),
        "explorer" => Some(AGENT_CARD_EXPLORER),
        "fixer" => Some(AGENT_CARD_FIXER),
        "lead" => Some(AGENT_CARD_LEAD),
        "outliner" => Some(AGENT_CARD_OUTLINER),
        "planner" => Some(AGENT_CARD_PLANNER),
        "reviewer" => Some(AGENT_CARD_REVIEWER),
        "specifier" => Some(AGENT_CARD_SPECIFIER),
        "tester" => Some(AGENT_CARD_TESTER),
        _ => None,
    }
}

pub fn agent_messages(role: &str) -> Option<&'static str> {
    match role {
        "auditor" => Some(MESSAGES_AUDITOR),
        "backlogger" => Some(MESSAGES_BACKLOGGER),
        "dev" => Some(MESSAGES_DEV),
        "explorer" => Some(MESSAGES_EXPLORER),
        "fixer" => Some(MESSAGES_FIXER),
        "lead" => Some(MESSAGES_LEAD),
        "outliner" => Some(MESSAGES_OUTLINER),
        "planner" => Some(MESSAGES_PLANNER),
        "reviewer" => Some(MESSAGES_REVIEWER),
        "specifier" => Some(MESSAGES_SPECIFIER),
        "tester" => Some(MESSAGES_TESTER),
        _ => None,
    }
}

pub fn blackboard_template(name: &str) -> Option<&'static str> {
    match name {
        "architecture" => Some(BLACKBOARD_ARCHITECTURE),
        "audit" => Some(BLACKBOARD_AUDIT),
        "exploration" => Some(BLACKBOARD_EXPLORATION),
        "review" => Some(BLACKBOARD_REVIEW),
        _ => None,
    }
}

pub const HARNESS_TOOLS: [&str; 62] = [
    "read_spec",
    "read_specs",
    "add_spec",
    "update_spec",
    "remove_spec",
    "read_audit",
    "read_review",
    "read_exploration",
    "read_fix",
    "read_architecture",
    "read_tasks",
    "read_deliverable",
    "read_task",
    "add_task",
    "update_task",
    "remove_task",
    "note_task",
    "add_deliverable",
    "update_deliverable",
    "remove_deliverable",
    "read_inbox",
    "resolve_gap",
    "read_increment",
    "write_audit",
    "write_review",
    "write_exploration",
    "write_fix",
    "write_architecture",
    "ask_explorer",
    "dispatch_backlogger",
    "ask_tester",
    "dispatch_fixer",
    "dispatch_dev",
    "finish_specs",
    "finish_audit",
    "finish_execution",
    "finish_review",
    "report_task",
    "escalate_user",
    "request_info",
    "finish_architecture",
    "run_read",
    "run_write",
    "run_oracle",
    "edit_file",
    "write_file",
    "move_file",
    "delete_file",
    "outline_file",
    "find_symbol",
    "find_references",
    "trace_calls",
    "rename_symbol",
    "write_outline",
    "get_git_diff",
    "web_search",
    "web_fetch",
    "read_activity",
    "finish_backlog",
    "release_deliverable",
    "route_task",
    "read_execution",
];

harness_asset!(TOOL_READ_ARCHITECTURE, "tools/read_architecture.yaml");
harness_asset!(TOOL_READ_TASKS, "tools/read_tasks.yaml");
harness_asset!(TOOL_READ_DELIVERABLE, "tools/read_deliverable.yaml");
harness_asset!(TOOL_READ_SPEC, "tools/read_spec.yaml");
harness_asset!(TOOL_READ_SPECS, "tools/read_specs.yaml");
harness_asset!(TOOL_ADD_SPEC, "tools/add_spec.yaml");
harness_asset!(TOOL_UPDATE_SPEC, "tools/update_spec.yaml");
harness_asset!(TOOL_REMOVE_SPEC, "tools/remove_spec.yaml");
harness_asset!(TOOL_READ_AUDIT, "tools/read_audit.yaml");
harness_asset!(TOOL_READ_REVIEW, "tools/read_review.yaml");
harness_asset!(TOOL_READ_EXPLORATION, "tools/read_exploration.yaml");
harness_asset!(TOOL_READ_FIX, "tools/read_fix.yaml");
harness_asset!(TOOL_WRITE_ARCHITECTURE, "tools/write_architecture.yaml");
harness_asset!(TOOL_WRITE_AUDIT, "tools/write_audit.yaml");
harness_asset!(TOOL_WRITE_REVIEW, "tools/write_review.yaml");
harness_asset!(TOOL_WRITE_EXPLORATION, "tools/write_exploration.yaml");
harness_asset!(TOOL_WRITE_FIX, "tools/write_fix.yaml");
harness_asset!(TOOL_ASK_EXPLORER, "tools/ask_explorer.yaml");
harness_asset!(TOOL_DISPATCH_BACKLOGGER, "tools/dispatch_backlogger.yaml");
harness_asset!(TOOL_ASK_TESTER, "tools/ask_tester.yaml");
harness_asset!(TOOL_DISPATCH_FIXER, "tools/dispatch_fixer.yaml");
harness_asset!(TOOL_DISPATCH_DEV, "tools/dispatch_dev.yaml");
harness_asset!(TOOL_FINISH_SPECS, "tools/finish_specs.yaml");
harness_asset!(TOOL_FINISH_AUDIT, "tools/finish_audit.yaml");
harness_asset!(TOOL_FINISH_EXECUTION, "tools/finish_execution.yaml");
harness_asset!(TOOL_FINISH_REVIEW, "tools/finish_review.yaml");
harness_asset!(TOOL_REPORT_TASK, "tools/report_task.yaml");
harness_asset!(TOOL_ESCALATE_USER, "tools/escalate_user.yaml");
harness_asset!(TOOL_REQUEST_INFO, "tools/request_info.yaml");
harness_asset!(TOOL_FINISH_ARCHITECTURE, "tools/finish_architecture.yaml");
harness_asset!(TOOL_READ_TASK, "tools/read_task.yaml");
harness_asset!(TOOL_ADD_TASK, "tools/add_task.yaml");
harness_asset!(TOOL_UPDATE_TASK, "tools/update_task.yaml");
harness_asset!(TOOL_REMOVE_TASK, "tools/remove_task.yaml");
harness_asset!(TOOL_NOTE_TASK, "tools/note_task.yaml");
harness_asset!(TOOL_ADD_DELIVERABLE, "tools/add_deliverable.yaml");
harness_asset!(TOOL_UPDATE_DELIVERABLE, "tools/update_deliverable.yaml");
harness_asset!(TOOL_REMOVE_DELIVERABLE, "tools/remove_deliverable.yaml");
harness_asset!(TOOL_READ_INBOX, "tools/read_inbox.yaml");
harness_asset!(TOOL_RESOLVE_GAP, "tools/resolve_gap.yaml");
harness_asset!(TOOL_READ_INCREMENT, "tools/read_increment.yaml");
harness_asset!(TOOL_RUN_READ, "tools/run_read.yaml");
harness_asset!(TOOL_RUN_WRITE, "tools/run_write.yaml");
harness_asset!(TOOL_RUN_ORACLE, "tools/run_oracle.yaml");
harness_asset!(TOOL_EDIT_FILE, "tools/edit_file.yaml");
harness_asset!(TOOL_WRITE_FILE, "tools/write_file.yaml");
harness_asset!(TOOL_MOVE_FILE, "tools/move_file.yaml");
harness_asset!(TOOL_DELETE_FILE, "tools/delete_file.yaml");
harness_asset!(TOOL_OUTLINE_FILE, "tools/outline_file.yaml");
harness_asset!(TOOL_FIND_SYMBOL, "tools/find_symbol.yaml");
harness_asset!(TOOL_FIND_REFERENCES, "tools/find_references.yaml");
harness_asset!(TOOL_TRACE_CALLS, "tools/trace_calls.yaml");
harness_asset!(TOOL_RENAME_SYMBOL, "tools/rename_symbol.yaml");
harness_asset!(TOOL_WRITE_OUTLINE, "tools/write_outline.yaml");
harness_asset!(TOOL_GET_GIT_DIFF, "tools/get_git_diff.yaml");
harness_asset!(TOOL_WEB_SEARCH, "tools/web_search.yaml");
harness_asset!(TOOL_WEB_FETCH, "tools/web_fetch.yaml");
harness_asset!(TOOL_READ_ACTIVITY, "tools/read_activity.yaml");
harness_asset!(TOOL_FINISH_BACKLOG, "tools/finish_backlog.yaml");
harness_asset!(TOOL_RELEASE_DELIVERABLE, "tools/release_deliverable.yaml");
harness_asset!(TOOL_ROUTE_TASK, "tools/route_task.yaml");
harness_asset!(TOOL_READ_EXECUTION, "tools/read_execution.yaml");

pub fn harness_tool_schema(name: &str) -> Option<&'static str> {
    match name {
        "read_spec" => Some(TOOL_READ_SPEC),
        "read_specs" => Some(TOOL_READ_SPECS),
        "add_spec" => Some(TOOL_ADD_SPEC),
        "update_spec" => Some(TOOL_UPDATE_SPEC),
        "remove_spec" => Some(TOOL_REMOVE_SPEC),
        "read_audit" => Some(TOOL_READ_AUDIT),
        "read_review" => Some(TOOL_READ_REVIEW),
        "read_exploration" => Some(TOOL_READ_EXPLORATION),
        "read_fix" => Some(TOOL_READ_FIX),
        "read_architecture" => Some(TOOL_READ_ARCHITECTURE),
        "read_tasks" => Some(TOOL_READ_TASKS),
        "read_deliverable" => Some(TOOL_READ_DELIVERABLE),
        "read_task" => Some(TOOL_READ_TASK),
        "add_task" => Some(TOOL_ADD_TASK),
        "update_task" => Some(TOOL_UPDATE_TASK),
        "remove_task" => Some(TOOL_REMOVE_TASK),
        "note_task" => Some(TOOL_NOTE_TASK),
        "add_deliverable" => Some(TOOL_ADD_DELIVERABLE),
        "update_deliverable" => Some(TOOL_UPDATE_DELIVERABLE),
        "remove_deliverable" => Some(TOOL_REMOVE_DELIVERABLE),
        "read_inbox" => Some(TOOL_READ_INBOX),
        "resolve_gap" => Some(TOOL_RESOLVE_GAP),
        "read_increment" => Some(TOOL_READ_INCREMENT),
        "write_audit" => Some(TOOL_WRITE_AUDIT),
        "write_review" => Some(TOOL_WRITE_REVIEW),
        "write_exploration" => Some(TOOL_WRITE_EXPLORATION),
        "write_fix" => Some(TOOL_WRITE_FIX),
        "write_architecture" => Some(TOOL_WRITE_ARCHITECTURE),
        "ask_explorer" => Some(TOOL_ASK_EXPLORER),
        "dispatch_backlogger" => Some(TOOL_DISPATCH_BACKLOGGER),
        "ask_tester" => Some(TOOL_ASK_TESTER),
        "dispatch_fixer" => Some(TOOL_DISPATCH_FIXER),
        "dispatch_dev" => Some(TOOL_DISPATCH_DEV),
        "finish_specs" => Some(TOOL_FINISH_SPECS),
        "finish_audit" => Some(TOOL_FINISH_AUDIT),
        "finish_execution" => Some(TOOL_FINISH_EXECUTION),
        "finish_review" => Some(TOOL_FINISH_REVIEW),
        "report_task" => Some(TOOL_REPORT_TASK),
        "escalate_user" => Some(TOOL_ESCALATE_USER),
        "request_info" => Some(TOOL_REQUEST_INFO),
        "finish_architecture" => Some(TOOL_FINISH_ARCHITECTURE),
        "run_read" => Some(TOOL_RUN_READ),
        "run_write" => Some(TOOL_RUN_WRITE),
        "run_oracle" => Some(TOOL_RUN_ORACLE),
        "edit_file" => Some(TOOL_EDIT_FILE),
        "write_file" => Some(TOOL_WRITE_FILE),
        "move_file" => Some(TOOL_MOVE_FILE),
        "delete_file" => Some(TOOL_DELETE_FILE),
        "outline_file" => Some(TOOL_OUTLINE_FILE),
        "find_symbol" => Some(TOOL_FIND_SYMBOL),
        "find_references" => Some(TOOL_FIND_REFERENCES),
        "trace_calls" => Some(TOOL_TRACE_CALLS),
        "rename_symbol" => Some(TOOL_RENAME_SYMBOL),
        "write_outline" => Some(TOOL_WRITE_OUTLINE),
        "get_git_diff" => Some(TOOL_GET_GIT_DIFF),
        "web_search" => Some(TOOL_WEB_SEARCH),
        "web_fetch" => Some(TOOL_WEB_FETCH),
        "read_activity" => Some(TOOL_READ_ACTIVITY),
        "finish_backlog" => Some(TOOL_FINISH_BACKLOG),
        "release_deliverable" => Some(TOOL_RELEASE_DELIVERABLE),
        "route_task" => Some(TOOL_ROUTE_TASK),
        "read_execution" => Some(TOOL_READ_EXECUTION),
        _ => None,
    }
}

/// The only harness tools a role may call. Hardcoded, never read from a config file.
/// An unknown role gets none.
///
/// Choices that are not obvious from the lists:
/// - only pilots delegate, so a sub-agent can never start another one;
/// - the specifier knows the project through the explorer only: it says what is wanted, not how.
///   It reads the whole blackboard, to discuss with the user where the feature stands;
/// - no agent runs `_dev` or `_fixer`: the harness does, one task at a time, and after a
///   failure the lead chooses who goes on (`route_task`);
/// - the fixer sees neither specs nor backlog: it asks the lead with `request_info`, and the
///   tester asks the reviewer the same way. Only pilots talk to the user;
/// - the explorer answers questions and the outliner traces the scope of a task: the others
///   get what these two found, not their tools;
/// - the backlogger writes tasks, but the planner checks and locks the backlog. The lead
///   can have a task corrected, which the user then has to accept.
pub fn harness_role_tool_cap(role: &str) -> &'static [&'static str] {
    // Extraire le rôle après le préfixe `_` si présent
    let role = role.strip_prefix('_').unwrap_or(role);
    match role {
        "specifier" => &[
            "read_spec",
            "read_specs",
            "add_spec",
            "update_spec",
            "remove_spec",
            "finish_specs",
            "read_audit",
            "read_review",
            "read_architecture",
            "read_tasks",
            "read_execution",
            "read_exploration",
            "read_inbox",
            "resolve_gap",
            "ask_explorer",
        ],
        "auditor" => &[
            "read_increment",
            "read_spec",
            "read_specs",
            "read_audit",
            "write_audit",
            "read_exploration",
            "ask_explorer",
            "finish_audit",
            "run_read",
            "run_oracle",
        ],
        "explorer" => &[
            "read_architecture",
            "run_read",
            "outline_file",
            "find_symbol",
            "find_references",
            "web_search",
            "web_fetch",
            "write_exploration",
        ],
        "outliner" => &[
            "read_architecture",
            "run_read",
            "outline_file",
            "find_symbol",
            "find_references",
            "trace_calls",
            "write_outline",
        ],
        "planner" => &[
            "read_increment",
            "read_spec",
            "read_specs",
            "read_exploration",
            "read_architecture",
            "read_tasks",
            "read_task",
            "write_architecture",
            "add_deliverable",
            "update_deliverable",
            "remove_deliverable",
            "ask_explorer",
            "dispatch_backlogger",
            "finish_architecture",
            "finish_backlog",
            "release_deliverable",
            "run_read",
        ],
        "backlogger" => &[
            "read_spec",
            "read_specs",
            "read_architecture",
            "read_tasks",
            "read_task",
            "add_task",
            "update_task",
            "remove_task",
            "run_read",
        ],
        "lead" => &[
            "read_spec",
            "read_specs",
            "read_exploration",
            "read_fix",
            "read_architecture",
            "read_deliverable",
            "read_task",
            "route_task",
            "dispatch_backlogger",
            "ask_explorer",
            "escalate_user",
            "finish_execution",
            "note_task",
            "read_activity",
        ],
        "dev" => &[
            "read_architecture",
            "run_read",
            "run_write",
            "edit_file",
            "write_file",
            "move_file",
            "delete_file",
            "rename_symbol",
            "run_oracle",
            "report_task",
        ],
        "fixer" => &[
            "read_exploration",
            "read_architecture",
            "request_info",
            "run_read",
            "run_oracle",
            "get_git_diff",
            "write_fix",
        ],
        "reviewer" => &[
            "read_spec",
            "read_specs",
            "read_audit",
            "read_review",
            "read_architecture",
            "read_execution",
            "write_review",
            "ask_tester",
            "finish_review",
            "read_activity",
            "run_read",
            "run_oracle",
            "get_git_diff",
        ],
        // All of them work in its copy.
        "tester" => &[
            "read_architecture",
            "run_read",
            "edit_file",
            "write_file",
            "run_oracle",
            "request_info",
        ],
        _ => &[],
    }
}

pub fn filter_tools_for_role(role: &str, requested: &[&str]) -> Vec<&'static str> {
    let cap = harness_role_tool_cap(role);
    cap.iter()
        .copied()
        .filter(|t| requested.contains(t))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        HARNESS_ROLES, HARNESS_TOOLS, filter_tools_for_role, harness_role_tool_cap,
        harness_tool_schema,
    };

    #[test]
    fn every_agent_knows_its_place() {
        for role in super::HARNESS_ROLES {
            let prompt = super::agent_messages(role).unwrap();
            for item in [
                "- Purpose: ",
                "- Position: ",
                "- When done: ",
                "- When stuck: ",
            ] {
                assert!(prompt.contains(item), "{role} lacks `{item}`");
            }
        }
    }

    #[test]
    fn all_harness_tool_schemas_are_valid_yaml() {
        for name in HARNESS_TOOLS {
            let schema = harness_tool_schema(name).unwrap_or_else(|| panic!("tool {name} missing"));
            assert!(!schema.is_empty());
            let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(schema)
                .unwrap_or_else(|e| panic!("invalid YAML for {name}: {e}"));
            assert_eq!(value["name"].as_str(), Some(name));
            assert!(value["description"].as_str().is_some_and(|d| !d.is_empty()));
            assert_eq!(value["parameters"]["type"].as_str(), Some("object"));
            assert!(value["parameters"]["properties"].is_mapping());
            assert!(value["parameters"]["required"].is_sequence());
        }
    }

    #[test]
    fn isp_matrix_exhaustive_11_roles_x_53_tools() {
        let expected: &[(&str, &[&str])] = &[
            (
                "read_spec",
                &[
                    "specifier",
                    "auditor",
                    "planner",
                    "backlogger",
                    "lead",
                    "reviewer",
                ],
            ),
            (
                "read_specs",
                &[
                    "specifier",
                    "auditor",
                    "planner",
                    "backlogger",
                    "lead",
                    "reviewer",
                ],
            ),
            ("add_spec", &["specifier"]),
            ("update_spec", &["specifier"]),
            ("remove_spec", &["specifier"]),
            ("finish_specs", &["specifier"]),
            ("read_audit", &["specifier", "auditor", "reviewer"]),
            ("read_review", &["specifier", "reviewer"]),
            (
                "read_exploration",
                &["specifier", "auditor", "planner", "lead", "fixer"],
            ),
            ("read_fix", &["lead"]),
            (
                "read_architecture",
                &[
                    "specifier",
                    "explorer",
                    "outliner",
                    "planner",
                    "backlogger",
                    "lead",
                    "dev",
                    "fixer",
                    "reviewer",
                    "tester",
                ],
            ),
            (
                "read_tasks",
                &["specifier", "planner", "backlogger"],
            ),
            ("read_deliverable", &["lead"]),
            ("read_task", &["planner", "backlogger", "lead"]),
            ("add_task", &["backlogger"]),
            // The lead changes the plan through the backlogger.
            ("update_task", &["backlogger"]),
            ("remove_task", &["backlogger"]),
            ("note_task", &["lead"]),
            ("add_deliverable", &["planner"]),
            ("update_deliverable", &["planner"]),
            ("remove_deliverable", &["planner"]),
            ("read_inbox", &["specifier"]),
            ("resolve_gap", &["specifier"]),
            ("read_increment", &["auditor", "planner"]),
            ("write_audit", &["auditor"]),
            ("write_review", &["reviewer"]),
            ("write_exploration", &["explorer"]),
            ("write_fix", &["fixer"]),
            ("write_architecture", &["planner"]),
            ("ask_explorer", &["specifier", "auditor", "planner", "lead"]),
            ("dispatch_backlogger", &["planner", "lead"]),
            ("ask_tester", &["reviewer"]),
            // Only the harness runs a task, from the choice of the lead.
            ("dispatch_fixer", &[]),
            ("dispatch_dev", &[]),
            ("route_task", &["lead"]),
            ("read_execution", &["specifier", "reviewer"]),
            ("finish_audit", &["auditor"]),
            ("finish_execution", &["lead"]),
            ("finish_review", &["reviewer"]),
            ("report_task", &["dev"]),
            ("finish_architecture", &["planner"]),
            ("finish_backlog", &["planner"]),
            ("release_deliverable", &["planner"]),
            // Only a pilot talks to the user: the others ask who called them.
            ("escalate_user", &["lead"]),
            ("request_info", &["fixer", "tester"]),
            (
                "run_read",
                &[
                    "dev",
                    "auditor",
                    "explorer",
                    "outliner",
                    "planner",
                    "backlogger",
                    "fixer",
                    "reviewer",
                    "tester",
                ],
            ),
            ("run_write", &["dev"]),
            ("edit_file", &["dev", "tester"]),
            ("write_file", &["dev", "tester"]),
            ("move_file", &["dev"]),
            ("delete_file", &["dev"]),
            (
                "run_oracle",
                &["dev", "auditor", "tester", "fixer", "reviewer"],
            ),
            ("get_git_diff", &["reviewer", "fixer"]),
            ("web_search", &["explorer"]),
            ("web_fetch", &["explorer"]),
            ("read_activity", &["lead", "reviewer"]),
            ("outline_file", &["explorer", "outliner"]),
            ("find_symbol", &["explorer", "outliner"]),
            ("find_references", &["explorer", "outliner"]),
            ("trace_calls", &["outliner"]),
            ("write_outline", &["outliner"]),
            ("rename_symbol", &["dev"]),
        ];
        assert_eq!(expected.len(), HARNESS_TOOLS.len());
        for (tool, _) in expected {
            assert!(
                HARNESS_TOOLS.contains(tool),
                "tool {tool} missing from HARNESS_TOOLS"
            );
        }
        for tool in HARNESS_TOOLS {
            let allowed: &[&str] = expected
                .iter()
                .find(|(t, _)| *t == tool)
                .map(|(_, roles)| *roles)
                .unwrap_or(&[]);
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(
                    has,
                    allowed.contains(&role),
                    "tool {tool} / role {role}: unexpected access"
                );
            }
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_architecture");
            assert_eq!(has, role != "auditor", "read_architecture for {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"write_architecture");
            assert_eq!(has, role == "planner", "write_architecture for {role}");
        }
        assert!(!harness_role_tool_cap("backlogger").contains(&"read_exploration"));
        // It only learns about the code from the explorer.
        for tool in [
            "run_read",
            "outline_file",
            "find_symbol",
            "find_references",
            "get_git_diff",
            "read_fix",
            "write_fix",
            "dispatch_backlogger",
            "ask_tester",
            "dispatch_fixer",
            "dispatch_dev",
        ] {
            assert!(
                !harness_role_tool_cap("specifier").contains(&tool),
                "the specifier sees the code, or runs another agent: {tool}"
            );
        }
        for role in ["planner", "lead"] {
            assert!(
                !harness_role_tool_cap(role).contains(&"read_audit"),
                "read_audit for {role}"
            );
        }
        for role in ["explorer", "outliner", "dev", "tester", "backlogger"] {
            for t in [
                "ask_explorer",
                "dispatch_backlogger",
                "ask_tester",
                "dispatch_fixer",
                "dispatch_dev",
            ] {
                assert!(
                    !harness_role_tool_cap(role).contains(&t),
                    "delegation {t} exposed to {role}"
                );
            }
        }
        for t in [
            "dispatch_backlogger",
            "ask_tester",
            "dispatch_fixer",
            "dispatch_dev",
        ] {
            assert!(
                !harness_role_tool_cap("fixer").contains(&t),
                "delegation {t} exposed to the fixer"
            );
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_tasks");
            assert_eq!(
                has,
                ["specifier", "planner", "backlogger"].contains(&role),
                "read_tasks for {role}"
            );
            let has_deliverable = harness_role_tool_cap(role).contains(&"read_deliverable");
            assert_eq!(has_deliverable, role == "lead", "read_deliverable for {role}");
        }
        assert!(!harness_role_tool_cap("dev").contains(&"read_tasks"));
        assert!(!harness_role_tool_cap("fixer").contains(&"read_tasks"));
        for tool in ["add_spec", "update_spec", "remove_spec"] {
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(has, role == "specifier", "{tool} for {role}");
            }
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"add_task");
            assert_eq!(has, role == "backlogger", "add_task for {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"finish_backlog");
            assert_eq!(has, role == "planner", "finish_backlog for {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"finish_architecture");
            assert_eq!(has, role == "planner", "finish_architecture for {role}");
        }
        for tool in ["update_task", "remove_task"] {
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(has, role == "backlogger", "{tool} for {role}");
            }
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"note_task");
            assert_eq!(has, role == "lead", "note_task for {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_activity");
            assert_eq!(
                has,
                role == "lead" || role == "reviewer",
                "read_activity for {role}"
            );
        }
        assert!(harness_role_tool_cap("unknown-role").is_empty());
    }

    #[test]
    fn isp_matrix_fail_closed_filter_strictly_within_caps() {
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            let mut requested: Vec<&str> = HARNESS_TOOLS.to_vec();
            requested.push("unknown_tool");
            let kept = filter_tools_for_role(role, &requested);
            for tool in &kept {
                assert!(
                    cap.contains(tool),
                    "fail-closed violated: {tool} returned for {role} outside the cap"
                );
            }
            assert_eq!(kept, cap, "filter must return exactly the cap for {role}");
            for tool in HARNESS_TOOLS {
                if !cap.contains(&tool) {
                    assert!(
                        !filter_tools_for_role(role, &[tool]).contains(&tool),
                        "denied tool {tool} exposed again to {role}"
                    );
                }
            }
        }
        assert!(filter_tools_for_role("unknown-role", &HARNESS_TOOLS).is_empty());
    }
}
