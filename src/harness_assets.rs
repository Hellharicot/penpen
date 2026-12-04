//! Assets embarqués du harnais d'orchestration DEV (décision Q4) :
//! embarqués dans le binaire via `include_str!`, jamais installés dans
//! `~/.config/penpen/`.

/// Rôles des 10 agents du harnais.
// API volontaire pour tests (énumération des rôles embarqués) — le câblage
// REPL passe par `resolve_harness_agent` (étape 41).
#[allow(dead_code)]
pub const HARNESS_ROLES: [&str; 10] = [
    "architect",
    "auditor",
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
#[allow(dead_code)]
pub const BLACKBOARD_TEMPLATES: [&str; 7] = [
    "audit",
    "exploration",
    "fix",
    "plan",
    "review",
    "spec",
    "test_report",
];

macro_rules! harness_asset {
    ($name:ident, $path:literal) => {
        pub const $name: &str = include_str!(concat!("../assets/harness/", $path));
    };
}

// --- Cartes d'agents ---
harness_asset!(AGENT_CARD_ARCHITECT, "agents/architect/agent_card.yaml");
harness_asset!(AGENT_CARD_AUDITOR, "agents/auditor/agent_card.yaml");
harness_asset!(AGENT_CARD_DEV, "agents/dev/agent_card.yaml");
harness_asset!(AGENT_CARD_EXPLORER, "agents/explorer/agent_card.yaml");
harness_asset!(AGENT_CARD_FIXER, "agents/fixer/agent_card.yaml");
harness_asset!(AGENT_CARD_LEAD, "agents/lead/agent_card.yaml");
harness_asset!(AGENT_CARD_PLANNER, "agents/planner/agent_card.yaml");
harness_asset!(AGENT_CARD_REVIEWER, "agents/reviewer/agent_card.yaml");
harness_asset!(AGENT_CARD_SPECIFIER, "agents/specifier/agent_card.yaml");
harness_asset!(AGENT_CARD_TESTER, "agents/tester/agent_card.yaml");

// --- Messages (prompts système) des agents ---
harness_asset!(MESSAGES_ARCHITECT, "agents/architect/messages.md");
harness_asset!(MESSAGES_AUDITOR, "agents/auditor/messages.md");
harness_asset!(MESSAGES_DEV, "agents/dev/messages.md");
harness_asset!(MESSAGES_EXPLORER, "agents/explorer/messages.md");
harness_asset!(MESSAGES_FIXER, "agents/fixer/messages.md");
harness_asset!(MESSAGES_LEAD, "agents/lead/messages.md");
harness_asset!(MESSAGES_PLANNER, "agents/planner/messages.md");
harness_asset!(MESSAGES_REVIEWER, "agents/reviewer/messages.md");
harness_asset!(MESSAGES_SPECIFIER, "agents/specifier/messages.md");
harness_asset!(MESSAGES_TESTER, "agents/tester/messages.md");

// --- Templates blackboard ---
harness_asset!(BLACKBOARD_AUDIT, "blackboard/audit.md");
harness_asset!(BLACKBOARD_EXPLORATION, "blackboard/exploration.md");
harness_asset!(BLACKBOARD_FIX, "blackboard/fix.md");
harness_asset!(BLACKBOARD_PLAN, "blackboard/plan.md");
harness_asset!(BLACKBOARD_REVIEW, "blackboard/review.md");
harness_asset!(BLACKBOARD_SPEC, "blackboard/specs.md");
harness_asset!(BLACKBOARD_TEST_REPORT, "blackboard/test_report.md");

/// Carte d'agent embarquée pour un rôle donné, si reconnu.
pub fn agent_card(role: &str) -> Option<&'static str> {
    match role {
        "architect" => Some(AGENT_CARD_ARCHITECT),
        "auditor" => Some(AGENT_CARD_AUDITOR),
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
        "architect" => Some(MESSAGES_ARCHITECT),
        "auditor" => Some(MESSAGES_AUDITOR),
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
        "audit" => Some(BLACKBOARD_AUDIT),
        "exploration" => Some(BLACKBOARD_EXPLORATION),
        "fix" => Some(BLACKBOARD_FIX),
        "plan" => Some(BLACKBOARD_PLAN),
        "review" => Some(BLACKBOARD_REVIEW),
        "spec" => Some(BLACKBOARD_SPEC),
        "test_report" => Some(BLACKBOARD_TEST_REPORT),
        _ => None,
    }
}

/// Noms des 28 outils natifs du harnais (21 + 6 blackboard étape 51 + `ask_fixer`
/// étape 52). API volontaire pour tests (étape 41).
#[allow(dead_code)]
pub const HARNESS_TOOLS: [&str; 29] = [
    "read_spec",
    "read_audit",
    "read_plan",
    "read_review",
    "read_exploration",
    "read_test_report",
    "read_fix",
    "write_spec",
    "write_audit",
    "write_plan",
    "write_review",
    "write_exploration",
    "write_test_report",
    "write_fix",
    "ask_explorer",
    "ask_architect",
    "ask_tester",
    "ask_fixer",
    "dispatch_dev",
    "finish_audit",
    "finish_plan",
    "finish_execution",
    "finish_review",
    "report_task",
    "escalate_user",
    "request_info",
    "run_oracle",
    "get_git_diff",
    "web_search",
];

// --- Schémas YAML des outils natifs du harnais ---
harness_asset!(TOOL_READ_SPEC, "tools/read_spec.yaml");
harness_asset!(TOOL_READ_AUDIT, "tools/read_audit.yaml");
harness_asset!(TOOL_READ_PLAN, "tools/read_plan.yaml");
harness_asset!(TOOL_READ_REVIEW, "tools/read_review.yaml");
harness_asset!(TOOL_READ_EXPLORATION, "tools/read_exploration.yaml");
harness_asset!(TOOL_READ_TEST_REPORT, "tools/read_test_report.yaml");
harness_asset!(TOOL_READ_FIX, "tools/read_fix.yaml");
harness_asset!(TOOL_WRITE_SPEC, "tools/write_spec.yaml");
harness_asset!(TOOL_WRITE_AUDIT, "tools/write_audit.yaml");
harness_asset!(TOOL_WRITE_PLAN, "tools/write_plan.yaml");
harness_asset!(TOOL_WRITE_REVIEW, "tools/write_review.yaml");
harness_asset!(TOOL_WRITE_EXPLORATION, "tools/write_exploration.yaml");
harness_asset!(TOOL_WRITE_TEST_REPORT, "tools/write_test_report.yaml");
harness_asset!(TOOL_WRITE_FIX, "tools/write_fix.yaml");
harness_asset!(TOOL_ASK_EXPLORER, "tools/ask_explorer.yaml");
harness_asset!(TOOL_ASK_ARCHITECT, "tools/ask_architect.yaml");
harness_asset!(TOOL_ASK_TESTER, "tools/ask_tester.yaml");
harness_asset!(TOOL_ASK_FIXER, "tools/ask_fixer.yaml");
harness_asset!(TOOL_DISPATCH_DEV, "tools/dispatch_dev.yaml");
harness_asset!(TOOL_FINISH_AUDIT, "tools/finish_audit.yaml");
harness_asset!(TOOL_FINISH_PLAN, "tools/finish_plan.yaml");
harness_asset!(TOOL_FINISH_EXECUTION, "tools/finish_execution.yaml");
harness_asset!(TOOL_FINISH_REVIEW, "tools/finish_review.yaml");
harness_asset!(TOOL_REPORT_TASK, "tools/report_task.yaml");
harness_asset!(TOOL_ESCALATE_USER, "tools/escalate_user.yaml");
harness_asset!(TOOL_REQUEST_INFO, "tools/request_info.yaml");
harness_asset!(TOOL_RUN_ORACLE, "tools/run_oracle.yaml");
harness_asset!(TOOL_GET_GIT_DIFF, "tools/get_git_diff.yaml");
harness_asset!(TOOL_WEB_SEARCH, "tools/web_search.yaml");

/// Schéma YAML embarqué d'un outil natif du harnais, si reconnu.
pub fn harness_tool_schema(name: &str) -> Option<&'static str> {
    match name {
        "read_spec" => Some(TOOL_READ_SPEC),
        "read_audit" => Some(TOOL_READ_AUDIT),
        "read_plan" => Some(TOOL_READ_PLAN),
        "read_review" => Some(TOOL_READ_REVIEW),
        "read_exploration" => Some(TOOL_READ_EXPLORATION),
        "read_test_report" => Some(TOOL_READ_TEST_REPORT),
        "read_fix" => Some(TOOL_READ_FIX),
        "write_spec" => Some(TOOL_WRITE_SPEC),
        "write_audit" => Some(TOOL_WRITE_AUDIT),
        "write_plan" => Some(TOOL_WRITE_PLAN),
        "write_review" => Some(TOOL_WRITE_REVIEW),
        "write_exploration" => Some(TOOL_WRITE_EXPLORATION),
        "write_test_report" => Some(TOOL_WRITE_TEST_REPORT),
        "write_fix" => Some(TOOL_WRITE_FIX),
        "ask_explorer" => Some(TOOL_ASK_EXPLORER),
        "ask_architect" => Some(TOOL_ASK_ARCHITECT),
        "ask_tester" => Some(TOOL_ASK_TESTER),
        "ask_fixer" => Some(TOOL_ASK_FIXER),
        "dispatch_dev" => Some(TOOL_DISPATCH_DEV),
        "finish_audit" => Some(TOOL_FINISH_AUDIT),
        "finish_plan" => Some(TOOL_FINISH_PLAN),
        "finish_execution" => Some(TOOL_FINISH_EXECUTION),
        "finish_review" => Some(TOOL_FINISH_REVIEW),
        "report_task" => Some(TOOL_REPORT_TASK),
        "escalate_user" => Some(TOOL_ESCALATE_USER),
        "request_info" => Some(TOOL_REQUEST_INFO),
        "run_oracle" => Some(TOOL_RUN_ORACLE),
        "get_git_diff" => Some(TOOL_GET_GIT_DIFF),
        "web_search" => Some(TOOL_WEB_SEARCH),
        _ => None,
    }
}

// --- Matrice ISP : plafond d'outils natifs du harnais par rôle (spec §5) ---
//
// Tableau rôle → outils natifs du harnais (29 outils de `HARNESS_TOOLS`, spec §5) :
//
// | Rôle       | Outils natifs autorisés                                                            |
// |------------|------------------------------------------------------------------------------------|
// | specifier  | read_spec, write_spec, read_audit, read_review, request_info, escalate_user       |
// | auditor    | read_spec, read_audit, write_audit, read_exploration, ask_explorer, finish_audit, run_oracle |
// | explorer   | request_info, escalate_user, run_oracle, web_search                                |
// | planner    | read_spec, read_plan, read_review, read_exploration, ask_architect, ask_explorer, finish_plan |
// | architect  | read_plan, write_plan, request_info                                                |
// | lead       | read_spec, read_plan, read_exploration, read_fix, dispatch_dev, ask_explorer, ask_fixer, escalate_user, finish_execution |
// | dev        | run_oracle, report_task                                                            |
// | fixer      | read_spec, read_audit, read_plan, read_exploration, write_fix, request_info        |
// | reviewer   | read_spec, read_audit, read_plan, read_review, write_review, read_test_report, ask_tester, finish_review |
// | tester     | request_info, escalate_user                                                        |
//
// Règles ISP (spec §5) :
// - `read_exploration` : pilotes uniquement (auditor, planner, lead, fixer — PAS architect) ;
// - `read_test_report` : reviewer seul ;
// - `read_fix`/`write_fix` : fixer (écriture) + lead (lecture seule) ;
// - `write_plan` : architect seul (le planner pilote et délègue l'écriture via `ask_architect`) ;
// - outils de délégation (`ask_*`, `dispatch_dev`) : jamais exposés aux sous-agents
//   non-pilotes (explorer, dev, tester n'en ont aucun) ;
// - rôle inconnu => liste vide (fail-closed).

/// Plafond d'outils natifs du harnais pour un rôle donné.
/// Hardcodé (jamais de config externe) ; `delegate_agent` n'y figure jamais.
/// Rôle inconnu => liste vide (fail-closed).
pub fn harness_role_tool_cap(role: &str) -> &'static [&'static str] {
    match role {
        "specifier" => &[
            "read_spec",
            "write_spec",
            "read_audit",
            "read_review",
            "request_info",
            "escalate_user",
        ],
        "auditor" => &[
            "read_spec",
            "read_audit",
            "write_audit",
            "read_exploration",
            "ask_explorer",
            "finish_audit",
            "run_oracle",
        ],
        "explorer" => &["request_info", "escalate_user", "run_oracle", "web_search"],
        "planner" => &[
            "read_spec",
            "read_plan",
            "read_review",
            "read_exploration",
            "ask_architect",
            "ask_explorer",
            "finish_plan",
        ],
        "architect" => &["read_plan", "write_plan", "request_info"],
        "lead" => &[
            "read_spec",
            "read_plan",
            "read_exploration",
            "read_fix",
            "dispatch_dev",
            "ask_explorer",
            "ask_fixer",
            "escalate_user",
            "finish_execution",
        ],
        "dev" => &["run_oracle", "report_task"],
        "fixer" => &[
            "read_spec",
            "read_audit",
            "read_plan",
            "read_exploration",
            "write_fix",
            "request_info",
        ],
        "reviewer" => &[
            "read_spec",
            "read_audit",
            "read_plan",
            "read_review",
            "write_review",
            "read_test_report",
            "ask_tester",
            "finish_review",
        ],
        "tester" => &["request_info", "escalate_user"],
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
    use super::*;

    #[test]
    fn all_agent_cards_non_empty() {
        for card in [
            AGENT_CARD_ARCHITECT,
            AGENT_CARD_AUDITOR,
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
            MESSAGES_ARCHITECT,
            MESSAGES_AUDITOR,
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
            BLACKBOARD_AUDIT,
            BLACKBOARD_EXPLORATION,
            BLACKBOARD_FIX,
            BLACKBOARD_PLAN,
            BLACKBOARD_REVIEW,
            BLACKBOARD_SPEC,
            BLACKBOARD_TEST_REPORT,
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
            let schema = harness_tool_schema(name).unwrap_or_else(|| panic!("outil {name} manquant"));
            assert!(!schema.is_empty());
            let value: serde_yaml::Value = serde_yaml::from_str(schema)
                .unwrap_or_else(|e| panic!("YAML invalide pour {name}: {e}"));
            assert_eq!(value["name"].as_str(), Some(name));
            assert!(value["description"].as_str().is_some_and(|d| !d.is_empty()));
            assert_eq!(value["parameters"]["type"].as_str(), Some("object"));
            assert!(value["parameters"]["properties"].is_mapping());
            assert!(value["parameters"]["required"].is_sequence());
        }
    }

    #[test]
    fn harness_tools_accessor_covers_all_29_tools() {
        assert_eq!(HARNESS_TOOLS.len(), 29);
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
                "write_spec",
                "read_audit",
                "read_review",
                "request_info",
                "escalate_user"
            ]
        );
        assert_eq!(
            harness_role_tool_cap("auditor"),
            &[
                "read_spec",
                "read_audit",
                "write_audit",
                "read_exploration",
                "ask_explorer",
                "finish_audit",
                "run_oracle"
            ]
        );
        assert_eq!(
            harness_role_tool_cap("lead"),
            &[
                "read_spec",
                "read_plan",
                "read_exploration",
                "read_fix",
                "dispatch_dev",
                "ask_explorer",
                "ask_fixer",
                "escalate_user",
                "finish_execution"
            ]
        );
        assert_eq!(
            harness_role_tool_cap("fixer"),
            &[
                "read_spec",
                "read_audit",
                "read_plan",
                "read_exploration",
                "write_fix",
                "request_info"
            ]
        );
        assert_eq!(
            harness_role_tool_cap("dev"),
            &["run_oracle", "report_task"]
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
    fn isp_matrix_exploration_test_report_fix() {
        // read_exploration : pilotes uniquement (auditor, planner, lead, fixer — PAS architect).
        for role in ["auditor", "planner", "lead", "fixer"] {
            assert!(
                harness_role_tool_cap(role).contains(&"read_exploration"),
                "read_exploration manquant pour {role}"
            );
        }
        assert!(!harness_role_tool_cap("architect").contains(&"read_exploration"));
        // read_test_report : reviewer seul.
        for role in HARNESS_ROLES {
            let has = harness_role_tool_cap(role).contains(&"read_test_report");
            assert_eq!(has, role == "reviewer", "read_test_report pour {role}");
        }
        // read_fix/write_fix : fixer (+ lead en lecture seule).
        assert!(harness_role_tool_cap("fixer").contains(&"read_fix") == false);
        assert!(harness_role_tool_cap("fixer").contains(&"write_fix"));
        assert!(harness_role_tool_cap("lead").contains(&"read_fix"));
        assert!(!harness_role_tool_cap("lead").contains(&"write_fix"));
        for role in HARNESS_ROLES {
            if role != "fixer" && role != "lead" {
                assert!(!harness_role_tool_cap(role).contains(&"read_fix"), "read_fix pour {role}");
                assert!(!harness_role_tool_cap(role).contains(&"write_fix"), "write_fix pour {role}");
            }
        }
        // Plafond fixer : jamais read_test_report, jamais délégation.
        let cap = harness_role_tool_cap("fixer");
        assert!(!cap.contains(&"read_test_report"));
        for t in ["ask_explorer", "ask_architect", "ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(!cap.contains(&t), "délégation {t} exposée au fixer");
        }
        // Isolation des ask_* : auditor → ask_explorer seul ; planner → ask_architect + ask_explorer ;
        // lead → ask_explorer + ask_fixer + dispatch_dev (jamais ask_architect/ask_tester).
        let auditor = harness_role_tool_cap("auditor");
        assert!(auditor.contains(&"ask_explorer"));
        for t in ["ask_architect", "ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(!auditor.contains(&t), "délégation {t} exposée à l'auditor");
        }
        let planner = harness_role_tool_cap("planner");
        assert!(planner.contains(&"ask_architect") && planner.contains(&"ask_explorer"));
        for t in ["ask_tester", "ask_fixer", "dispatch_dev"] {
            assert!(!planner.contains(&t), "délégation {t} exposée au planner");
        }
        let lead = harness_role_tool_cap("lead");
        assert!(lead.contains(&"ask_explorer") && lead.contains(&"ask_fixer") && lead.contains(&"dispatch_dev"));
        for t in ["ask_architect", "ask_tester"] {
            assert!(!lead.contains(&t), "délégation {t} exposée au lead");
        }
    }

    #[test]
    fn filter_tools_drops_out_of_cap_tools() {
        let kept = filter_tools_for_role("dev", &["run_oracle", "write_spec", "fs_write", "report_task"]);
        assert_eq!(kept, vec!["run_oracle", "report_task"]);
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
    fn isp_matrix_exhaustive_10_roles_x_29_tools() {
        // Accès attendu outil par outil (rôles autorisés), conforme spec §5.
        let expected: &[(&str, &[&str])] = &[
            ("read_spec", &["specifier", "auditor", "planner", "lead", "fixer", "reviewer"]),
            ("read_audit", &["specifier", "auditor", "fixer", "reviewer"]),
            ("read_plan", &["planner", "architect", "lead", "fixer", "reviewer"]),
            ("read_review", &["specifier", "planner", "reviewer"]),
            ("read_exploration", &["auditor", "planner", "lead", "fixer"]),
            ("read_test_report", &["reviewer"]),
            ("read_fix", &["lead"]),
            ("write_spec", &["specifier"]),
            ("write_audit", &["auditor"]),
            ("write_plan", &["architect"]),
            ("write_review", &["reviewer"]),
            ("write_exploration", &[]),
            ("write_test_report", &[]),
            ("write_fix", &["fixer"]),
            ("ask_explorer", &["auditor", "planner", "lead"]),
            ("ask_architect", &["planner"]),
            ("ask_tester", &["reviewer"]),
            ("ask_fixer", &["lead"]),
            ("dispatch_dev", &["lead"]),
            ("finish_audit", &["auditor"]),
            ("finish_plan", &["planner"]),
            ("finish_execution", &["lead"]),
            ("finish_review", &["reviewer"]),
            ("report_task", &["dev"]),
            ("escalate_user", &["specifier", "explorer", "lead", "tester"]),
            ("request_info", &["specifier", "explorer", "architect", "fixer", "tester"]),
            ("run_oracle", &["dev", "auditor", "explorer"]),
            ("get_git_diff", &[]),
            ("web_search", &["explorer"]),
        ];
        assert_eq!(expected.len(), HARNESS_TOOLS.len());
        for (tool, _) in expected {
            assert!(HARNESS_TOOLS.contains(tool), "outil {tool} absent de HARNESS_TOOLS");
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
        // Cas particuliers spec §5 : architect sans read_exploration, specifier aveugle,
        // planner/lead sans read_audit, délégation jamais aux sous-agents non-pilotes.
        assert!(!harness_role_tool_cap("architect").contains(&"read_exploration"));
        for tool in ["read_exploration", "read_test_report", "read_fix", "write_fix"] {
            assert!(!harness_role_tool_cap("specifier").contains(&tool), "specifier aveugle violé : {tool}");
        }
        for role in ["planner", "lead"] {
            assert!(!harness_role_tool_cap(role).contains(&"read_audit"), "read_audit pour {role}");
        }
        for role in ["explorer", "dev", "tester", "specifier", "architect", "fixer"] {
            for t in ["ask_explorer", "ask_architect", "ask_tester", "ask_fixer", "dispatch_dev"] {
                assert!(!harness_role_tool_cap(role).contains(&t), "délégation {t} exposée à {role}");
            }
        }
        // Fail-closed sur rôle inconnu.
        assert!(harness_role_tool_cap("rôle-inconnu").is_empty());
    }
}
