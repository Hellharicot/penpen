//! The status line above the input: the fields that `tui.status` lists, in the colors of the
//! palette. It becomes the status bar of the terminal UI.
#[cfg(test)]
use crate::base::style::{Color, Role, Style, paint, paint_with};
use crate::domain::config::settings::StatusSegment;
use crate::domain::conversation::role::RoleLike;
use crate::domain::conversation::usage::{cache_hit_rate, format_cost};
use crate::domain::ui_port;
use crate::infra::chat::Conversation;

use std::collections::HashMap;

impl Conversation {
    /// The status, then the line where the user types (kept for prompt-segment tests).
    #[cfg(test)]
    pub fn render_prompt_left(&self) -> String {
        let segments = self.status_segments();
        match self.settings.tui.read().status_style.as_str() {
            "blocks" => blocks(&segments),
            _ => plain(&segments),
        }
    }

    /// The `plain` status, without the input line.
    #[cfg(test)]
    pub fn render_status(&self) -> String {
        let status = plain(&self.status_segments());
        status
            .rsplit_once('\n')
            .map_or(status.clone(), |v| v.0.to_string())
    }

    /// Each segment of `tui.status`, with the text of its fields that have a value.
    pub fn status_segments(&self) -> Vec<(String, StatusSegment)> {
        let variables = self.generate_prompt_context();
        let get = |name: &str| variables.get(name).filter(|v| !v.is_empty()).cloned();
        let value = |field: &str| -> Option<String> {
            match field {
                "penpen" => Some(ui_port::mascot_head()),
                "mode" => Some(match get("mode.code") {
                    Some(_) => match get("code_pilot") {
                        Some(pilot) => format!("CODE {pilot}"),
                        None => "CODE".to_string(),
                    },
                    None => "CHAT".to_string(),
                }),
                "model" => get("model"),
                "reasoning" => get("reasoning").filter(|v| v != "none"),
                "agent" => get("agent"),
                "session" => get("session"),
                "branch" => get("code_branch"),
                "tokens" => get("consume_tokens")
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|v| *v > 0)
                    .map(|v| format!("{} tok", short_number(v))),
                "context" => get("consume_percent")
                    .filter(|v| v != "0")
                    .map(|v| format!("{v}% context")),
                "cached" => get("cache_hit_rate")
                    .filter(|v| v != "0%")
                    .map(|v| format!("{v} cached")),
                "cost" => get("consume_cost").map(|v| format!("${v}")),
                _ => None,
            }
        };
        let (segments, separator) = {
            let tui = self.settings.tui.read();
            (tui.status.clone(), tui.status_separator.clone())
        };
        let sep = if separator.is_empty() {
            " ".to_string()
        } else {
            format!(" {separator} ")
        };
        let mut out = vec![];
        for segment in segments {
            let text = join_status_segment(&segment.fields, &sep, &value);
            if !text.is_empty() {
                out.push((text, segment));
            }
        }
        out
    }

    pub(in crate::infra::chat) fn generate_prompt_context(&self) -> HashMap<&str, String> {
        let mut output = HashMap::new();
        if self.working_mode.is_dev() {
            self.insert_dev_prompt_vars(&mut output);
        } else {
            output.insert("mode.chat", "true".to_string());
        }
        let role = self.extract_role();
        let prompt_model = self.resolve_prompt_model(&role);
        output.insert("model", prompt_model.id());
        output.insert(
            "reasoning",
            crate::base::reasoning_level(prompt_model.reasoning()),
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
        if let Some(temperature) = role.temperature().or(role.model().data().temperature)
            && temperature != 0.0
        {
            output.insert("temperature", temperature.to_string());
        }
        if let Some(top_p) = role.top_p().or(role.model().data().top_p)
            && top_p != 0.0
        {
            output.insert("top_p", top_p.to_string());
        }
        if self.settings.run.read().stream {
            output.insert("stream", "true".to_string());
        }
        if let Some(wrap) = &self.settings.display.read().wrap
            && wrap != "no"
        {
            output.insert("wrap", wrap.clone());
        }
        if !role.is_derived() {
            output.insert("agent", role.name().to_string());
        }
        self.insert_session_prompt_vars(&mut output);
        output
    }

    fn insert_dev_prompt_vars(&self, output: &mut HashMap<&str, String>) {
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
        output.insert(
            "round",
            self.dev
                .as_ref()
                .map(|v| v.rounds())
                .unwrap_or(0)
                .to_string(),
        );
        if self.session.is_none() {
            output.insert(
                "consume_tokens",
                (u.input_tokens + u.output_tokens).to_string(),
            );
            let percent = self.last_context.map_or(0.0, |v| v.percent());
            output.insert("consume_percent", percent.to_string());
            if u.input_tokens + u.output_tokens > 0 || u.cost_usd > 0.0 {
                output.insert("consume_cost", format_cost(u.cost_usd));
            }
        }
        output.insert(
            "code_branch",
            self.system_env.current_branch().unwrap_or_default(),
        );
    }

    fn resolve_prompt_model(
        &self,
        role: &crate::domain::conversation::role::Role,
    ) -> crate::domain::client::Model {
        // The model the harness runs, never that of a CHAT session left active.
        let mut prompt_model = if self.working_mode.is_dev() {
            let model_id = self
                .dev
                .as_ref()
                .and_then(|v| v.model_id())
                .unwrap_or_else(|| self.code_model_id());
            self.retrieve_model(model_id)
                .unwrap_or_else(|_| self.base_model())
        } else {
            role.model().clone()
        };
        if let Some(reasoning) = self.dev.as_ref().and_then(|v| v.reasoning()) {
            prompt_model.data_mut().reasoning = Some(reasoning.clone());
        }
        prompt_model
    }

    fn insert_session_prompt_vars(&self, output: &mut HashMap<&str, String>) {
        let Some(session) = &self.session else {
            // Without a session, the last reply is the only place to find it.
            let thinking = self
                .last_message
                .as_ref()
                .and_then(|m| crate::base::extract_think_tag(&m.output))
                .unwrap_or_default();
            output.insert("thinking", thinking);
            return;
        };
        if let Some(name) = session.name() {
            output.insert("session", name.to_string());
        }
        output.insert("dirty", session.dirty().to_string());
        let (billed_in, billed_cached, billed_out) = session.usage_tokens();
        // Billed totals, same as `:stats`: no context estimation here.
        output.insert("consume_tokens", (billed_in + billed_out).to_string());
        // The only figure that is not a total.
        let percent = session.context_size().percent();
        output.insert("consume_percent", percent.to_string());
        output.insert("user_messages_len", session.user_messages_len().to_string());
        if let Some(cost) = session.total_cost() {
            output.insert("consume_cost", format_cost(cost));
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
                crate::domain::client::MessageContent::Text(text) => {
                    crate::base::extract_think_tag(text)
                }
                _ => None,
            })
            .unwrap_or_default();
        output.insert("thinking", thinking);
    }
}

/// `12345` as `12.3k`.
fn short_number(value: u64) -> String {
    match value {
        0..1_000 => value.to_string(),
        1_000..1_000_000 => format!("{:.1}k", value as f64 / 1e3),
        _ => format!("{:.1}M", value as f64 / 1e6),
    }
}

/// The segments on one line, without backgrounds: each in the color of its background, or
/// of its text. Then the input on the next line.
#[cfg(test)]
fn plain(segments: &[(String, StatusSegment)]) -> String {
    let parts = segments.iter().map(|(text, segment)| {
        let style = Style {
            color: segment.background().or(segment.text()),
            ..Style::default()
        };
        paint_with(style, text)
    });
    let status = parts.collect::<Vec<_>>().join(&paint(Role::Dim, " · "));
    let input = paint(Role::ListMarker, "❯ ");
    match status.is_empty() {
        true => input,
        false => format!("{status}\n{input}"),
    }
}

/// `╭─░▒▓ CHAT ▓▒░ ( o > model │ agent ▓▒░ 12k tok`, then `╰─❯ ` for the input. The segments
/// with a background stand on blocks; the others follow as text.
#[cfg(test)]
fn blocks(segments: &[(String, StatusSegment)]) -> String {
    let (on_blocks, after): (Vec<_>, Vec<_>) =
        segments.iter().partition(|v| v.1.background().is_some());
    let link = on_blocks.first().and_then(|v| v.1.background());
    let linked = |text: &str| {
        let style = Style {
            color: link,
            ..Style::role(Role::Dim)
        };
        paint_with(style, text)
    };
    let mut line = linked("╭─");
    let mut previous: Option<Color> = None;
    for (text, segment) in &on_blocks {
        let bg = segment.background();
        let colored = |color: Option<Color>, bg: Option<Color>, bold: bool| Style {
            color,
            bg,
            bold,
            ..Style::default()
        };
        line += &match previous {
            None => paint_with(colored(bg, None, false), "░▒▓"),
            Some(before) => paint_with(colored(Some(before), bg, false), "▓▒░"),
        };
        line += &paint_with(
            colored(segment.text(), bg, previous.is_none()),
            &format!(" {text} "),
        );
        previous = bg;
    }
    if let Some(last) = previous {
        line += &paint_with(
            Style {
                color: Some(last),
                ..Style::default()
            },
            "▓▒░",
        );
    }
    for (text, segment) in &after {
        let style = Style {
            color: segment.text(),
            ..Style::role(Role::Dim)
        };
        line += &paint_with(style, &format!(" {text}"));
    }
    format!("{line}\n{}", linked("╰─❯ "))
}

fn join_status_segment(
    fields: &[String],
    sep: &str,
    value: &impl Fn(&str) -> Option<String>,
) -> String {
    let mut text = String::new();
    let mut previous: Option<&str> = None;
    for field in fields {
        let Some(part) = value(field).filter(|v| !v.is_empty()) else {
            continue;
        };
        // The penguin goes with what follows it, as a face.
        match previous {
            None => {}
            Some("penpen") => text.push(' '),
            Some(_) => text.push_str(sep),
        }
        text.push_str(&part);
        previous = Some(field);
    }
    text
}
