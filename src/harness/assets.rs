//! Assets embarqués du harnais d'orchestration DEV (décision Q4) :
//! embarqués dans le binaire via `include_str!`, jamais installés dans
//! `~/.config/penpen/`.

/// Rôles des 10 agents du harnais.
// API volontaire pour tests (énumération des rôles embarqués) — le câblage
// REPL passe par `resolve_harness_agent` (étape 41).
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

/// Templates du blackboard. API volontaire pour tests (étape 41).
/// C91 : `spec` (specs.md) retiré — `specs.yaml` seul.
#[allow(dead_code)]
pub const BLACKBOARD_TEMPLATES: [&str; 5] =
    ["architecture", "audit", "exploration", "fix", "review"];

macro_rules! harness_asset {
    ($name:ident, $path:literal) => {
        pub const $name: &str = include_str!(concat!("../../assets/harness/", $path));
    };
}

// --- Cartes d'agents ---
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

// --- Messages (prompts système) des agents ---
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

// --- Templates blackboard ---
harness_asset!(BLACKBOARD_ARCHITECTURE, "blackboard/architecture.md");
harness_asset!(BLACKBOARD_AUDIT, "blackboard/audit.md");
harness_asset!(BLACKBOARD_EXPLORATION, "blackboard/exploration.md");
harness_asset!(BLACKBOARD_FIX, "blackboard/fix.md");
harness_asset!(BLACKBOARD_REVIEW, "blackboard/review.md");

/// Carte d'agent embarquée pour un rôle donné, si reconnu.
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

/// Messages embarqués pour un rôle donné, si reconnu.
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

/// Template blackboard embarqué, si reconnu.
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

/// Noms des outils natifs du harnais (42 - 2 retirés : `read_test_report`/
/// `write_test_report`, le rapport du tester reste conversationnel ; `read_plan`
/// supprimé, inutilisé).
/// API volontaire pour tests (étape 41).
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

// --- Schémas YAML des outils natifs du harnais ---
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

/// Schéma YAML embarqué d'un outil natif du harnais, si reconnu.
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

// --- Matrice ISP : plafond d'outils natifs du harnais par rôle (spec §5) ---
//
// Tableau rôle → outils natifs du harnais (matrice ISP refondue) :
//
// | Rôle       | Outils natifs autorisés                                                            |
// |------------|------------------------------------------------------------------------------------|
// | specifier  | add_spec, update_spec, remove_spec, read_spec, read_specs, read_audit, read_review, read_architecture, read_tasks (REPL direct avec l'utilisateur, SANS escalate_user ; C91 : CRUD specs.yaml, specifier seul en écriture) |
// | auditor    | read_spec, read_specs, read_audit, write_audit, read_exploration, ask_explorer, finish_audit, run_read, run_oracle (SANS read_architecture ; SANS run_write ; C91 : lecture specs.yaml) |
// | explorer   | read_architecture, run_read, web_search, write_exploration (SANS escalate_user, request_info, run_oracle) |
// | planner    | read_spec, read_specs, read_exploration, read_architecture, write_architecture, ask_explorer, dispatch_backlogger, finish_architecture, finish_backlog, run_read (C82 : planner architecte de fait, SANS read_review) |
// | backlogger | read_spec, read_specs, read_architecture, read_tasks, read_task, add_task, update_task, remove_task, run_read (CRUD tâches complet ; SANS finish_backlog — réservé au planner) |
// | lead       | read_spec, read_specs, read_exploration, read_fix, read_architecture, read_tasks, read_task, dispatch_dev, ask_explorer, ask_fixer, escalate_user, finish_execution, update_task, remove_task, read_activity (C92 : CRUD tâches) |
// | dev        | read_architecture, run_read, run_write, run_oracle, report_task (SANS read_tasks ; SANS update_task/remove_task) |
// | fixer      | read_exploration, read_architecture, request_info, run_read, run_oracle, get_git_diff, write_fix (SANS read_tasks ; SANS read_spec/read_audit/ask_explorer ; passe par request_info au lead) |
// | reviewer   | read_spec, read_specs, read_audit, read_review, read_architecture, write_review, ask_tester, finish_review, read_activity, run_read, run_oracle, get_git_diff (C91 : read_specs ; run_oracle pour lancer les oracles lui-même) |
// | tester     | read_architecture, run_read, run_write, run_oracle, escalate_user (SANS request_info) |
//
// Règles ISP (matrice refondue) :
// - `request_info` : fixer seul (le fixer passe par le lead, qui a accès à
//   l'explorateur, au blackboard et à l'utilisateur) ;
// - `escalate_user` : lead + tester seuls ;
// - `run_oracle` : dev, auditor, tester, fixer, reviewer ;
// - `run_write` : dev + tester ;
// - `get_git_diff` : reviewer + fixer ;
// - `finish_backlog` : planner seul (le backlogger termine sa session et rend
//   la main ; c'est le planner qui fait le contrôle final et appelle finish_backlog) ;
// - CRUD tâches : backlogger (add/update/remove/read_task/read_tasks) + lead
//   (read_task/read_tasks/update_task/remove_task) ;
// - `read_review` : specifier + reviewer (PAS planner) ;
// - `read_spec`/`read_audit` : PAS fixer (le lead fournit le contexte via request_info) ;
// - `read_architecture` : tous les rôles SAUF auditor ;
// - `read_exploration` : pilotes uniquement (auditor, planner, lead, fixer) ;
// - `read_fix`/`write_fix` : fixer (écriture) + lead (lecture seule) ;
// - `write_architecture` : planner seul (C82 — le planner est architecte de fait) ;
// - `read_tasks` : specifier + lead + backlogger — dev/fixer fail-closed ;
// - outils de délégation (`ask_*`, `dispatch_dev`) : jamais exposés aux sous-agents
//   non-pilotes (explorer, dev, tester, backlogger, fixer n'en ont aucun) ;
// - rôle inconnu => liste vide (fail-closed).

/// Plafond d'outils natifs du harnais pour un rôle donné.
/// Hardcodé (jamais de config externe) ; `delegate_agent` n'y figure jamais.
/// Rôle inconnu => liste vide (fail-closed).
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
            // Le reviewer peut lancer les oracles lui-même (cargo test/run)
            // avant de rendre son verdict.
            "run_oracle",
            // C64 : read-only, confiné au dépôt (rejette `..`/absolu), base
            // `base_branch` en Phase 5 (Q6) — le reviewer fonde son verdict sur
            // le diff réel.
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

/// Filtre une liste `use_tools` demandée : ne garde que l'intersection avec le
/// plafond du rôle (filtrage systématique, fail-closed sur rôle inconnu).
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
        assert!(agent_card("inconnu").is_none());
        for name in BLACKBOARD_TEMPLATES {
            assert!(blackboard_template(name).is_some_and(|t| !t.is_empty()));
        }
        assert!(blackboard_template("inconnu").is_none());
    }

    #[test]
    fn all_harness_tool_schemas_are_valid_yaml() {
        for name in HARNESS_TOOLS {
            let schema =
                harness_tool_schema(name).unwrap_or_else(|| panic!("outil {name} manquant"));
            assert!(!schema.is_empty());
            let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(schema)
                .unwrap_or_else(|e| panic!("YAML invalide pour {name}: {e}"));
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
        assert!(harness_tool_schema("inconnu").is_none());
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
        // Chaque rôle reçoit exactement son plafond.
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            assert!(!cap.is_empty(), "plafond vide pour {role}");
            let all: Vec<&str> = cap.to_vec();
            assert_eq!(filter_tools_for_role(role, &all), cap);
        }
    }

    #[test]
    fn isp_matrix_exploration_fix() {
        // read_exploration : pilotes uniquement (auditor, planner, lead, fixer — PAS backlogger).
        for role in ["auditor", "planner", "lead", "fixer"] {
            assert!(
                harness_role_tool_cap(role).contains(&"read_exploration"),
                "read_exploration manquant pour {role}"
            );
        }
        assert!(!harness_role_tool_cap("backlogger").contains(&"read_exploration"));
        // read_fix/write_fix : fixer (+ lead en lecture seule).
        assert!(!harness_role_tool_cap("fixer").contains(&"read_fix"));
        assert!(harness_role_tool_cap("fixer").contains(&"write_fix"));
        assert!(harness_role_tool_cap("lead").contains(&"read_fix"));
        assert!(!harness_role_tool_cap("lead").contains(&"write_fix"));
        for role in HARNESS_ROLES {
            if role != "fixer" && role != "lead" {
                assert!(
                    !harness_role_tool_cap(role).contains(&"read_fix"),
                    "read_fix pour {role}"
                );
                assert!(
                    !harness_role_tool_cap(role).contains(&"write_fix"),
                    "write_fix pour {role}"
                );
            }
        }
        // Plafond fixer : aucune délégation ask_* ; request_info exposé.
        let cap = harness_role_tool_cap("fixer");
        assert!(
            cap.contains(&"request_info"),
            "request_info doit être exposé au fixer"
        );
        for t in [
            "ask_explorer",
            "dispatch_backlogger",
            "ask_tester",
            "ask_fixer",
            "dispatch_dev",
        ] {
            assert!(!cap.contains(&t), "délégation {t} exposée au fixer");
        }
        // Isolation des ask_* : auditor → ask_explorer seul ; planner → dispatch_backlogger + ask_explorer ;
        // lead → ask_explorer + ask_fixer + dispatch_dev (jamais dispatch_backlogger/ask_tester).
        let auditor = harness_role_tool_cap("auditor");
        assert!(auditor.contains(&"ask_explorer"));
        for t in ["dispatch_backlogger", "ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(!auditor.contains(&t), "délégation {t} exposée à l'auditor");
        }
        let planner = harness_role_tool_cap("planner");
        assert!(planner.contains(&"dispatch_backlogger") && planner.contains(&"ask_explorer"));
        for t in ["ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(!planner.contains(&t), "délégation {t} exposée au planner");
        }
        let lead = harness_role_tool_cap("lead");
        assert!(
            lead.contains(&"ask_explorer")
                && lead.contains(&"ask_fixer")
                && lead.contains(&"dispatch_dev")
        );
        for t in ["dispatch_backlogger", "ask_tester"] {
            assert!(!lead.contains(&t), "délégation {t} exposée au lead");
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

    /// Matrice ISP exhaustive : pour chaque outil de HARNESS_TOOLS, vérifier
    /// exactement quels rôles y ont accès (et que les interdits sont absents).
    #[test]
    fn isp_matrix_exhaustive_10_roles_x_39_tools() {
        // Accès attendu outil par outil (rôles autorisés), conforme spec §5.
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
            // get_git_diff = reviewer + fixer (read-only, base base_branch en Phase 5).
            ("get_git_diff", &["reviewer", "fixer"]),
            ("web_search", &["explorer"]),
            ("read_activity", &["lead", "reviewer"]),
        ];
        assert_eq!(expected.len(), HARNESS_TOOLS.len());
        for (tool, _) in expected {
            assert!(
                HARNESS_TOOLS.contains(tool),
                "outil {tool} absent de HARNESS_TOOLS"
            );
        }
        // Pour chaque outil × chaque rôle : accès == appartenance à la liste attendue.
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
                    "outil {tool} / rôle {role} : accès inattendu"
                );
            }
        }
        // C75 : read_architecture pour tous les rôles SAUF auditor.
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_architecture");
            assert_eq!(has, role != "auditor", "read_architecture pour {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"write_architecture");
            assert_eq!(has, role == "planner", "write_architecture pour {role}");
        }
        // Cas particuliers spec §5 : backlogger sans read_exploration, specifier aveugle,
        // planner/lead sans read_audit, délégation jamais aux sous-agents non-pilotes.
        assert!(!harness_role_tool_cap("backlogger").contains(&"read_exploration"));
        for tool in ["read_exploration", "read_fix", "write_fix"] {
            assert!(
                !harness_role_tool_cap("specifier").contains(&tool),
                "specifier aveugle violé : {tool}"
            );
        }
        for role in ["planner", "lead"] {
            assert!(
                !harness_role_tool_cap(role).contains(&"read_audit"),
                "read_audit pour {role}"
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
                    "délégation {t} exposée à {role}"
                );
            }
        }
        // Le fixer a ask_explorer seul, aucune autre délégation.
        for t in ["dispatch_backlogger", "ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(
                !harness_role_tool_cap("fixer").contains(&t),
                "délégation {t} exposée au fixer"
            );
        }
        // C57b/C57e2/C81 : read_tasks = specifier + backlogger + lead uniquement (dev/fixer fail-closed).
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_tasks");
            assert_eq!(
                has,
                role == "specifier" || role == "backlogger" || role == "lead",
                "read_tasks pour {role}"
            );
        }
        // C57e2 : dev et fixer n'ont explicitement PAS read_tasks.
        assert!(!harness_role_tool_cap("dev").contains(&"read_tasks"));
        assert!(!harness_role_tool_cap("fixer").contains(&"read_tasks"));
        // C91 : écriture specs.yaml réservée au specifier (fail-closed ailleurs).
        for tool in ["add_spec", "update_spec", "remove_spec"] {
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(has, role == "specifier", "{tool} pour {role}");
            }
        }
        // add_task = backlogger seul ; finish_architecture = planner seul ;
        // finish_backlog = planner seul (réservé au planner, plus au backlogger).
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"add_task");
            assert_eq!(has, role == "backlogger", "add_task pour {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"finish_backlog");
            assert_eq!(has, role == "planner", "finish_backlog pour {role}");
        }
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"finish_architecture");
            assert_eq!(has, role == "planner", "finish_architecture pour {role}");
        }
        // update_task / remove_task = backlogger + lead (le lead valide, pas le dev).
        for tool in ["update_task", "remove_task"] {
            for role in HARNESS_ROLES {
                let has = harness_role_tool_cap(role).contains(&tool);
                assert_eq!(
                    has,
                    role == "backlogger" || role == "lead",
                    "{tool} pour {role}"
                );
            }
        }
        // C58 : read_activity = lead + reviewer uniquement.
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_activity");
            assert_eq!(
                has,
                role == "lead" || role == "reviewer",
                "read_activity pour {role}"
            );
        }
        // Fail-closed sur rôle inconnu.
        assert!(harness_role_tool_cap("rôle-inconnu").is_empty());
    }

    /// C57f — fail-closed : `filter_tools_for_role` ne retourne JAMAIS un outil
    /// hors du plafond déclaré pour le rôle (strictement inclus dans les caps),
    /// même si on demande tous les outils HARNESS_TOOLS + des outils inconnus.
    #[test]
    fn isp_matrix_fail_closed_filter_strictly_within_caps() {
        for role in HARNESS_ROLES {
            let cap = harness_role_tool_cap(role);
            // Demander tous les outils du harnais + un outil inconnu :
            // le résultat doit être exactement le plafond (intersection), donc
            // strictement inclus dans les caps déclarés.
            let mut requested: Vec<&str> = HARNESS_TOOLS.to_vec();
            requested.push("outil_inconnu");
            let kept = filter_tools_for_role(role, &requested);
            for tool in &kept {
                assert!(
                    cap.contains(tool),
                    "fail-closed violé : {tool} retourné pour {role} hors du plafond"
                );
            }
            assert_eq!(
                kept, cap,
                "filter doit retourner exactement le plafond pour {role}"
            );
            // Aucun outil refusé par la matrice ne doit réapparaître via le filtre.
            for tool in HARNESS_TOOLS {
                if !cap.contains(&tool) {
                    assert!(
                        !filter_tools_for_role(role, &[tool]).contains(&tool),
                        "outil refusé {tool} réexposé à {role}"
                    );
                }
            }
        }
        // Rôle inconnu : liste vide même en demandant tout.
        assert!(filter_tools_for_role("rôle-inconnu", &HARNESS_TOOLS).is_empty());
    }
}
