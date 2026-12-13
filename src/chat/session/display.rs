//! Showing a session's history in the terminal, and how full its context is.
use super::Session;
use crate::chat::input::resolve_data_url;
use crate::chat::message_display::render_input;
use crate::chat::role::RoleLike;
use crate::client::{MessageContent, MessageRole};
use crate::render::MarkdownRender;

use anyhow::Result;

impl Session {
    pub fn render(
        &self,
        render: &mut MarkdownRender,
        agent_info: &Option<(String, Vec<String>)>,
    ) -> Result<String> {
        let mut items = vec![];

        if let Some(path) = &self.path {
            items.push(("path", path.to_string()));
        }

        if let Some(autoname) = self.autoname() {
            items.push(("autoname", autoname.to_string()));
        }

        items.push(("model", self.model().id()));

        if let Some(temperature) = self.temperature() {
            items.push(("temperature", temperature.to_string()));
        }
        if let Some(top_p) = self.top_p() {
            items.push(("top_p", top_p.to_string()));
        }

        if let Some(use_tools) = self.use_tools() {
            items.push(("use_tools", use_tools));
        }

        if let Some(save_session) = self.save_session() {
            items.push(("save_session", save_session.to_string()));
        }

        if let Some(compress_threshold) = self.compress_threshold {
            items.push(("compress_threshold", compress_threshold.to_string()));
        }

        if self.compressed_up_to > 0 {
            items.push(("compressed_up_to", self.compressed_up_to.to_string()));
        }

        if let Some(max_input_tokens) = self.model().max_input_tokens() {
            items.push(("max_input_tokens", max_input_tokens.to_string()));
        }

        if self.total_input_tokens > 0
            || self.total_output_tokens > 0
            || self.subagent_cost_usd > 0.0
        {
            items.push(("billed_input_tokens", self.total_input_tokens.to_string()));
            items.push(("billed_cached_tokens", self.total_cached_tokens.to_string()));
            items.push(("billed_output_tokens", self.total_output_tokens.to_string()));
            items.push((
                "cache_hit_rate",
                format!(
                    "{:.0}%",
                    crate::chat::conversation::cache_hit_rate(
                        self.total_input_tokens,
                        self.total_cached_tokens
                    ) * 100.0
                ),
            ));
            if self.subagent_input_tokens > 0 || self.subagent_output_tokens > 0 {
                items.push((
                    "subagent_tokens",
                    format!(
                        "{} in ({} cached) / {} out",
                        self.subagent_input_tokens,
                        self.subagent_cached_tokens,
                        self.subagent_output_tokens
                    ),
                ));
                items.push((
                    "subagent_cost_usd",
                    format!("${:.4}", self.subagent_cost_usd),
                ));
            }
            if let Some(cost) = self.total_cost() {
                items.push(("total_cost_usd", format!("${cost:.4}")));
            }
        }

        let mut lines: Vec<String> = items
            .iter()
            .map(|(name, value)| format!("{name:<23}{value}"))
            .collect();

        lines.push(String::new());

        if !self.is_empty() {
            let resolve_url_fn = |url: &str| resolve_data_url(&self.data_urls, url.to_string());

            for message in &self.messages {
                match message.role {
                    MessageRole::System => {
                        lines.push(render.render(&render_input(
                            &message.content,
                            resolve_url_fn,
                            agent_info,
                        )));
                    }
                    MessageRole::Assistant => {
                        if let MessageContent::Text(text) = &message.content {
                            lines.push(render.render(text));
                        }
                        lines.push("".into());
                    }
                    MessageRole::User => {
                        lines.push(format!(
                            ">> {}",
                            render_input(&message.content, resolve_url_fn, agent_info)
                        ));
                    }
                    MessageRole::Tool => {
                        lines.push(render_input(&message.content, resolve_url_fn, agent_info));
                    }
                }
            }
        }

        Ok(lines.join("\n"))
    }

    pub fn tokens_usage(&self) -> (usize, f32) {
        let tokens = self.tokens();
        let max_input_tokens = self.model().max_input_tokens().unwrap_or_default();
        let percent = if max_input_tokens == 0 {
            0.0
        } else {
            let percent = tokens as f32 / max_input_tokens as f32 * 100.0;
            (percent * 100.0).round() / 100.0
        };
        (tokens, percent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::Message;
    use crate::render::RenderOptions;

    fn render_session(session: &Session) -> String {
        let mut render = MarkdownRender::init(RenderOptions::new(None, None, false, false))
            .expect("failed to init MarkdownRender");
        session.render(&mut render, &None).expect("render failed")
    }

    #[test]
    fn render_shows_compressed_up_to_after_compression() {
        let mut session = Session::default();
        session.messages.push(Message::new(
            MessageRole::System,
            MessageContent::Text("system prompt".into()),
        ));
        for i in 0..4 {
            session.messages.push(Message::new(
                MessageRole::User,
                MessageContent::Text(format!("msg{}", i + 1)),
            ));
        }
        session.compress("summary".into(), 2);
        assert_eq!(session.compressed_up_to, 3);

        let output = render_session(&session);
        let line = output
            .lines()
            .find(|line| line.starts_with("compressed_up_to"))
            .unwrap_or_else(|| panic!("expected `compressed_up_to` in :history output, got:\n{output}"));
        assert!(
            line.trim_end().ends_with('3'),
            "expected value 3 on `compressed_up_to` line, got: {line:?}"
        );
    }

    #[test]
    fn render_omits_compressed_up_to_when_nothing_compressed() {
        let session = Session::default();
        let output = render_session(&session);
        assert!(!output.contains("compressed_up_to"));
    }
}
