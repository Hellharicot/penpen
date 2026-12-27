//! Handling `:set <key> <value>` against the live `AppContext`.
use crate::infra::chat::AppContext;

use anyhow::{Result, bail};

fn parse_value<T>(value: &str) -> Result<Option<T>>
where
    T: std::str::FromStr,
{
    if value == "null" {
        Ok(None)
    } else {
        let value = value
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid value '{value}'"))?;
        Ok(Some(value))
    }
}

pub fn update_setting(config: &AppContext, data: &str) -> Result<()> {
    // The value may be JSON with spaces.
    let (key, value) = match data.split_once(' ') {
        Some((key, value)) => (key, value.trim()),
        None => bail!("Usage: :set <key> <value>. If value is null, unset key."),
    };
    if value.is_empty() {
        bail!("Usage: :set <key> <value>. If value is null, unset key.");
    }
    let token = value.split_whitespace().next().unwrap_or(value);
    match key {
        "temperature" => {
            let value = parse_value(token)?;
            config.conversation.write().set_temperature(value);
        }
        "top_p" => {
            let value = parse_value(token)?;
            config.conversation.write().set_top_p(value);
        }
        "tools" => {
            let value = parse_value(token)?;
            config.conversation.write().set_use_tools(value);
        }
        "max_output_tokens" => {
            let value = parse_value(token)?;
            config.conversation.write().set_max_output_tokens(value);
        }
        "reasoning" => {
            config.conversation.write().set_reasoning(value);
        }
        _ => bail!("Unknown key '{key}'"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::update_setting;
    use crate::infra::chat::AppContext;

    #[test]
    fn only_the_model_is_tuned_here() {
        let global = AppContext::default();
        update_setting(&global, "temperature 0.2").unwrap();
        for key in [
            "ask_before",
            "stream",
            "compress_model",
            "debug",
            "use_tools",
        ] {
            let err = update_setting(&global, &format!("{key} x")).unwrap_err();
            assert!(err.to_string().contains("Unknown key"), "{key}: {err}");
        }
        update_setting(&global, "tools null").unwrap();
    }
}
