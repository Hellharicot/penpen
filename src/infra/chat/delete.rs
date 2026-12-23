//! Deleting the sessions and agents of the user.
use crate::domain::ui_port::{self as ui, say, show};
use crate::infra::chat::{AppContext, Kind};

use anyhow::{Result, bail};

/// Deletes `name`, or those the user chooses, once they have agreed.
pub fn delete_item(config: &AppContext, kind: Kind, name: Option<&str>) -> Result<()> {
    let names = config.conversation.read().names_of(kind);
    let chosen = match name {
        Some(name) if names.iter().any(|v| v == name) => vec![name.to_string()],
        Some(name) => bail!("Unknown {} '{name}'", kind.name()),
        None if names.is_empty() => bail!("No {} to delete", kind.name()),
        None => {
            let title = format!("Which {} to delete?", kind.name());
            let chosen = ui::choose_many(&title, &names).unwrap_or_default();
            chosen.into_iter().map(|i| names[i].clone()).collect()
        }
    };
    if chosen.is_empty() {
        return Ok(());
    }
    let current = config.conversation.read().current_name_of(kind);
    if let Some(current) = current.filter(|v| chosen.contains(v)) {
        match kind {
            Kind::Session => {
                bail!("'{current}' is in use: start a new session first, with `:new`")
            }
            Kind::Agent => bail!("'{current}' is in use: leave it first, with `:agent leave`"),
        }
    }
    let paths: Vec<_> = {
        let conversation = config.conversation.read();
        chosen
            .iter()
            .map(|v| conversation.path_of(kind, v))
            .collect()
    };
    for path in &paths {
        show!("  {}", path.display());
    }
    if ui::confirm("Delete these files?", false) != Some(true) {
        show!("Nothing was deleted.");
        return Ok(());
    }
    let system_env = config.conversation.read().system_env.clone();
    for path in &paths {
        system_env.remove_file(path)?;
    }
    say!(Done, "Deleted {}.", chosen.join(", "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::delete_item;
    use crate::domain::conversation::role::Role;
    use crate::infra::chat::{AppContext, Kind};
    use crate::infra::storage::paths;

    #[test]
    fn what_is_unknown_or_in_use_is_not_deleted() {
        std::fs::create_dir_all(paths::agents_dir()).unwrap();
        std::fs::write(paths::agent_file("in-use"), "prompt").unwrap();
        let conv = crate::infra::chat::Conversation::default().with_agent_store(
            std::sync::Arc::new(crate::infra::storage::agents::InfraAgentStore),
        );
        let config = AppContext::new(conv);
        config
            .conversation
            .write()
            .use_agent_obj(Role::parse("in-use", "prompt"))
            .unwrap();
        let delete = |name: &str| {
            let deleted = delete_item(&config, Kind::Agent, Some(name));
            deleted.unwrap_err().to_string()
        };
        assert_eq!(delete("nope"), "Unknown agent 'nope'");
        // A built-in one has no file to delete.
        assert_eq!(delete("coder"), "Unknown agent 'coder'");
        assert!(delete("in-use").contains("`:agent leave`"));
        assert!(paths::agent_file("in-use").exists());
        std::fs::remove_file(paths::agent_file("in-use")).unwrap();
    }

    #[test]
    fn confirmed_delete_removes_file_and_missing_file_reports_path() {
        let dir = std::env::temp_dir().join(format!("penpen-delete-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("gone.md");
        std::fs::write(&target, "prompt").unwrap();

        #[derive(Debug)]
        struct TempAgentStore(std::path::PathBuf);
        impl crate::domain::conversation::agents::AgentStore for TempAgentStore {
            fn list_agents(&self) -> Vec<String> {
                vec!["gone".into()]
            }
            fn list_user_agents(&self) -> Vec<String> {
                vec!["gone".into()]
            }
            fn agent_text(&self, _name: &str) -> Option<String> {
                None
            }
            fn agent_file(&self, name: &str) -> std::path::PathBuf {
                self.0.join(format!("{name}.md"))
            }
            fn seed_user_agent_if_built_in(
                &self,
                name: &str,
            ) -> anyhow::Result<std::path::PathBuf> {
                Ok(self.agent_file(name))
            }
        }

        let mut conv = crate::infra::chat::Conversation::default()
            .with_agent_store(std::sync::Arc::new(TempAgentStore(dir.clone())));
        conv.system_env = std::sync::Arc::new(crate::infra::sys::InfraSystemEnv);
        let config = AppContext::new(conv);

        crate::domain::ui_port::recorder::record(&["yes"], || {
            delete_item(&config, Kind::Agent, Some("gone")).unwrap();
        });
        assert!(!target.exists());

        let env = crate::infra::sys::InfraSystemEnv;
        let err = crate::domain::conversation::system_prompt::SystemEnv::remove_file(&env, &target)
            .unwrap_err();
        assert!(format!("{err:#}").contains(&target.display().to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
