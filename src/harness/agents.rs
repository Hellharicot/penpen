use crate::chat::internal_agent_role;
use crate::config::paths;

use std::fs::read_to_string;
use std::path::Path;

/// Source résolue d'un agent harnais `%role%`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessAgentSource {
    /// Surcharge utilisateur depuis `~/.config/penpen/agents/%role%/` (prioritaire).
    UserOverride,
    /// Assets embarqués dans le binaire (`assets/harness`, décision Q4).
    Embedded,
}

/// Résout un agent harnais `%role%` contre un répertoire d'agents donné :
/// surcharge utilisateur prioritaire, sinon fallback sur les assets embarqués.
/// Retourne `(source, agent_card, messages)` ou `None` si le rôle est inconnu.
pub fn resolve_harness_agent_with(
    agents_dir: &Path,
    name: &str,
) -> Option<(HarnessAgentSource, String, String)> {
    let role = internal_agent_role(name)?;
    let card_path = agents_dir.join(name).join(paths::AGENT_CARD_FILE_NAME);
    if card_path.is_file() {
        let card = read_to_string(&card_path).ok()?;
        let messages_path = agents_dir.join(name).join(paths::MESSAGES_FILE_NAME);
        let messages = read_to_string(&messages_path).unwrap_or_default();
        Some((HarnessAgentSource::UserOverride, card, messages))
    } else {
        let card = super::assets::agent_card(role)?;
        let messages = super::assets::agent_messages(role)?;
        Some((
            HarnessAgentSource::Embedded,
            card.to_string(),
            messages.to_string(),
        ))
    }
}

/// Résout un agent harnais `%role%` : surcharge `~/.config/penpen/agents/%role%/`
/// prioritaire, fallback sur les assets embarqués (étape 11).
pub fn resolve_harness_agent(name: &str) -> Option<(HarnessAgentSource, String, String)> {
    resolve_harness_agent_with(&paths::agents_dir(), name)
}

#[cfg(test)]
mod tests {
    use super::{HarnessAgentSource, resolve_harness_agent_with};
    use crate::config::paths;
    use crate::harness::assets::HARNESS_ROLES;

    #[test]
    fn all_ten_roles_resolve_from_embedded_assets() {
        let empty_dir = std::env::temp_dir().join("penpen-test-no-such-agents-dir");
        for role in HARNESS_ROLES {
            let name = format!("%{role}%");
            let (source, card, messages) =
                resolve_harness_agent_with(&empty_dir, &name).expect("role must resolve");
            assert_eq!(source, HarnessAgentSource::Embedded);
            assert!(card.contains("name:"), "card for {role}");
            assert!(!messages.is_empty(), "messages for {role}");
        }
    }

    #[test]
    fn unknown_role_does_not_resolve() {
        let empty_dir = std::env::temp_dir().join("penpen-test-no-such-agents-dir");
        assert!(resolve_harness_agent_with(&empty_dir, "%nope%").is_none());
        assert!(resolve_harness_agent_with(&empty_dir, "plain").is_none());
    }

    #[test]
    fn user_override_takes_priority_over_embedded() {
        let dir = std::env::temp_dir().join(format!("penpen-test-override-{}", std::process::id()));
        let agent_dir = dir.join("%dev%");
        std::fs::create_dir_all(&agent_dir).unwrap();
        std::fs::write(
            agent_dir.join(paths::AGENT_CARD_FILE_NAME),
            "name: custom-dev\n",
        )
        .unwrap();
        std::fs::write(
            agent_dir.join(paths::MESSAGES_FILE_NAME),
            "custom messages\n",
        )
        .unwrap();

        let (source, card, messages) =
            resolve_harness_agent_with(&dir, "%dev%").expect("override must resolve");
        assert_eq!(source, HarnessAgentSource::UserOverride);
        assert!(card.contains("custom-dev"));
        assert_eq!(messages, "custom messages\n");

        // Sans surcharge, on retombe sur l'embarqué.
        let (source, card, _) =
            resolve_harness_agent_with(&dir, "%tester%").expect("embedded must resolve");
        assert_eq!(source, HarnessAgentSource::Embedded);
        assert!(card.contains("name:"));

        std::fs::remove_dir_all(&dir).ok();
    }
}
