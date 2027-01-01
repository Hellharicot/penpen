//! Prompts, templates and tool schemas embedded in the binary, and which tools each
//! role may use.

#[cfg(test)]
pub use crate::domain::config::settings::HARNESS_AGENT_ROLES as HARNESS_ROLES;

macro_rules! harness_asset {
    ($name:ident, $path:literal) => {
        pub const $name: &str = include_str!(concat!("../../../assets/harness/", $path));
    };
}

harness_asset!(AGENT_CARD_AUDITOR, "agents/PenCheck/agent_card.md");
harness_asset!(AGENT_CARD_BACKLOGGER, "agents/PenScribe/agent_card.md");
harness_asset!(AGENT_CARD_DEV, "agents/PenDev/agent_card.md");
harness_asset!(AGENT_CARD_EXPLORER, "agents/PenSearch/agent_card.md");
harness_asset!(AGENT_CARD_FIXER, "agents/PenFix/agent_card.md");
harness_asset!(AGENT_CARD_LEAD, "agents/PenBuild/agent_card.md");
harness_asset!(AGENT_CARD_OUTLINER, "agents/PenTrace/agent_card.md");
harness_asset!(AGENT_CARD_PLANNER, "agents/PenPlan/agent_card.md");
harness_asset!(AGENT_CARD_REVIEWER, "agents/PenCare/agent_card.md");
harness_asset!(AGENT_CARD_SPECIFIER, "agents/PenSpecs/agent_card.md");
harness_asset!(AGENT_CARD_TAGGER, "agents/PenTag/agent_card.md");
harness_asset!(AGENT_CARD_TESTER, "agents/PenTest/agent_card.md");
harness_asset!(AGENT_CARD_TRIMMER, "agents/PenTrim/agent_card.md");

harness_asset!(MESSAGES_AUDITOR, "agents/PenCheck/messages.md");
harness_asset!(MESSAGES_BACKLOGGER, "agents/PenScribe/messages.md");
harness_asset!(MESSAGES_DEV, "agents/PenDev/messages.md");
harness_asset!(MESSAGES_EXPLORER, "agents/PenSearch/messages.md");
harness_asset!(MESSAGES_FIXER, "agents/PenFix/messages.md");
harness_asset!(MESSAGES_LEAD, "agents/PenBuild/messages.md");
harness_asset!(MESSAGES_OUTLINER, "agents/PenTrace/messages.md");
harness_asset!(MESSAGES_PLANNER, "agents/PenPlan/messages.md");
harness_asset!(MESSAGES_REVIEWER, "agents/PenCare/messages.md");
harness_asset!(MESSAGES_SPECIFIER, "agents/PenSpecs/messages.md");
harness_asset!(MESSAGES_TAGGER, "agents/PenTag/messages.md");
harness_asset!(MESSAGES_TESTER, "agents/PenTest/messages.md");
harness_asset!(MESSAGES_TRIMMER, "agents/PenTrim/messages.md");

pub fn agent_card(role: &str) -> Option<&'static str> {
    match role {
        "PenCheck" => Some(AGENT_CARD_AUDITOR),
        "PenScribe" => Some(AGENT_CARD_BACKLOGGER),
        "PenDev" => Some(AGENT_CARD_DEV),
        "PenSearch" => Some(AGENT_CARD_EXPLORER),
        "PenFix" => Some(AGENT_CARD_FIXER),
        "PenBuild" => Some(AGENT_CARD_LEAD),
        "PenTrace" => Some(AGENT_CARD_OUTLINER),
        "PenPlan" => Some(AGENT_CARD_PLANNER),
        "PenCare" => Some(AGENT_CARD_REVIEWER),
        "PenSpecs" => Some(AGENT_CARD_SPECIFIER),
        "PenTag" => Some(AGENT_CARD_TAGGER),
        "PenTest" => Some(AGENT_CARD_TESTER),
        "PenTrim" => Some(AGENT_CARD_TRIMMER),
        _ => None,
    }
}

pub fn agent_messages(role: &str) -> Option<&'static str> {
    match role {
        "PenCheck" => Some(MESSAGES_AUDITOR),
        "PenScribe" => Some(MESSAGES_BACKLOGGER),
        "PenDev" => Some(MESSAGES_DEV),
        "PenSearch" => Some(MESSAGES_EXPLORER),
        "PenFix" => Some(MESSAGES_FIXER),
        "PenBuild" => Some(MESSAGES_LEAD),
        "PenTrace" => Some(MESSAGES_OUTLINER),
        "PenPlan" => Some(MESSAGES_PLANNER),
        "PenCare" => Some(MESSAGES_REVIEWER),
        "PenSpecs" => Some(MESSAGES_SPECIFIER),
        "PenTag" => Some(MESSAGES_TAGGER),
        "PenTest" => Some(MESSAGES_TESTER),
        "PenTrim" => Some(MESSAGES_TRIMMER),
        _ => None,
    }
}

pub const HARNESS_TOOLS: [&str; 69] = [
    "read_spec",
    "read_specs",
    "add_spec",
    "add_specs",
    "update_spec",
    "remove_spec",
    "read_story",
    "read_stories",
    "add_story",
    "update_story",
    "remove_story",
    "read_audit",
    "read_review",
    "read_exploration",
    "read_trace",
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
    "ask_pensearch",
    "dispatch_penscribe",
    "ask_pentest",
    "dispatch_penfix",
    "dispatch_pendev",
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
    "run_check",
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
    "finish_backlog",
    "release_deliverable",
    "route_task",
    "read_execution",
];

harness_asset!(TOOL_READ_ARCHITECTURE, "tools/read_architecture.toml");
harness_asset!(TOOL_READ_TASKS, "tools/read_tasks.toml");
harness_asset!(TOOL_READ_DELIVERABLE, "tools/read_deliverable.toml");
harness_asset!(TOOL_READ_SPEC, "tools/read_spec.toml");
harness_asset!(TOOL_READ_SPECS, "tools/read_specs.toml");
harness_asset!(TOOL_ADD_SPEC, "tools/add_spec.toml");
harness_asset!(TOOL_ADD_SPECS, "tools/add_specs.toml");
harness_asset!(TOOL_UPDATE_SPEC, "tools/update_spec.toml");
harness_asset!(TOOL_REMOVE_SPEC, "tools/remove_spec.toml");
harness_asset!(TOOL_READ_STORY, "tools/read_story.toml");
harness_asset!(TOOL_READ_STORIES, "tools/read_stories.toml");
harness_asset!(TOOL_ADD_STORY, "tools/add_story.toml");
harness_asset!(TOOL_UPDATE_STORY, "tools/update_story.toml");
harness_asset!(TOOL_REMOVE_STORY, "tools/remove_story.toml");
harness_asset!(TOOL_READ_AUDIT, "tools/read_audit.toml");
harness_asset!(TOOL_READ_REVIEW, "tools/read_review.toml");
harness_asset!(TOOL_READ_EXPLORATION, "tools/read_exploration.toml");
harness_asset!(TOOL_READ_TRACE, "tools/read_trace.toml");
harness_asset!(TOOL_READ_FIX, "tools/read_fix.toml");
harness_asset!(TOOL_WRITE_ARCHITECTURE, "tools/write_architecture.toml");
harness_asset!(TOOL_WRITE_AUDIT, "tools/write_audit.toml");
harness_asset!(TOOL_WRITE_REVIEW, "tools/write_review.toml");
harness_asset!(TOOL_WRITE_EXPLORATION, "tools/write_exploration.toml");
harness_asset!(TOOL_WRITE_FIX, "tools/write_fix.toml");
harness_asset!(TOOL_ASK_EXPLORER, "tools/ask_pensearch.toml");
harness_asset!(TOOL_DISPATCH_BACKLOGGER, "tools/dispatch_penscribe.toml");
harness_asset!(TOOL_ASK_TESTER, "tools/ask_pentest.toml");
harness_asset!(TOOL_DISPATCH_FIXER, "tools/dispatch_penfix.toml");
harness_asset!(TOOL_DISPATCH_DEV, "tools/dispatch_pendev.toml");
harness_asset!(TOOL_FINISH_SPECS, "tools/finish_specs.toml");
harness_asset!(TOOL_FINISH_AUDIT, "tools/finish_audit.toml");
harness_asset!(TOOL_FINISH_EXECUTION, "tools/finish_execution.toml");
harness_asset!(TOOL_FINISH_REVIEW, "tools/finish_review.toml");
harness_asset!(TOOL_REPORT_TASK, "tools/report_task.toml");
harness_asset!(TOOL_ESCALATE_USER, "tools/escalate_user.toml");
harness_asset!(TOOL_REQUEST_INFO, "tools/request_info.toml");
harness_asset!(TOOL_FINISH_ARCHITECTURE, "tools/finish_architecture.toml");
harness_asset!(TOOL_READ_TASK, "tools/read_task.toml");
harness_asset!(TOOL_ADD_TASK, "tools/add_task.toml");
harness_asset!(TOOL_UPDATE_TASK, "tools/update_task.toml");
harness_asset!(TOOL_REMOVE_TASK, "tools/remove_task.toml");
harness_asset!(TOOL_NOTE_TASK, "tools/note_task.toml");
harness_asset!(TOOL_ADD_DELIVERABLE, "tools/add_deliverable.toml");
harness_asset!(TOOL_UPDATE_DELIVERABLE, "tools/update_deliverable.toml");
harness_asset!(TOOL_REMOVE_DELIVERABLE, "tools/remove_deliverable.toml");
harness_asset!(TOOL_READ_INBOX, "tools/read_inbox.toml");
harness_asset!(TOOL_RESOLVE_GAP, "tools/resolve_gap.toml");
harness_asset!(TOOL_READ_INCREMENT, "tools/read_increment.toml");
harness_asset!(TOOL_RUN_READ, "tools/run_read.toml");
harness_asset!(TOOL_RUN_WRITE, "tools/run_write.toml");
harness_asset!(TOOL_RUN_ORACLE, "tools/run_oracle.toml");
harness_asset!(TOOL_RUN_CHECK, "tools/run_check.toml");
harness_asset!(TOOL_EDIT_FILE, "tools/edit_file.toml");
harness_asset!(TOOL_WRITE_FILE, "tools/write_file.toml");
harness_asset!(TOOL_MOVE_FILE, "tools/move_file.toml");
harness_asset!(TOOL_DELETE_FILE, "tools/delete_file.toml");
harness_asset!(TOOL_OUTLINE_FILE, "tools/outline_file.toml");
harness_asset!(TOOL_FIND_SYMBOL, "tools/find_symbol.toml");
harness_asset!(TOOL_FIND_REFERENCES, "tools/find_references.toml");
harness_asset!(TOOL_TRACE_CALLS, "tools/trace_calls.toml");
harness_asset!(TOOL_RENAME_SYMBOL, "tools/rename_symbol.toml");
harness_asset!(TOOL_WRITE_OUTLINE, "tools/write_outline.toml");
harness_asset!(TOOL_GET_GIT_DIFF, "tools/get_git_diff.toml");
harness_asset!(TOOL_WEB_SEARCH, "tools/web_search.toml");
harness_asset!(TOOL_WEB_FETCH, "tools/web_fetch.toml");
harness_asset!(TOOL_FINISH_BACKLOG, "tools/finish_backlog.toml");
harness_asset!(TOOL_RELEASE_DELIVERABLE, "tools/release_deliverable.toml");
harness_asset!(TOOL_ROUTE_TASK, "tools/route_task.toml");
harness_asset!(TOOL_READ_EXECUTION, "tools/read_execution.toml");

pub fn harness_tool_schema(name: &str) -> Option<&'static str> {
    match name {
        "read_spec" => Some(TOOL_READ_SPEC),
        "read_specs" => Some(TOOL_READ_SPECS),
        "add_spec" => Some(TOOL_ADD_SPEC),
        "add_specs" => Some(TOOL_ADD_SPECS),
        "update_spec" => Some(TOOL_UPDATE_SPEC),
        "remove_spec" => Some(TOOL_REMOVE_SPEC),
        "read_story" => Some(TOOL_READ_STORY),
        "read_stories" => Some(TOOL_READ_STORIES),
        "add_story" => Some(TOOL_ADD_STORY),
        "update_story" => Some(TOOL_UPDATE_STORY),
        "remove_story" => Some(TOOL_REMOVE_STORY),
        "read_audit" => Some(TOOL_READ_AUDIT),
        "read_review" => Some(TOOL_READ_REVIEW),
        "read_exploration" => Some(TOOL_READ_EXPLORATION),
        "read_trace" => Some(TOOL_READ_TRACE),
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
        "ask_pensearch" => Some(TOOL_ASK_EXPLORER),
        "dispatch_penscribe" => Some(TOOL_DISPATCH_BACKLOGGER),
        "ask_pentest" => Some(TOOL_ASK_TESTER),
        "dispatch_penfix" => Some(TOOL_DISPATCH_FIXER),
        "dispatch_pendev" => Some(TOOL_DISPATCH_DEV),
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
        "run_check" => Some(TOOL_RUN_CHECK),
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
const SPECIFIER_TOOLS: &[&str] = &[
    "read_spec",
    "read_specs",
    "add_spec",
    "add_specs",
    "update_spec",
    "remove_spec",
    "read_story",
    "read_stories",
    "add_story",
    "update_story",
    "remove_story",
    "finish_specs",
    "read_audit",
    "read_review",
    "read_architecture",
    "read_tasks",
    "read_execution",
    "read_exploration",
    "read_inbox",
    "resolve_gap",
    "ask_pensearch",
];

const AUDITOR_TOOLS: &[&str] = &[
    "read_increment",
    "read_spec",
    "read_specs",
    "read_story",
    "read_stories",
    "read_audit",
    "write_audit",
    "read_exploration",
    "ask_pensearch",
    "finish_audit",
    "run_read",
    "run_oracle",
];

const EXPLORER_TOOLS: &[&str] = &[
    "read_spec",
    "read_architecture",
    "read_exploration",
    "run_read",
    "outline_file",
    "find_symbol",
    "find_references",
    "web_search",
    "web_fetch",
    "write_exploration",
];

const OUTLINER_TOOLS: &[&str] = &[
    "read_architecture",
    "read_exploration",
    "read_trace",
    "run_read",
    "outline_file",
    "find_symbol",
    "find_references",
    "trace_calls",
    "write_outline",
];

const PLANNER_TOOLS: &[&str] = &[
    "read_increment",
    "read_spec",
    "read_specs",
    "read_story",
    "read_stories",
    "read_exploration",
    "read_architecture",
    "read_tasks",
    "read_task",
    "write_architecture",
    "add_deliverable",
    "update_deliverable",
    "remove_deliverable",
    "ask_pensearch",
    "dispatch_penscribe",
    "finish_architecture",
    "finish_backlog",
    "release_deliverable",
    "run_read",
];

const BACKLOGGER_TOOLS: &[&str] = &[
    "read_spec",
    "read_specs",
    "read_story",
    "read_stories",
    "read_architecture",
    "read_tasks",
    "read_task",
    "add_task",
    "update_task",
    "remove_task",
    "run_read",
];

const LEAD_TOOLS: &[&str] = &[
    "read_spec",
    "read_specs",
    "read_story",
    "read_stories",
    "read_exploration",
    "read_fix",
    "read_architecture",
    "read_deliverable",
    "read_task",
    "route_task",
    "dispatch_penscribe",
    "ask_pensearch",
    "escalate_user",
    "finish_execution",
    "note_task",
];

const DEV_TOOLS: &[&str] = &[
    "read_architecture",
    "run_read",
    "edit_file",
    "write_file",
    "move_file",
    "delete_file",
    "rename_symbol",
    "run_check",
    "report_task",
];

const FIXER_TOOLS: &[&str] = &[
    "read_exploration",
    "read_architecture",
    "request_info",
    "run_read",
    "run_oracle",
    "get_git_diff",
    "write_fix",
];

const REVIEWER_TOOLS: &[&str] = &[
    "read_spec",
    "read_specs",
    "read_story",
    "read_stories",
    "read_audit",
    "read_review",
    "read_architecture",
    "read_execution",
    "write_review",
    "ask_pentest",
    "finish_review",
    "run_read",
    "run_oracle",
    "get_git_diff",
];

// All of them work in its copy.
const TESTER_TOOLS: &[&str] = &[
    "read_architecture",
    "run_read",
    "edit_file",
    "write_file",
    "run_check",
    "run_oracle",
    "request_info",
];

// Strictly read-only neutral test classification after deliverable acceptance.
const TAGGER_TOOLS: &[&str] = &["run_read"];

// Strictly test-only trimming after deliverable acceptance.
const TRIMMER_TOOLS: &[&str] = &["run_read", "edit_file", "delete_file", "run_oracle"];

pub fn harness_role_tool_cap(role: &str) -> &'static [&'static str] {
    match role {
        "PenSpecs" => SPECIFIER_TOOLS,
        "PenCheck" => AUDITOR_TOOLS,
        "PenSearch" => EXPLORER_TOOLS,
        "PenTrace" => OUTLINER_TOOLS,
        "PenPlan" => PLANNER_TOOLS,
        "PenScribe" => BACKLOGGER_TOOLS,
        "PenBuild" => LEAD_TOOLS,
        "PenDev" => DEV_TOOLS,
        "PenFix" => FIXER_TOOLS,
        "PenCare" => REVIEWER_TOOLS,
        "PenTag" => TAGGER_TOOLS,
        "PenTest" => TESTER_TOOLS,
        "PenTrim" => TRIMMER_TOOLS,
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
            assert!(
                prompt.contains("five-phase harness")
                    || prompt.contains("all five phases of the harness"),
                "{role} lacks five-phase harness orientation"
            );
            for item in ["<position>", "- Input: ", "- Output: ", "</position>"] {
                assert!(prompt.contains(item), "{role} lacks `{item}`");
            }
        }
    }

    #[test]
    fn all_harness_tool_schemas_are_valid() {
        for name in HARNESS_TOOLS {
            let schema = harness_tool_schema(name).unwrap_or_else(|| panic!("tool {name} missing"));
            assert!(!schema.is_empty());
            let value: serde_json::Value = toml_edit::de::from_str(schema)
                .unwrap_or_else(|e| panic!("invalid TOML for {name}: {e}"));
            assert_eq!(value["name"].as_str(), Some(name));
            assert!(value["description"].as_str().is_some_and(|d| !d.is_empty()));
            assert_eq!(value["parameters"]["type"].as_str(), Some("object"));
            assert!(value["parameters"]["properties"].is_object());
            assert!(value["parameters"]["required"].is_array());
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test scenario kept intact for readability"
    )]
    fn isp_matrix_exhaustive_11_roles_x_53_tools() {
        let expected: &[(&str, &[&str])] = &[
            (
                "read_spec",
                &[
                    "PenSpecs",
                    "PenCheck",
                    "PenSearch",
                    "PenPlan",
                    "PenScribe",
                    "PenBuild",
                    "PenCare",
                ],
            ),
            (
                "read_specs",
                &[
                    "PenSpecs",
                    "PenCheck",
                    "PenPlan",
                    "PenScribe",
                    "PenBuild",
                    "PenCare",
                ],
            ),
            ("add_spec", &["PenSpecs"]),
            ("add_specs", &["PenSpecs"]),
            ("update_spec", &["PenSpecs"]),
            ("remove_spec", &["PenSpecs"]),
            (
                "read_story",
                &[
                    "PenSpecs",
                    "PenCheck",
                    "PenPlan",
                    "PenScribe",
                    "PenBuild",
                    "PenCare",
                ],
            ),
            (
                "read_stories",
                &[
                    "PenSpecs",
                    "PenCheck",
                    "PenPlan",
                    "PenScribe",
                    "PenBuild",
                    "PenCare",
                ],
            ),
            ("add_story", &["PenSpecs"]),
            ("update_story", &["PenSpecs"]),
            ("remove_story", &["PenSpecs"]),
            ("finish_specs", &["PenSpecs"]),
            ("read_audit", &["PenSpecs", "PenCheck", "PenCare"]),
            ("read_review", &["PenSpecs", "PenCare"]),
            (
                "read_exploration",
                &[
                    "PenSpecs",
                    "PenCheck",
                    "PenSearch",
                    "PenPlan",
                    "PenTrace",
                    "PenBuild",
                    "PenFix",
                ],
            ),
            ("read_trace", &["PenTrace"]),
            ("read_fix", &["PenBuild"]),
            (
                "read_architecture",
                &[
                    "PenSpecs",
                    "PenSearch",
                    "PenTrace",
                    "PenPlan",
                    "PenScribe",
                    "PenBuild",
                    "PenDev",
                    "PenFix",
                    "PenCare",
                    "PenTest",
                ],
            ),
            ("read_tasks", &["PenSpecs", "PenPlan", "PenScribe"]),
            ("read_deliverable", &["PenBuild"]),
            ("read_task", &["PenPlan", "PenScribe", "PenBuild"]),
            ("add_task", &["PenScribe"]),
            // PenBuild changes the plan through PenScribe.
            ("update_task", &["PenScribe"]),
            ("remove_task", &["PenScribe"]),
            ("note_task", &["PenBuild"]),
            ("add_deliverable", &["PenPlan"]),
            ("update_deliverable", &["PenPlan"]),
            ("remove_deliverable", &["PenPlan"]),
            ("read_inbox", &["PenSpecs"]),
            ("resolve_gap", &["PenSpecs"]),
            ("read_increment", &["PenCheck", "PenPlan"]),
            ("write_audit", &["PenCheck"]),
            ("write_review", &["PenCare"]),
            ("write_exploration", &["PenSearch"]),
            ("write_fix", &["PenFix"]),
            ("write_architecture", &["PenPlan"]),
            (
                "ask_pensearch",
                &["PenSpecs", "PenCheck", "PenPlan", "PenBuild"],
            ),
            ("dispatch_penscribe", &["PenPlan", "PenBuild"]),
            ("ask_pentest", &["PenCare"]),
            // Only the harness runs a task, from the choice of PenBuild.
            ("dispatch_penfix", &[]),
            ("dispatch_pendev", &[]),
            ("route_task", &["PenBuild"]),
            ("read_execution", &["PenSpecs", "PenCare"]),
            ("finish_audit", &["PenCheck"]),
            ("finish_execution", &["PenBuild"]),
            ("finish_review", &["PenCare"]),
            ("report_task", &["PenDev"]),
            ("finish_architecture", &["PenPlan"]),
            ("finish_backlog", &["PenPlan"]),
            ("release_deliverable", &["PenPlan"]),
            // Only a pilot talks to the user: the others ask who called them.
            ("escalate_user", &["PenBuild"]),
            ("request_info", &["PenFix", "PenTest"]),
            (
                "run_read",
                &[
                    "PenDev",
                    "PenCheck",
                    "PenSearch",
                    "PenTrace",
                    "PenPlan",
                    "PenScribe",
                    "PenFix",
                    "PenCare",
                    "PenTag",
                    "PenTest",
                    "PenTrim",
                ],
            ),
            ("run_write", &[]),
            ("edit_file", &["PenDev", "PenTest", "PenTrim"]),
            ("write_file", &["PenDev", "PenTest"]),
            ("move_file", &["PenDev"]),
            ("delete_file", &["PenDev", "PenTrim"]),
            (
                "run_oracle",
                &["PenCheck", "PenTest", "PenFix", "PenCare", "PenTrim"],
            ),
            // Only whether the code compiles: the harness runs the tests.
            ("run_check", &["PenDev", "PenTest"]),
            ("get_git_diff", &["PenCare", "PenFix"]),
            ("web_search", &["PenSearch"]),
            ("web_fetch", &["PenSearch"]),
            ("outline_file", &["PenSearch", "PenTrace"]),
            ("find_symbol", &["PenSearch", "PenTrace"]),
            ("find_references", &["PenSearch", "PenTrace"]),
            ("trace_calls", &["PenTrace"]),
            ("write_outline", &["PenTrace"]),
            ("rename_symbol", &["PenDev"]),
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
            assert_eq!(
                has,
                !matches!(role, "PenCheck" | "PenTag" | "PenTrim"),
                "read_architecture for {role}"
            );
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"write_architecture");
            assert_eq!(has, role == "PenPlan", "write_architecture for {role}");
        }
        assert!(!harness_role_tool_cap("PenScribe").contains(&"read_exploration"));
        // It only learns about the code from PenSearch.
        for tool in [
            "run_read",
            "outline_file",
            "find_symbol",
            "find_references",
            "get_git_diff",
            "read_fix",
            "write_fix",
            "dispatch_penscribe",
            "ask_pentest",
            "dispatch_penfix",
            "dispatch_pendev",
        ] {
            assert!(
                !harness_role_tool_cap("PenSpecs").contains(&tool),
                "PenSpecs sees the code, or runs another agent: {tool}"
            );
        }
        for role in ["PenPlan", "PenBuild"] {
            assert!(
                !harness_role_tool_cap(role).contains(&"read_audit"),
                "read_audit for {role}"
            );
        }
        for role in ["PenSearch", "PenTrace", "PenDev", "PenTest", "PenScribe"] {
            for t in [
                "ask_pensearch",
                "dispatch_penscribe",
                "ask_pentest",
                "dispatch_penfix",
                "dispatch_pendev",
            ] {
                assert!(
                    !harness_role_tool_cap(role).contains(&t),
                    "delegation {t} exposed to {role}"
                );
            }
        }
        for t in [
            "dispatch_penscribe",
            "ask_pentest",
            "dispatch_penfix",
            "dispatch_pendev",
        ] {
            assert!(
                !harness_role_tool_cap("PenFix").contains(&t),
                "delegation {t} exposed to PenFix"
            );
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_tasks");
            assert_eq!(
                has,
                ["PenSpecs", "PenPlan", "PenScribe"].contains(&role),
                "read_tasks for {role}"
            );
            let has_deliverable = harness_role_tool_cap(role).contains(&"read_deliverable");
            assert_eq!(
                has_deliverable,
                role == "PenBuild",
                "read_deliverable for {role}"
            );
        }
        assert!(!harness_role_tool_cap("PenDev").contains(&"read_tasks"));
        assert!(!harness_role_tool_cap("PenFix").contains(&"read_tasks"));
        for tool in ["add_spec", "add_specs", "update_spec", "remove_spec"] {
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(has, role == "PenSpecs", "{tool} for {role}");
            }
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"add_task");
            assert_eq!(has, role == "PenScribe", "add_task for {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"finish_backlog");
            assert_eq!(has, role == "PenPlan", "finish_backlog for {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"finish_architecture");
            assert_eq!(has, role == "PenPlan", "finish_architecture for {role}");
        }
        for tool in ["update_task", "remove_task"] {
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(has, role == "PenScribe", "{tool} for {role}");
            }
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"note_task");
            assert_eq!(has, role == "PenBuild", "note_task for {role}");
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
            for tool in HARNESS_TOOLS.iter().filter(|tool| !cap.contains(tool)) {
                assert!(
                    !filter_tools_for_role(role, &[tool]).contains(tool),
                    "denied tool {tool} exposed again to {role}"
                );
            }
        }
        assert!(filter_tools_for_role("unknown-role", &HARNESS_TOOLS).is_empty());
    }
}
