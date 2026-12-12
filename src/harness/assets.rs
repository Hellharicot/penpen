//! Embedded assets of the DEV orchestration harness: built into the binary with
//! `include_str!`, never installed in `~/.config/penpen/`.

/// Roles of the 10 harness agents.
// Only the tests enumerate the embedded roles; the REPL goes through
// `resolve_harness_agent`.
#[allow(dead_code)]
pub const HARNESS_ROLES: [&str; 10] = [
    "auditor",
    "backlogger",
    "dev",
    "explorer",
    "fixer",
    "lead",
    "planner",
    "reviewer",
    "specifier",
    "tester",
];

/// Blackboard templates, enumerated by the tests.
#[allow(dead_code)]
pub const BLACKBOARD_TEMPLATES: [&str; 5] =
    ["architecture", "audit", "exploration", "fix", "review"];

macro_rules! harness_asset {
    ($name:ident, $path:literal) => {
        pub const $name: &str = include_str!(concat!("../../assets/harness/", $path));
    };
}

// --- Agent cards ---
harness_asset!(AGENT_CARD_AUDITOR, "agents/auditor/agent_card.yaml");
harness_asset!(AGENT_CARD_BACKLOGGER, "agents/backlogger/agent_card.yaml");
harness_asset!(AGENT_CARD_DEV, "agents/dev/agent_card.yaml");
harness_asset!(AGENT_CARD_EXPLORER, "agents/explorer/agent_card.yaml");
harness_asset!(AGENT_CARD_FIXER, "agents/fixer/agent_card.yaml");
harness_asset!(AGENT_CARD_LEAD, "agents/lead/agent_card.yaml");
harness_asset!(AGENT_CARD_PLANNER, "agents/planner/agent_card.yaml");
harness_asset!(AGENT_CARD_REVIEWER, "agents/reviewer/agent_card.yaml");
harness_asset!(AGENT_CARD_SPECIFIER, "agents/specifier/agent_card.yaml");
harness_asset!(AGENT_CARD_TESTER, "agents/tester/agent_card.yaml");

// --- Agent messages (system prompts) ---
harness_asset!(MESSAGES_AUDITOR, "agents/auditor/messages.md");
harness_asset!(MESSAGES_BACKLOGGER, "agents/backlogger/messages.md");
harness_asset!(MESSAGES_DEV, "agents/dev/messages.md");
harness_asset!(MESSAGES_EXPLORER, "agents/explorer/messages.md");
harness_asset!(MESSAGES_FIXER, "agents/fixer/messages.md");
harness_asset!(MESSAGES_LEAD, "agents/lead/messages.md");
harness_asset!(MESSAGES_PLANNER, "agents/planner/messages.md");
harness_asset!(MESSAGES_REVIEWER, "agents/reviewer/messages.md");
harness_asset!(MESSAGES_SPECIFIER, "agents/specifier/messages.md");
harness_asset!(MESSAGES_TESTER, "agents/tester/messages.md");

// --- Blackboard templates ---
harness_asset!(BLACKBOARD_ARCHITECTURE, "blackboard/architecture.md");
harness_asset!(BLACKBOARD_AUDIT, "blackboard/audit.md");
harness_asset!(BLACKBOARD_EXPLORATION, "blackboard/exploration.md");
harness_asset!(BLACKBOARD_FIX, "blackboard/fix.md");
harness_asset!(BLACKBOARD_REVIEW, "blackboard/review.md");

/// Embedded agent card for a given role, if known.
pub fn agent_card(role: &str) -> Option<&'static str> {
    match role {
        "auditor" => Some(AGENT_CARD_AUDITOR),
        "backlogger" => Some(AGENT_CARD_BACKLOGGER),
        "dev" => Some(AGENT_CARD_DEV),
        "explorer" => Some(AGENT_CARD_EXPLORER),
        "fixer" => Some(AGENT_CARD_FIXER),
        "lead" => Some(AGENT_CARD_LEAD),
        "planner" => Some(AGENT_CARD_PLANNER),
        "reviewer" => Some(AGENT_CARD_REVIEWER),
        "specifier" => Some(AGENT_CARD_SPECIFIER),
        "tester" => Some(AGENT_CARD_TESTER),
        _ => None,
    }
}

/// Embedded messages for a given role, if known.
pub fn agent_messages(role: &str) -> Option<&'static str> {
    match role {
        "auditor" => Some(MESSAGES_AUDITOR),
        "backlogger" => Some(MESSAGES_BACKLOGGER),
        "dev" => Some(MESSAGES_DEV),
        "explorer" => Some(MESSAGES_EXPLORER),
        "fixer" => Some(MESSAGES_FIXER),
        "lead" => Some(MESSAGES_LEAD),
        "planner" => Some(MESSAGES_PLANNER),
        "reviewer" => Some(MESSAGES_REVIEWER),
        "specifier" => Some(MESSAGES_SPECIFIER),
        "tester" => Some(MESSAGES_TESTER),
        _ => None,
    }
}

/// Embedded blackboard template, if known.
pub fn blackboard_template(name: &str) -> Option<&'static str> {
    match name {
        "architecture" => Some(BLACKBOARD_ARCHITECTURE),
        "audit" => Some(BLACKBOARD_AUDIT),
        "exploration" => Some(BLACKBOARD_EXPLORATION),
        "fix" => Some(BLACKBOARD_FIX),
        "review" => Some(BLACKBOARD_REVIEW),
        _ => None,
    }
}

/// Names of the native harness tools, enumerated by the tests.
#[allow(dead_code)]
pub const HARNESS_TOOLS: [&str; 39] = [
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
    "read_task",
    "add_task",
    "update_task",
    "remove_task",
    "write_audit",
    "write_review",
    "write_exploration",
    "write_fix",
    "write_architecture",
    "ask_explorer",
    "dispatch_backlogger",
    "ask_tester",
    "ask_fixer",
    "dispatch_dev",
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
    "get_git_diff",
    "web_search",
    "read_activity",
    "finish_backlog",
];

// --- YAML schemas of the native harness tools ---
harness_asset!(TOOL_READ_ARCHITECTURE, "tools/read_architecture.yaml");
harness_asset!(TOOL_READ_TASKS, "tools/read_tasks.yaml");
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
harness_asset!(TOOL_ASK_FIXER, "tools/ask_fixer.yaml");
harness_asset!(TOOL_DISPATCH_DEV, "tools/dispatch_dev.yaml");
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
harness_asset!(TOOL_RUN_READ, "tools/run_read.yaml");
harness_asset!(TOOL_RUN_WRITE, "tools/run_write.yaml");
harness_asset!(TOOL_RUN_ORACLE, "tools/run_oracle.yaml");
harness_asset!(TOOL_GET_GIT_DIFF, "tools/get_git_diff.yaml");
harness_asset!(TOOL_WEB_SEARCH, "tools/web_search.yaml");
harness_asset!(TOOL_READ_ACTIVITY, "tools/read_activity.yaml");
harness_asset!(TOOL_FINISH_BACKLOG, "tools/finish_backlog.yaml");

/// Embedded YAML schema of a native harness tool, if known.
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
        "read_task" => Some(TOOL_READ_TASK),
        "add_task" => Some(TOOL_ADD_TASK),
        "update_task" => Some(TOOL_UPDATE_TASK),
        "remove_task" => Some(TOOL_REMOVE_TASK),
        "write_audit" => Some(TOOL_WRITE_AUDIT),
        "write_review" => Some(TOOL_WRITE_REVIEW),
        "write_exploration" => Some(TOOL_WRITE_EXPLORATION),
        "write_fix" => Some(TOOL_WRITE_FIX),
        "write_architecture" => Some(TOOL_WRITE_ARCHITECTURE),
        "ask_explorer" => Some(TOOL_ASK_EXPLORER),
        "dispatch_backlogger" => Some(TOOL_DISPATCH_BACKLOGGER),
        "ask_tester" => Some(TOOL_ASK_TESTER),
        "ask_fixer" => Some(TOOL_ASK_FIXER),
        "dispatch_dev" => Some(TOOL_DISPATCH_DEV),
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
        "get_git_diff" => Some(TOOL_GET_GIT_DIFF),
        "web_search" => Some(TOOL_WEB_SEARCH),
        "read_activity" => Some(TOOL_READ_ACTIVITY),
        "finish_backlog" => Some(TOOL_FINISH_BACKLOG),
        _ => None,
    }
}

// --- ISP matrix: cap of native harness tools per role ---
//
// Role → native harness tools:
//
// | Role       | Allowed native tools                                                               |
// |------------|------------------------------------------------------------------------------------|
// | specifier  | add_spec, update_spec, remove_spec, read_spec, read_specs, read_audit, read_review, read_architecture, read_tasks (talks to the user directly in the REPL, WITHOUT escalate_user; only role that writes specs.yaml) |
// | auditor    | read_spec, read_specs, read_audit, write_audit, read_exploration, ask_explorer, finish_audit, run_read, run_oracle (WITHOUT read_architecture or run_write) |
// | explorer   | read_architecture, run_read, web_search, write_exploration (WITHOUT escalate_user, request_info, run_oracle) |
// | planner    | read_spec, read_specs, read_exploration, read_architecture, write_architecture, ask_explorer, dispatch_backlogger, finish_architecture, finish_backlog, run_read (de facto architect, WITHOUT read_review) |
// | backlogger | read_spec, read_specs, read_architecture, read_tasks, read_task, add_task, update_task, remove_task, run_read (full task CRUD; WITHOUT finish_backlog, reserved for the planner) |
// | lead       | read_spec, read_specs, read_exploration, read_fix, read_architecture, read_tasks, read_task, dispatch_dev, ask_explorer, ask_fixer, escalate_user, finish_execution, update_task, remove_task, read_activity |
// | dev        | read_architecture, run_read, run_write, run_oracle, report_task (WITHOUT read_tasks, update_task or remove_task) |
// | fixer      | read_exploration, read_architecture, request_info, run_read, run_oracle, get_git_diff, write_fix (WITHOUT read_tasks, read_spec, read_audit or ask_explorer; goes through request_info to the lead) |
// | reviewer   | read_spec, read_specs, read_audit, read_review, read_architecture, write_review, ask_tester, finish_review, read_activity, run_read, run_oracle, get_git_diff (run_oracle lets it run the oracles itself) |
// | tester     | read_architecture, run_read, run_write, run_oracle, escalate_user (WITHOUT request_info) |
//
// ISP rules:
// - `request_info`: fixer only (the fixer goes through the lead, which has access to
//   the explorer, the blackboard and the user);
// - `escalate_user`: lead + tester only;
// - `run_oracle`: dev, auditor, tester, fixer, reviewer;
// - `run_write`: dev + tester;
// - `get_git_diff`: reviewer + fixer;
// - `finish_backlog`: planner only (the backlogger ends its session and hands control
//   back; the planner does the final check and calls finish_backlog);
// - task CRUD: backlogger (add/update/remove/read_task/read_tasks) + lead
//   (read_task/read_tasks/update_task/remove_task);
// - `read_review`: specifier + reviewer (NOT planner);
// - `read_spec`/`read_audit`: NOT fixer (the lead provides the context via request_info);
// - `read_architecture`: all roles EXCEPT auditor;
// - `read_exploration`: auditor, planner, lead, fixer only;
// - `read_fix`/`write_fix`: fixer (write) + lead (read-only);
// - `write_architecture`: planner only (it is the de facto architect);
// - `read_tasks`: specifier + lead + backlogger — dev/fixer fail-closed;
// - delegation tools (`ask_*`, `dispatch_dev`): never exposed to non-pilot sub-agents
//   (explorer, dev, tester, backlogger and fixer have none);
// - unknown role => empty list (fail-closed).

/// Cap of native harness tools for a given role.
/// Hardcoded (never from external config); `delegate_agent` is never in it.
/// Unknown role => empty list (fail-closed).
pub fn harness_role_tool_cap(role: &str) -> &'static [&'static str] {
    match role {
        "specifier" => &[
            "read_spec",
            "read_specs",
            "add_spec",
            "update_spec",
            "remove_spec",
            "read_audit",
            "read_review",
            "read_architecture",
            "read_tasks",
        ],
        "auditor" => &[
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
            "web_search",
            "write_exploration",
        ],
        "planner" => &[
            "read_spec",
            "read_specs",
            "read_exploration",
            "read_architecture",
            "write_architecture",
            "ask_explorer",
            "dispatch_backlogger",
            "finish_architecture",
            "finish_backlog",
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
            "read_tasks",
            "read_task",
            "dispatch_dev",
            "ask_explorer",
            "ask_fixer",
            "escalate_user",
            "finish_execution",
            "update_task",
            "remove_task",
            "read_activity",
        ],
        "dev" => &[
            "read_architecture",
            "run_read",
            "run_write",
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
            "write_review",
            "ask_tester",
            "finish_review",
            "read_activity",
            "run_read",
            // The reviewer can run the oracles itself (cargo test/run)
            // before giving its verdict.
            "run_oracle",
            // Read-only and confined to the repository (rejects `..`/absolute
            // paths), based on `base_branch` in Phase 5: the reviewer bases
            // its verdict on the real diff.
            "get_git_diff",
        ],
        "tester" => &[
            "read_architecture",
            "run_read",
            "run_write",
            "run_oracle",
            "escalate_user",
        ],
        _ => &[],
    }
}

/// Filters a requested `use_tools` list: keeps only the intersection with the
/// role's cap (always applied, fail-closed on an unknown role).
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
        BLACKBOARD_TEMPLATES, HARNESS_ROLES, HARNESS_TOOLS, agent_card, agent_messages,
        blackboard_template, filter_tools_for_role, harness_role_tool_cap, harness_tool_schema,
    };
    use crate::harness::assets::AGENT_CARD_AUDITOR;
    use crate::harness::assets::AGENT_CARD_BACKLOGGER;
    use crate::harness::assets::AGENT_CARD_DEV;
    use crate::harness::assets::AGENT_CARD_EXPLORER;
    use crate::harness::assets::AGENT_CARD_FIXER;
    use crate::harness::assets::AGENT_CARD_LEAD;
    use crate::harness::assets::AGENT_CARD_PLANNER;
    use crate::harness::assets::AGENT_CARD_REVIEWER;
    use crate::harness::assets::AGENT_CARD_SPECIFIER;
    use crate::harness::assets::AGENT_CARD_TESTER;
    use crate::harness::assets::BLACKBOARD_ARCHITECTURE;
    use crate::harness::assets::BLACKBOARD_AUDIT;
    use crate::harness::assets::BLACKBOARD_EXPLORATION;
    use crate::harness::assets::BLACKBOARD_FIX;
    use crate::harness::assets::BLACKBOARD_REVIEW;
    use crate::harness::assets::MESSAGES_AUDITOR;
    use crate::harness::assets::MESSAGES_BACKLOGGER;
    use crate::harness::assets::MESSAGES_DEV;
    use crate::harness::assets::MESSAGES_EXPLORER;
    use crate::harness::assets::MESSAGES_FIXER;
    use crate::harness::assets::MESSAGES_LEAD;
    use crate::harness::assets::MESSAGES_PLANNER;
    use crate::harness::assets::MESSAGES_REVIEWER;
    use crate::harness::assets::MESSAGES_SPECIFIER;
    use crate::harness::assets::MESSAGES_TESTER;

    #[test]
    fn all_agent_cards_non_empty() {
        for card in [
            AGENT_CARD_AUDITOR,
            AGENT_CARD_BACKLOGGER,
            AGENT_CARD_DEV,
            AGENT_CARD_EXPLORER,
            AGENT_CARD_FIXER,
            AGENT_CARD_LEAD,
            AGENT_CARD_PLANNER,
            AGENT_CARD_REVIEWER,
            AGENT_CARD_SPECIFIER,
            AGENT_CARD_TESTER,
        ] {
            assert!(!card.is_empty());
            assert!(card.contains("name:"));
        }
    }

    #[test]
    fn all_agent_messages_non_empty() {
        for msg in [
            MESSAGES_AUDITOR,
            MESSAGES_BACKLOGGER,
            MESSAGES_DEV,
            MESSAGES_EXPLORER,
            MESSAGES_FIXER,
            MESSAGES_LEAD,
            MESSAGES_PLANNER,
            MESSAGES_REVIEWER,
            MESSAGES_SPECIFIER,
            MESSAGES_TESTER,
        ] {
            assert!(!msg.is_empty());
        }
    }

    #[test]
    fn all_blackboard_templates_non_empty() {
        for tpl in [
            BLACKBOARD_ARCHITECTURE,
            BLACKBOARD_AUDIT,
            BLACKBOARD_EXPLORATION,
            BLACKBOARD_FIX,
            BLACKBOARD_REVIEW,
        ] {
            assert!(!tpl.is_empty());
        }
    }

    #[test]
    fn accessors_cover_all_roles_and_templates() {
        for role in HARNESS_ROLES {
            assert!(agent_card(role).is_some_and(|c| !c.is_empty()));
            assert!(agent_messages(role).is_some_and(|m| !m.is_empty()));
        }
        assert!(agent_card("unknown").is_none());
        for name in BLACKBOARD_TEMPLATES {
            assert!(blackboard_template(name).is_some_and(|t| !t.is_empty()));
        }
        assert!(blackboard_template("unknown").is_none());
    }

    #[test]
    fn all_harness_tool_schemas_are_valid_yaml() {
        for name in HARNESS_TOOLS {
            let schema =
                harness_tool_schema(name).unwrap_or_else(|| panic!("tool {name} missing"));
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
    fn harness_tools_accessor_covers_all_39_tools() {
        assert_eq!(HARNESS_TOOLS.len(), 39);
        for name in HARNESS_TOOLS {
            assert!(harness_tool_schema(name).is_some_and(|s| !s.is_empty()));
        }
        assert!(harness_tool_schema("unknown").is_none());
    }

    #[test]
    fn role_tool_caps_match_spec_matrix() {
        assert_eq!(
            harness_role_tool_cap("specifier"),
            &[
                "read_spec",
                "read_specs",
                "add_spec",
                "update_spec",
                "remove_spec",
                "read_audit",
                "read_review",
                "read_architecture",
                "read_tasks"
            ]
        );
        assert_eq!(
            harness_role_tool_cap("auditor"),
            &[
                "read_spec",
                "read_specs",
                "read_audit",
                "write_audit",
                "read_exploration",
                "ask_explorer",
                "finish_audit",
                "run_read",
                "run_oracle"
            ]
        );
        assert_eq!(
            harness_role_tool_cap("lead"),
            &[
                "read_spec",
                "read_specs",
                "read_exploration",
                "read_fix",
                "read_architecture",
                "read_tasks",
                "read_task",
                "dispatch_dev",
                "ask_explorer",
                "ask_fixer",
                "escalate_user",
                "finish_execution",
                "update_task",
                "remove_task",
                "read_activity"
            ]
        );
        assert_eq!(
            harness_role_tool_cap("fixer"),
            &[
                "read_exploration",
                "read_architecture",
                "request_info",
                "run_read",
                "run_oracle",
                "get_git_diff",
                "write_fix"
            ]
        );
        assert_eq!(
            harness_role_tool_cap("dev"),
            &[
                "read_architecture",
                "run_read",
                "run_write",
                "run_oracle",
                "report_task"
            ]
        );
        // Each role gets exactly its cap.
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            assert!(!cap.is_empty(), "empty cap for {role}");
            let all: Vec<&str> = cap.to_vec();
            assert_eq!(filter_tools_for_role(role, &all), cap);
        }
    }

    #[test]
    fn isp_matrix_exploration_fix() {
        // read_exploration: auditor, planner, lead, fixer only (NOT backlogger).
        for role in ["auditor", "planner", "lead", "fixer"] {
            assert!(
                harness_role_tool_cap(role).contains(&"read_exploration"),
                "read_exploration missing for {role}"
            );
        }
        assert!(!harness_role_tool_cap("backlogger").contains(&"read_exploration"));
        // read_fix/write_fix: fixer (+ lead, read-only).
        assert!(!harness_role_tool_cap("fixer").contains(&"read_fix"));
        assert!(harness_role_tool_cap("fixer").contains(&"write_fix"));
        assert!(harness_role_tool_cap("lead").contains(&"read_fix"));
        assert!(!harness_role_tool_cap("lead").contains(&"write_fix"));
        for role in HARNESS_ROLES {
            if role != "fixer" && role != "lead" {
                assert!(
                    !harness_role_tool_cap(role).contains(&"read_fix"),
                    "read_fix for {role}"
                );
                assert!(
                    !harness_role_tool_cap(role).contains(&"write_fix"),
                    "write_fix for {role}"
                );
            }
        }
        // Fixer cap: no ask_* delegation; request_info exposed.
        let cap = harness_role_tool_cap("fixer");
        assert!(
            cap.contains(&"request_info"),
            "request_info must be exposed to the fixer"
        );
        for t in [
            "ask_explorer",
            "dispatch_backlogger",
            "ask_tester",
            "ask_fixer",
            "dispatch_dev",
        ] {
            assert!(!cap.contains(&t), "delegation {t} exposed to the fixer");
        }
        // Isolation of ask_*: auditor → ask_explorer only; planner → dispatch_backlogger + ask_explorer;
        // lead → ask_explorer + ask_fixer + dispatch_dev (never dispatch_backlogger/ask_tester).
        let auditor = harness_role_tool_cap("auditor");
        assert!(auditor.contains(&"ask_explorer"));
        for t in ["dispatch_backlogger", "ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(!auditor.contains(&t), "delegation {t} exposed to the auditor");
        }
        let planner = harness_role_tool_cap("planner");
        assert!(planner.contains(&"dispatch_backlogger") && planner.contains(&"ask_explorer"));
        for t in ["ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(!planner.contains(&t), "delegation {t} exposed to the planner");
        }
        let lead = harness_role_tool_cap("lead");
        assert!(
            lead.contains(&"ask_explorer")
                && lead.contains(&"ask_fixer")
                && lead.contains(&"dispatch_dev")
        );
        for t in ["dispatch_backlogger", "ask_tester"] {
            assert!(!lead.contains(&t), "delegation {t} exposed to the lead");
        }
    }

    #[test]
    fn filter_tools_drops_out_of_cap_tools() {
        let kept = filter_tools_for_role(
            "dev",
            &[
                "run_read",
                "run_write",
                "run_oracle",
                "add_spec",
                "fs_write",
                "report_task",
            ],
        );
        assert_eq!(
            kept,
            vec!["run_read", "run_write", "run_oracle", "report_task"]
        );
    }

    #[test]
    fn unknown_role_is_fail_closed() {
        assert!(harness_role_tool_cap("%nope%").is_empty());
        assert!(filter_tools_for_role("%nope%", &["read_spec", "run_oracle"]).is_empty());
    }

    #[test]
    fn delegate_agent_never_in_any_cap() {
        for role in HARNESS_ROLES {
            assert!(!harness_role_tool_cap(role).contains(&"delegate_agent"));
        }
        assert!(!filter_tools_for_role("lead", &["delegate_agent"]).contains(&"delegate_agent"));
    }

    /// Exhaustive ISP matrix: for each tool in HARNESS_TOOLS, check exactly which
    /// roles have access to it (and that the forbidden ones do not).
    #[test]
    fn isp_matrix_exhaustive_10_roles_x_39_tools() {
        // Expected access, tool by tool (allowed roles).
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
            ("read_audit", &["specifier", "auditor", "reviewer"]),
            ("read_review", &["specifier", "reviewer"]),
            ("read_exploration", &["auditor", "planner", "lead", "fixer"]),
            ("read_fix", &["lead"]),
            (
                "read_architecture",
                &[
                    "specifier",
                    "explorer",
                    "planner",
                    "backlogger",
                    "lead",
                    "dev",
                    "fixer",
                    "reviewer",
                    "tester",
                ],
            ),
            ("read_tasks", &["specifier", "backlogger", "lead"]),
            ("read_task", &["backlogger", "lead"]),
            ("add_task", &["backlogger"]),
            ("update_task", &["backlogger", "lead"]),
            ("remove_task", &["backlogger", "lead"]),
            ("write_audit", &["auditor"]),
            ("write_review", &["reviewer"]),
            ("write_exploration", &["explorer"]),
            ("write_fix", &["fixer"]),
            ("write_architecture", &["planner"]),
            ("ask_explorer", &["auditor", "planner", "lead"]),
            ("dispatch_backlogger", &["planner"]),
            ("ask_tester", &["reviewer"]),
            ("ask_fixer", &["lead"]),
            ("dispatch_dev", &["lead"]),
            ("finish_audit", &["auditor"]),
            ("finish_execution", &["lead"]),
            ("finish_review", &["reviewer"]),
            ("report_task", &["dev"]),
            ("finish_architecture", &["planner"]),
            ("finish_backlog", &["planner"]),
            ("escalate_user", &["lead", "tester"]),
            ("request_info", &["fixer"]),
            (
                "run_read",
                &[
                    "dev",
                    "auditor",
                    "explorer",
                    "planner",
                    "backlogger",
                    "fixer",
                    "reviewer",
                    "tester",
                ],
            ),
            ("run_write", &["dev", "tester"]),
            (
                "run_oracle",
                &["dev", "auditor", "tester", "fixer", "reviewer"],
            ),
            // get_git_diff = reviewer + fixer (read-only, based on base_branch in Phase 5).
            ("get_git_diff", &["reviewer", "fixer"]),
            ("web_search", &["explorer"]),
            ("read_activity", &["lead", "reviewer"]),
        ];
        assert_eq!(expected.len(), HARNESS_TOOLS.len());
        for (tool, _) in expected {
            assert!(
                HARNESS_TOOLS.contains(tool),
                "tool {tool} missing from HARNESS_TOOLS"
            );
        }
        // For each tool × each role: access == membership in the expected list.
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
        // read_architecture for all roles EXCEPT auditor.
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_architecture");
            assert_eq!(has, role != "auditor", "read_architecture for {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"write_architecture");
            assert_eq!(has, role == "planner", "write_architecture for {role}");
        }
        // Special cases: backlogger without read_exploration, blind specifier,
        // planner/lead without read_audit, delegation never given to non-pilot sub-agents.
        assert!(!harness_role_tool_cap("backlogger").contains(&"read_exploration"));
        for tool in ["read_exploration", "read_fix", "write_fix"] {
            assert!(
                !harness_role_tool_cap("specifier").contains(&tool),
                "blind specifier violated: {tool}"
            );
        }
        for role in ["planner", "lead"] {
            assert!(
                !harness_role_tool_cap(role).contains(&"read_audit"),
                "read_audit for {role}"
            );
        }
        for role in ["explorer", "dev", "tester", "specifier", "backlogger"] {
            for t in [
                "ask_explorer",
                "dispatch_backlogger",
                "ask_tester",
                "ask_fixer",
                "dispatch_dev",
            ] {
                assert!(
                    !harness_role_tool_cap(role).contains(&t),
                    "delegation {t} exposed to {role}"
                );
            }
        }
        // The fixer has no delegation tool.
        for t in ["dispatch_backlogger", "ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(
                !harness_role_tool_cap("fixer").contains(&t),
                "delegation {t} exposed to the fixer"
            );
        }
        // read_tasks = specifier + backlogger + lead only (dev/fixer fail-closed).
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_tasks");
            assert_eq!(
                has,
                role == "specifier" || role == "backlogger" || role == "lead",
                "read_tasks for {role}"
            );
        }
        // dev and fixer explicitly do NOT have read_tasks.
        assert!(!harness_role_tool_cap("dev").contains(&"read_tasks"));
        assert!(!harness_role_tool_cap("fixer").contains(&"read_tasks"));
        // Writing specs.yaml is reserved for the specifier (fail-closed elsewhere).
        for tool in ["add_spec", "update_spec", "remove_spec"] {
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(has, role == "specifier", "{tool} for {role}");
            }
        }
        // add_task = backlogger only; finish_architecture and finish_backlog =
        // planner only.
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
        // update_task / remove_task = backlogger + lead (the lead validates, not the dev).
        for tool in ["update_task", "remove_task"] {
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(
                    has,
                    role == "backlogger" || role == "lead",
                    "{tool} for {role}"
                );
            }
        }
        // read_activity = lead + reviewer only.
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_activity");
            assert_eq!(
                has,
                role == "lead" || role == "reviewer",
                "read_activity for {role}"
            );
        }
        // Fail-closed on an unknown role.
        assert!(harness_role_tool_cap("unknown-role").is_empty());
    }

    /// Fail-closed: `filter_tools_for_role` NEVER returns a tool outside the cap
    /// declared for the role, even when asked for all HARNESS_TOOLS plus unknown
    /// tools.
    #[test]
    fn isp_matrix_fail_closed_filter_strictly_within_caps() {
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            // Ask for every harness tool plus an unknown one: the result must be
            // exactly the cap.
            let mut requested: Vec<&str> = HARNESS_TOOLS.to_vec();
            requested.push("unknown_tool");
            let kept = filter_tools_for_role(role, &requested);
            for tool in &kept {
                assert!(
                    cap.contains(tool),
                    "fail-closed violated: {tool} returned for {role} outside the cap"
                );
            }
            assert_eq!(
                kept, cap,
                "filter must return exactly the cap for {role}"
            );
            // No tool denied by the matrix may reappear through the filter.
            for tool in HARNESS_TOOLS {
                if !cap.contains(&tool) {
                    assert!(
                        !filter_tools_for_role(role, &[tool]).contains(&tool),
                        "denied tool {tool} exposed again to {role}"
                    );
                }
            }
        }
        // Unknown role: empty list even when asking for everything.
        assert!(filter_tools_for_role("unknown-role", &HARNESS_TOOLS).is_empty());
    }
}
