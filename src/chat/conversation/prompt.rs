use super::usage::cache_hit_rate;
use crate::chat::{Conversation, RoleLike};
use crate::client::{Model, ModelType};
use crate::utils::{current_branch, render_prompt};

use std::collections::HashMap;

pub(in crate::chat) const LEFT_PROMPT: &str = "{?mode.code [CODE{?code_pilot /{code_pilot}}] }{color.green}{?session {?agent {agent}>}{session}{?role /}}{!session {?agent {agent}>}}{role}{?rag @{rag}}{color.cyan}{?session )}{!session >}{color.reset} ";

pub(in crate::chat) const RIGHT_PROMPT: &str = "{color.purple}{?mode.chat {?session {?consume_tokens {consume_tokens}({cache_hit_rate} cached, {consume_percent}%)}{!consume_tokens {consume_tokens}}}}{?mode.code {consume_tokens} tok ({cache_hit_rate} cached) ${consume_cost}}{color.reset}";

impl Conversation {
    pub fn render_prompt_left(&self) -> String {
        let variables = self.generate_prompt_context();
        let repl = self.settings.repl.read();
        render_prompt(
            repl.left_prompt.as_deref().unwrap_or(LEFT_PROMPT),
            &variables,
        )
    }

    pub fn render_prompt_right(&self) -> String {
        let variables = self.generate_prompt_context();
        let repl = self.settings.repl.read();
        render_prompt(
            repl.right_prompt.as_deref().unwrap_or(RIGHT_PROMPT),
            &variables,
        )
    }

    pub(in crate::chat) fn generate_prompt_context(&self) -> HashMap<&str, String> {
        let mut output = HashMap::new();
        if self.working_mode.is_dev() {
            output.insert("mode.code", "true".to_string());
            if let Some(dev) = &self.dev {
                output.extend(dev.prompt_variables());
            }
            // Same variables as in chat: the prompt template works in both modes.
            let u = self.dev.as_ref().map(|v| v.usage()).unwrap_or_default();
            output.insert("cached_tokens", u.cached_tokens.to_string());
            output.insert(
                "cache_hit_rate",
                format!("{:.0}%", u.cache_hit_rate() * 100.0),
            );
            output.insert("round", self.dev.as_ref().map(|v| v.rounds()).unwrap_or(0).to_string());
            if self.session.is_none() {
                output.insert(
                    "consume_tokens",
                    (u.input_tokens + u.output_tokens).to_string(),
                );
                output.insert("consume_percent", "0".to_string());
                output.insert("consume_cost", format!("{:.4}", u.cost_usd));
            }
            output.insert("code_branch", current_branch().unwrap_or_default());
        } else {
            output.insert("mode.chat", "true".to_string());
        }
        let role = self.extract_role();
        // The model the harness runs, never that of a CHAT session left active.
        let prompt_model = if self.working_mode.is_dev() {
            match self.dev.as_ref().and_then(|v| v.model_id()) {
                Some(model_id) => Model::retrieve_model(
                    &self.settings.providers.read(),
                    model_id,
                    ModelType::Chat,
                )
                .unwrap_or_else(|_| self.base_model()),
                None => self.base_model(),
            }
        } else {
            role.model().clone()
        };
        output.insert("model", prompt_model.id());
        output.insert(
            "reasoning",
            crate::utils::reasoning_level(prompt_model.reasoning()),
        );
        output.insert("client_name", role.model().client_name().to_string());
        output.insert("model_name", role.model().name().to_string());
        output.insert(
            "max_input_tokens",
            role.model()
                .max_input_tokens()
                .unwrap_or_default()
                .to_string(),
        );
        if let Some(temperature) = role.temperature()
            && temperature != 0.0
        {
            output.insert("temperature", temperature.to_string());
        }
        if let Some(top_p) = role.top_p()
            && top_p != 0.0
        {
            output.insert("top_p", top_p.to_string());
        }
        if self.settings.run.read().dry_run {
            output.insert("dry_run", "true".to_string());
        }
        if self.settings.run.read().stream {
            output.insert("stream", "true".to_string());
        }
        if self.settings.sessions.read().save {
            output.insert("save", "true".to_string());
        }
        if let Some(wrap) = &self.settings.display.read().wrap
            && wrap != "no"
        {
            output.insert("wrap", wrap.clone());
        }
        if !role.is_derived() {
            output.insert("role", role.name().to_string());
        }
        if let Some(session) = &self.session {
            output.insert("session", session.name().to_string());
            if let Some(autoname) = session.autoname() {
                output.insert("session_autoname", autoname.to_string());
            }
            output.insert("dirty", session.dirty().to_string());
            let (billed_in, billed_cached, billed_out) = session.usage_tokens();
            // Billed totals, same as `:stats`: no context estimation here.
            output.insert("consume_tokens", (billed_in + billed_out).to_string());
            let max_input_tokens = session.model().max_input_tokens().unwrap_or_default();
            let percent = if max_input_tokens == 0 {
                0.0
            } else {
                let percent = billed_in as f64 / max_input_tokens as f64 * 100.0;
                (percent * 100.0).round() / 100.0
            };
            output.insert("consume_percent", percent.to_string());
            output.insert("user_messages_len", session.user_messages_len().to_string());
            if let Some(cost) = session.total_cost() {
                output.insert("consume_cost", format!("{cost:.4}"));
            }
            output.insert("billed_input_tokens", billed_in.to_string());
            output.insert("billed_cached_tokens", billed_cached.to_string());
            output.insert("billed_output_tokens", billed_out.to_string());
            output.insert("cached_tokens", billed_cached.to_string());
            output.insert(
                "cache_hit_rate",
                format!("{:.0}%", cache_hit_rate(billed_in, billed_cached) * 100.0),
            );
            output.insert("round", session.user_messages_len().to_string());
            let thinking = session
                .messages()
                .iter()
                .rev()
                .find(|m| m.role.is_assistant())
                .and_then(|m| match &m.content {
                    crate::client::MessageContent::Text(text) => {
                        crate::utils::extract_think_tag(text)
                    }
                    _ => None,
                })
                .unwrap_or_default();
            output.insert("thinking", thinking);
        } else if let Some(last_message) = &self.last_message {
            // Without a session, the last reply is the only place to find it.
            let thinking =
                crate::utils::extract_think_tag(&last_message.output).unwrap_or_default();
            output.insert("thinking", thinking);
        } else {
            output.insert("thinking", String::new());
        }
        if let Some(rag) = &self.rag {
            output.insert("rag", rag.name().to_string());
        }
        if let Some(agent) = &self.agent {
            output.insert("agent", agent.name().to_string());
        }

        if self.settings.display.read().highlight {
            output.insert("color.reset", "\u{1b}[0m".to_string());
            output.insert("color.black", "\u{1b}[38;2;26;27;38m".to_string());
            output.insert("color.dark_gray", "\u{1b}[90m".to_string());
            output.insert("color.red", "\u{1b}[31m".to_string());
            output.insert("color.light_red", "\u{1b}[91m".to_string());
            output.insert("color.green", "\u{1b}[32m".to_string());
            output.insert("color.light_green", "\u{1b}[92m".to_string());
            output.insert("color.yellow", "\u{1b}[33m".to_string());
            output.insert("color.light_yellow", "\u{1b}[93m".to_string());
            output.insert("color.blue", "\u{1b}[34m".to_string());
            output.insert("color.light_blue", "\u{1b}[94m".to_string());
            output.insert("color.purple", "\u{1b}[35m".to_string());
            output.insert("color.light_purple", "\u{1b}[95m".to_string());
            output.insert("color.magenta", "\u{1b}[35m".to_string());
            output.insert("color.light_magenta", "\u{1b}[95m".to_string());
            output.insert("color.cyan", "\u{1b}[36m".to_string());
            output.insert("color.light_cyan", "\u{1b}[96m".to_string());
            output.insert("color.white", "\u{1b}[37m".to_string());
            output.insert("color.light_gray", "\u{1b}[97m".to_string());
            output.insert("background-color.reset", "\u{1b}[49m".to_string());
            output.insert(
                "background-color.black",
                "\u{1b}[48;2;26;27;38m".to_string(),
            );
            output.insert("background-color.dark_gray", "\u{1b}[100m".to_string());
            output.insert("background-color.red", "\u{1b}[41m".to_string());
            output.insert("background-color.light_red", "\u{1b}[101m".to_string());
            output.insert("background-color.green", "\u{1b}[42m".to_string());
            output.insert("background-color.light_green", "\u{1b}[102m".to_string());
            output.insert("background-color.yellow", "\u{1b}[43m".to_string());
            output.insert("background-color.light_yellow", "\u{1b}[103m".to_string());
            output.insert("background-color.blue", "\u{1b}[44m".to_string());
            output.insert("background-color.light_blue", "\u{1b}[104m".to_string());
            output.insert("background-color.purple", "\u{1b}[45m".to_string());
            output.insert("background-color.light_purple", "\u{1b}[105m".to_string());
            output.insert("background-color.magenta", "\u{1b}[45m".to_string());
            output.insert("background-color.light_magenta", "\u{1b}[105m".to_string());
            output.insert("background-color.cyan", "\u{1b}[46m".to_string());
            output.insert("background-color.light_cyan", "\u{1b}[106m".to_string());
            output.insert("background-color.white", "\u{1b}[47m".to_string());
            output.insert("background-color.light_gray", "\u{1b}[107m".to_string());
        }

        output
    }
}
