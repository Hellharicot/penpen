use crate::chat::internal_agent_role;
use crate::config::paths;

use std::fs::read_to_string;
use std::path::Path;

/// Resolved source of a harness agent `%role%`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessAgentSource {
    /// User override from `~/.config/penpen/agents/%role%/` (takes priority).
    UserOverride,
    /// Assets embedded in the binary (`assets/harness`).
    Embedded,
}

/// Resolves a harness agent `%role%` against a given agents directory: the user
/// override takes priority, otherwise the embedded assets are used.
/// Returns `(source, agent_card, messages)`, or `None` if the role is unknown.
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

/// Resolves a harness agent `%role%`: the `~/.config/penpen/agents/%role%/`
/// override takes priority, with the embedded assets as fallback.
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

        // Without an override, the embedded assets are used.
        let (source, card, _) =
            resolve_harness_agent_with(&dir, "%tester%").expect("embedded must resolve");
        assert_eq!(source, HarnessAgentSource::Embedded);
        assert!(card.contains("name:"));

        std::fs::remove_dir_all(&dir).ok();
    }
}
