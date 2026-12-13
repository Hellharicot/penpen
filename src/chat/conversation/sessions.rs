use crate::chat::session::Session;
use crate::chat::{AppContext, Conversation, Input, LastMessage, chat_completions};
use crate::client::{Model, ModelType, init_client};
use crate::config::paths;
use crate::render::{MarkdownRender, render_options};
use crate::utils::{edit_file, get_env_name, list_file_names, strip_think_tag};

use anyhow::{Context, Result, bail};
use inquire::Confirm;
use log::warn;

use std::env;
use std::fs::remove_file;
use std::path::{Path, PathBuf};

pub const TEMP_SESSION_NAME: &str = "temp";

pub(in crate::chat) const SUMMARIZE_PROMPT: &str =
    "Summarize the discussion briefly in 200 words or less to use as a prompt for future context.";

pub(in crate::chat) const SUMMARY_PROMPT: &str =
    "This is a summary of the chat history as a recap: ";

fn list_sessions_in(dir: &Path) -> Vec<String> {
    let mut names = list_file_names(dir, ".yaml");
    for folder in list_file_names(dir, "") {
        // Unnamed sessions are only completed after `_/`.
        if folder != "_" && dir.join(&folder).is_dir() {
            let sessions = list_file_names(dir.join(&folder), ".yaml");
            names.extend(sessions.iter().map(|v| format!("{folder}/{v}")));
        }
    }
    names
}

impl Conversation {
    pub fn sessions_dir(&self) -> PathBuf {
        match &self.agent {
            None => match env::var(get_env_name("sessions_dir")) {
                Ok(value) => PathBuf::from(value),
                Err(_) => paths::local_path(paths::SESSIONS_DIR_NAME),
            },
            Some(agent) => paths::local_path(paths::SESSIONS_DIR_NAME).join(agent.name()),
        }
    }

    pub fn session_file(&self, name: &str) -> PathBuf {
        match name.split_once("/") {
            Some((dir, name)) => self.sessions_dir().join(dir).join(format!("{name}.yaml")),
            None => self.sessions_dir().join(format!("{name}.yaml")),
        }
    }

    pub fn use_session(&mut self, session_name: Option<&str>) -> Result<()> {
        if self.session.is_some() {
            self.exit_session()?;
        }
        let mut session;
        match session_name {
            None | Some(TEMP_SESSION_NAME) => {
                let session_file = self.session_file(TEMP_SESSION_NAME);
                if session_file.exists() {
                    remove_file(session_file).with_context(|| {
                        format!("Failed to cleanup previous '{TEMP_SESSION_NAME}' session")
                    })?;
                }
                session = Some(Session::new(self, TEMP_SESSION_NAME));
            }
            Some(name) => {
                let session_path = self.session_file(name);
                if !session_path.exists() {
                    session = Some(Session::new(self, name));
                } else {
                    session = Some(Session::load(self, name, &session_path)?);
                }
            }
        }
        let mut new_session = false;
        if let Some(session) = session.as_mut()
            && session.is_empty()
        {
            new_session = true;
            if let Some(LastMessage {
                input,
                output,
                continuous,
            }) = &self.last_message
                && (*continuous && !output.is_empty())
                && self.agent.is_some() == input.with_agent()
            {
                let ans =
                    Confirm::new("Start a session that incorporates the last question and answer?")
                        .with_default(false)
                        .prompt()?;
                if ans {
                    session.add_message(input, output)?;
                }
            }
        }
        self.session = session;
        self.init_agent_session_variables(new_session)?;
        Ok(())
    }

    /// `:stats`: input/cached tokens, cache hit rate, cost, and rounds, in CHAT and DEV.
    /// Each value carries the delta of the last turn as `(+...)`, when there was one.
    pub fn usage_stats(&self) -> Result<String> {
        use super::usage::{cache_hit_rate, cost_delta, token_delta};
        let delta = self.last_turn_usage.as_ref();
        let with_delta = |value: String, d: u64| match delta {
            Some(_) => format!("{value} ({})", token_delta(d)),
            None => value,
        };
        let mut items: Vec<(&str, String)> = Vec::new();
        if let Some(session) = &self.session {
            let (input, cached, output) = session.usage_tokens();
            let d = delta.map(|v| v.input_tokens).unwrap_or(0);
            items.push(("input_tokens", with_delta(input.to_string(), d)));
            let d = delta.map(|v| v.cached_tokens).unwrap_or(0);
            items.push(("cached_tokens", with_delta(cached.to_string(), d)));
            items.push((
                "cache_hit_rate",
                format!("{:.0}%", cache_hit_rate(input, cached) * 100.0),
            ));
            let d = delta.map(|v| v.output_tokens).unwrap_or(0);
            items.push(("output_tokens", with_delta(output.to_string(), d)));
            if let Some(cost) = session.total_cost() {
                let value = format!("${cost:.4}");
                let value = match delta {
                    Some(v) => format!("{value} ({})", cost_delta(v.cost_usd)),
                    None => value,
                };
                items.push(("cost_usd", value));
            }
            items.push(("rounds", session.user_messages_len().to_string()));
        } else if self.working_mode.is_dev() {
            let u = self.dev.as_ref().map(|v| v.usage()).unwrap_or_default();
            let d = delta.map(|v| v.input_tokens).unwrap_or(0);
            items.push(("input_tokens", with_delta(u.input_tokens.to_string(), d)));
            let d = delta.map(|v| v.cached_tokens).unwrap_or(0);
            items.push(("cached_tokens", with_delta(u.cached_tokens.to_string(), d)));
            items.push((
                "cache_hit_rate",
                format!("{:.0}%", u.cache_hit_rate() * 100.0),
            ));
            let d = delta.map(|v| v.output_tokens).unwrap_or(0);
            items.push(("output_tokens", with_delta(u.output_tokens.to_string(), d)));
            let value = format!("${:.4}", u.cost_usd);
            let value = match delta {
                Some(v) => format!("{value} ({})", cost_delta(v.cost_usd)),
                None => value,
            };
            items.push(("cost_usd", value));
            let rounds = self.dev.as_ref().map(|v| v.rounds()).unwrap_or(0);
            items.push(("rounds", rounds.to_string()));
        } else {
            bail!("No session: start one with `:session`, or switch to DEV mode with `:dev`")
        }
        let output = items
            .iter()
            .map(|(name, value)| format!("{name:<18}{value}\n"))
            .collect::<Vec<String>>()
            .join("");
        Ok(output)
    }

    pub fn session_info(&self) -> Result<String> {
        if let Some(session) = &self.session {
            let render_options = render_options(&self.settings.display.read())?;
            let mut markdown_render = MarkdownRender::init(render_options)?;
            let agent_info: Option<(String, Vec<String>)> = self.agent.as_ref().map(|agent| {
                let functions = agent
                    .functions()
                    .declarations()
                    .iter()
                    .filter_map(|v| if v.agent { Some(v.name.clone()) } else { None })
                    .collect();
                (agent.name().to_string(), functions)
            });
            session.render(&mut markdown_render, &agent_info)
        } else {
            bail!("No session")
        }
    }

    pub fn exit_session(&mut self) -> Result<()> {
        if let Some(mut session) = self.session.take() {
            // DEV sessions are never written to `sessions/`.
            if self.working_mode.is_dev() {
                session.set_save_session(Some(false));
            }
            let sessions_dir = self.sessions_dir();
            session.exit(&sessions_dir, self.working_mode.is_repl())?;
            self.discontinuous_last_message();
            self.tool_registry.write().active_toolkits.clear();
            self.default_session = None;
        }
        Ok(())
    }

    pub fn save_session(&mut self, name: Option<&str>) -> Result<()> {
        if self.working_mode.is_dev() {
            bail!(
                "`:save session` is forbidden in DEV mode (pilot sessions live only in RAM, nothing is written to `sessions/`)."
            );
        }
        let session_name = match &self.session {
            Some(session) => match name {
                Some(v) => v.to_string(),
                None => session
                    .autoname()
                    .unwrap_or_else(|| session.name())
                    .to_string(),
            },
            None => bail!("No session"),
        };
        let session_path = self.session_file(&session_name);
        if let Some(session) = self.session.as_mut() {
            session.save(&session_name, &session_path, self.working_mode.is_repl())?;
        }
        Ok(())
    }

    pub fn edit_session(&mut self) -> Result<()> {
        let name = match &self.session {
            Some(session) => session.name().to_string(),
            None => bail!("No session"),
        };
        let session_path = self.session_file(&name);
        self.save_session(Some(&name))?;
        let editor = self.settings.repl.read().editor()?;
        edit_file(&editor, &session_path).with_context(|| {
            format!(
                "Failed to edit '{}' with '{editor}'",
                session_path.display()
            )
        })?;
        self.session = Some(Session::load(self, &name, &session_path)?);
        self.discontinuous_last_message();
        Ok(())
    }

    pub fn empty_session(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            if let Some(agent) = self.agent.as_ref() {
                session.sync_agent(agent);
            }
            session.clear_messages();
        } else {
            bail!("No session")
        }
        self.discontinuous_last_message();
        self.tool_registry.write().active_toolkits.clear();
        Ok(())
    }

    pub fn set_save_session_this_time(&mut self) -> Result<()> {
        if let Some(session) = self.session.as_mut() {
            session.set_save_session_this_time();
        } else {
            bail!("No session")
        }
        Ok(())
    }

    /// Those in folders are named `folder/session`.
    pub fn list_sessions(&self) -> Vec<String> {
        list_sessions_in(&self.sessions_dir())
    }

    pub fn list_autoname_sessions(&self) -> Vec<String> {
        list_file_names(self.sessions_dir().join("_"), ".yaml")
    }

    pub fn maybe_compress_session(config: AppContext) {
        if config.conversation.read().working_mode.is_dev() {
            return;
        }
        let mut need_compress = false;
        {
            let mut config = config.conversation.write();
            let compress_threshold = config.settings.sessions.read().compress_threshold;
            if let Some(session) = config.session.as_mut()
                && session.need_compress(compress_threshold)
            {
                session.set_compressing(true);
                need_compress = true;
            }
        };
        if !need_compress {
            return;
        }
        let color = if config.settings.display.read().light_theme() {
            anstyle::Color::Ansi(anstyle::AnsiColor::White)
        } else {
            anstyle::Color::Ansi(anstyle::AnsiColor::BrightBlack)
        };
        print!(
            "\n📢 {}Compressing the session.{}\n",
            anstyle::Style::new()
                .fg_color(Some(color))
                .effects(anstyle::Effects::ITALIC)
                .render(),
            anstyle::Reset
        );
        tokio::spawn(async move {
            if let Err(err) = Conversation::compress_session(&config).await {
                warn!("Failed to compress the session: {err}");
            }
            if let Some(session) = config.conversation.write().session.as_mut() {
                session.set_compressing(false);
            }
        });
    }

    pub async fn compress_session(config: &AppContext) -> Result<()> {
        match config.conversation.read().session.as_ref() {
            Some(session) => {
                if !session.has_user_messages() {
                    bail!("No need to compress since there are no messages in the session")
                }
            }
            None => bail!("No session"),
        }

        let prompt = config
            .settings
            .sessions
            .read()
            .summarize_prompt
            .clone()
            .unwrap_or_else(|| SUMMARIZE_PROMPT.into());
        let input = Input::from_str(config, &prompt, None);
        let compress_model = config
            .settings
            .sessions
            .read()
            .compress_model
            .clone();
        let summary = match compress_model.as_deref() {
            Some(model_id) => {
                let model = Model::retrieve_model(
                    &config.settings.providers.read(),
                    model_id,
                    ModelType::Chat,
                )
                .with_context(|| format!("Unable to resolve compress model '{model_id}'"))?;
                let client = init_client(&config.settings.providers, model)?;
                let text = chat_completions(&*client, &input).await?.text;
                strip_think_tag(&text).to_string()
            }
            None => input.fetch_chat_text().await?,
        };
        let summary_prompt = config
            .settings
            .sessions
            .read()
            .summary_prompt
            .clone()
            .unwrap_or_else(|| SUMMARY_PROMPT.into());
        let keep_last = config.settings.sessions.read().compress_keep_last;
        if let Some(session) = config.conversation.write().session.as_mut() {
            session.compress(format!("{summary_prompt}{summary}"), keep_last);
        }
        config.conversation.write().discontinuous_last_message();
        Ok(())
    }

    pub fn is_compressing_session(&self) -> bool {
        self.session
            .as_ref()
            .map(|v| v.compressing())
            .unwrap_or_default()
    }

    pub fn maybe_autoname_session(config: AppContext) {
        if config.conversation.read().working_mode.is_dev() {
            return;
        }
        let mut need_autoname = false;
        if let Some(session) = config.conversation.write().session.as_mut()
            && session.need_autoname()
        {
            session.set_autonaming(true);
            need_autoname = true;
        }
        if !need_autoname {
            return;
        }
        let color = if config.settings.display.read().light_theme() {
            anstyle::Color::Ansi(anstyle::AnsiColor::White)
        } else {
            anstyle::Color::Ansi(anstyle::AnsiColor::BrightBlack)
        };
        print!(
            "\n📢 {}Autonaming the session.{}\n",
            anstyle::Style::new()
                .fg_color(Some(color))
                .effects(anstyle::Effects::ITALIC)
                .render(),
            anstyle::Reset
        );
        tokio::spawn(async move {
            if let Err(err) = Conversation::autoname_session(&config).await {
                warn!("Failed to autonaming the session: {err}");
            }
            if let Some(session) = config.conversation.write().session.as_mut() {
                session.set_autonaming(false);
            }
        });
    }

    pub async fn autoname_session(config: &AppContext) -> Result<()> {
        if config
            .conversation
            .read()
            .session
            .as_ref()
            .and_then(|v| v.chat_history_for_autonaming())
            .is_none()
        {
            bail!("No chat history");
        }
        bail!("Auto-naming is not available: builtin roles have been removed");
    }
}

#[cfg(test)]
mod tests {
    use super::{Conversation, list_sessions_in};
    use crate::chat::role::RoleLike;
    use crate::chat::TokenUsage;
    use crate::chat::session::Session;
    use crate::client::{Message, MessageContent, MessageRole, Model};
    use crate::config::WorkingMode;

    use std::fs;

    fn session_with_usage() -> Conversation {
        let mut config = Conversation::default();
        let mut model = Model::new("openai", "gpt-5");
        model.data_mut().input_price = Some(1.25);
        model.data_mut().output_price = Some(10.0);
        config.chat_model = model.id();
        config.model = model.clone();
        {
            use crate::config::providers::{ModelData, ProviderEntry};
            let mut data = ModelData::new("gpt-5");
            data.input_price = Some(1.25);
            data.output_price = Some(10.0);
            config.settings.providers.write().clients =
                vec![ProviderEntry::new("openai", vec![data])];
        }
        let mut session = Session::new(&config, "temp");
        session.set_model(model);
        session.add_usage(14_714_332, 80_408, 92_106);
        session.messages_mut().push(Message::new(
            MessageRole::User,
            MessageContent::Text("hello".to_string()),
        ));
        config.session = Some(session);
        config
    }

    #[test]
    fn stats_show_the_last_turn_delta_next_to_each_value() {
        let mut config = session_with_usage();
        config.last_turn_usage = Some(TokenUsage {
            input_tokens: 12_000,
            cached_tokens: 8_000,
            output_tokens: 400,
            cost_usd: 0.048,
        });
        let stats = config.usage_stats().unwrap();
        assert!(
            stats.contains("input_tokens      14714332 (+12000)"),
            "{stats}"
        );
        assert!(stats.contains("cached_tokens     80408 (+8000)"), "{stats}");
        assert!(stats.contains("output_tokens     92106 (+400)"), "{stats}");
        assert!(stats.contains("cache_hit_rate    1%"), "{stats}");
        assert!(stats.contains("rounds            1"), "{stats}");
        // The cost line ends with the delta; its exact total depends on the model price.
        let cost_line = stats.lines().find(|l| l.starts_with("cost_usd")).unwrap();
        assert!(cost_line.ends_with("(+0.048)"), "{cost_line}");
    }

    #[test]
    fn stats_omit_the_delta_before_the_first_turn() {
        let config = session_with_usage();
        let stats = config.usage_stats().unwrap();
        assert!(stats.contains("input_tokens      14714332\n"), "{stats}");
        assert!(!stats.contains("(+"), "{stats}");
    }

    #[test]
    fn stats_in_dev_mode_show_the_last_turn_delta() {
        use crate::chat::FakeDevMode;
        let mut config = Conversation::default();
        config.working_mode = WorkingMode::Dev;
        config.dev = Some(Box::new(FakeDevMode {
            usage: TokenUsage {
                input_tokens: 1_000,
                cached_tokens: 500,
                output_tokens: 100,
                cost_usd: 0.5,
            },
            ..Default::default()
        }));
        config.last_turn_usage = Some(TokenUsage {
            input_tokens: 200,
            cached_tokens: 100,
            output_tokens: 20,
            cost_usd: 0.05,
        });
        let stats = config.usage_stats().unwrap();
        assert!(stats.contains("input_tokens      1000 (+200)"), "{stats}");
        assert!(stats.contains("cached_tokens     500 (+100)"), "{stats}");
        assert!(stats.contains("output_tokens     100 (+20)"), "{stats}");
        assert!(stats.contains("cost_usd          $0.5000 (+0.05)"), "{stats}");
        assert!(stats.contains("cache_hit_rate    50%"), "{stats}");
        assert!(stats.contains("rounds            0"), "{stats}");
    }

    #[test]
    fn sessions_in_folders_are_listed() {
        let dir = std::env::temp_dir().join(format!("penpen-sessions-{}", std::process::id()));
        for file in [
            "b.yaml",
            "a.yaml",
            "lead/plan.yaml",
            "_/20260101.yaml",
            "lead/notes.md",
        ] {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        assert_eq!(list_sessions_in(&dir), ["a", "b", "lead/plan"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
