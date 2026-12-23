//! Agents: a model with a system prompt and, if it has them, its own settings, tools and agents
//! to call.
use super::reply::ask;
use super::types::{Flow, Invocation, show_data_window};
use crate::chat::{AppContext, Input, Kind};
use crate::domain::commands::menu::{Choice, choose};
use crate::domain::conversation::agents::is_internal_agent_name;
use crate::domain::ui_port::say;

use anyhow::{Result, bail};
use futures_util::future::LocalBoxFuture;

/// `:agent <name>` switches to the agent, creating it if needed. `:agent <name> <text>` sends
/// the text to the agent, without switching. `:agent` alone shows them.
pub fn agent(call: Invocation) -> LocalBoxFuture<'static, Result<Flow>> {
    Box::pin(async move {
        let chosen = match call.args() {
            Some(_) => None,
            None => choose_agent(&call)?,
        };
        if let Some(args) = call.args().or(chosen.as_deref()) {
            use_agent(&call, args).await?;
        }
        Ok(Flow::Continue)
    })
}

/// For `:agent <name> ...` and `:@<name> ...`.
pub async fn use_agent(call: &Invocation, args: &str) -> Result<()> {
    let config = &call.config;
    let (name, text) = match args.split_once(['\n', ' ']) {
        Some((name, text)) => (name.trim(), Some(text)),
        None => (args.trim(), None),
    };
    check_name(name)?;
    match text {
        Some(text) => {
            let agent = config.conversation.read().retrieve_agent(name)?;
            let input = Input::from_str(config, text, Some(agent));
            ask(config, call.abort_signal.clone(), input).await
        }
        None => switch(config, name),
    }
}

fn switch(config: &AppContext, name: &str) -> Result<()> {
    let agent_store = config.conversation.read().agent_store.clone();
    if !agent_store.has_agent(name) {
        config.conversation.write().new_agent(name)?;
    }
    config.conversation.write().use_agent(name)?;
    say!(Done, "Agent: {name}.");
    Ok(())
}

fn check_name(name: &str) -> Result<()> {
    if is_internal_agent_name(name) {
        bail!("`{name}` belongs to CODE mode: its agents only run there");
    }
    Ok(())
}

fn choose_agent(call: &Invocation) -> Result<Option<String>> {
    let (agent_store, current) = {
        let conv = call.config.conversation.read();
        (
            conv.agent_store.clone(),
            conv.agent_name().map(String::from),
        )
    };
    let names = agent_store.list_agents();
    let choices = names.iter().map(|v| {
        Choice::new(
            v,
            &agent_store.agent_description(v),
            current.as_deref() == Some(v),
        )
    });
    choose("Agent:", choices.collect())
}

pub fn show(call: &Invocation) -> Result<Flow> {
    let conv = call.config.conversation.read();
    let title = conv
        .agent_name()
        .map(|n| format!("Agent: {n}"))
        .unwrap_or_else(|| "Agent".to_string());
    let info = conv.agent_info()?;
    drop(conv);
    Ok(show_data_window(&title, &info))
}

pub fn edit(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().edit_agent()?;
    Ok(Flow::Continue)
}

pub fn save(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().save_agent(call.args())?;
    Ok(Flow::Continue)
}

pub fn leave(call: &Invocation) -> Result<Flow> {
    call.config.conversation.write().exit_agent()?;
    say!(Done, "Left agent.");
    Ok(Flow::Continue)
}

pub fn delete(call: &Invocation) -> Result<Flow> {
    crate::chat::delete_item(&call.config, Kind::Agent, call.args())?;
    Ok(Flow::Continue)
}

#[cfg(test)]
mod tests {
    use super::switch;
    use crate::chat::AppContext;
    use crate::domain::conversation::agents::AgentStore;

    use anyhow::Result;

    use std::path::PathBuf;
    use std::sync::Arc;

    #[derive(Debug)]
    struct ReentrantAgentStore {
        conversation: crate::domain::config::settings::Shared<crate::chat::Conversation>,
        check_unlocked: std::sync::atomic::AtomicBool,
    }

    impl AgentStore for ReentrantAgentStore {
        fn list_agents(&self) -> Vec<String> {
            if self
                .check_unlocked
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                let _guard = self
                    .conversation
                    .try_write()
                    .expect("conversation lock must not be held during AgentStore call");
            }
            vec!["custom".into()]
        }

        fn list_user_agents(&self) -> Vec<String> {
            Vec::new()
        }

        fn agent_text(&self, name: &str) -> Option<String> {
            if self
                .check_unlocked
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                let _guard = self
                    .conversation
                    .try_write()
                    .expect("conversation lock must not be held during AgentStore call");
            }
            (name == "custom").then(|| "---\ndescription: Custom desc\n---\nCustom prompt.".into())
        }

        fn agent_file(&self, name: &str) -> PathBuf {
            PathBuf::from(format!("{name}.md"))
        }

        fn seed_user_agent_if_built_in(&self, name: &str) -> Result<PathBuf> {
            Ok(self.agent_file(name))
        }
    }

    #[test]
    fn switch_and_menu_use_injected_store_without_holding_lock() {
        let context = AppContext::default();
        let store = Arc::new(ReentrantAgentStore {
            conversation: context.conversation.clone(),
            check_unlocked: std::sync::atomic::AtomicBool::new(true),
        });
        context.conversation.write().agent_store = store.clone();

        let call = super::Invocation {
            config: context.clone(),
            abort_signal: crate::base::create_abort_signal(),
            name: ":agent".to_string(),
            args: None,
        };
        let mut chosen = None;
        crate::domain::ui_port::recorder::record(&["custom"], || {
            chosen = super::choose_agent(&call).unwrap();
        });
        assert_eq!(chosen.as_deref(), Some("custom"));

        // `Conversation::use_agent(&mut self)` holds `&mut Conversation` when called from `switch`.
        store
            .check_unlocked
            .store(false, std::sync::atomic::Ordering::Relaxed);
        switch(&context, "custom").unwrap();
        assert_eq!(context.conversation.read().agent_name(), Some("custom"));
    }
}
