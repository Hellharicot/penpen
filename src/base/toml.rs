//! Reading TOML, with errors that say what to do.
use anyhow::{Error, Result, anyhow};
use serde::de::DeserializeOwned;

/// Errors show the line they are on.
pub fn parse_toml<T: DeserializeOwned>(content: &str) -> Result<T> {
    toml_edit::de::from_str(content).map_err(|err| explain(content, &err))
}

fn explain(content: &str, err: &toml_edit::de::Error) -> Error {
    let message = err.to_string();
    let message = message.trim_end();
    let start = err.span().map_or(0, |v| v.start);
    let word = content.get(start..).unwrap_or_default();
    let word = word.split(|c: char| !c.is_alphanumeric()).next();
    if word == Some("null") {
        let place = message.strip_suffix(err.message().trim_end());
        return anyhow!(
            "{}TOML has no `null`: remove the setting, or comment it out",
            place.unwrap_or_default()
        );
    }
    // `[ollama.llama3.2-vision]` is a table `2-vision` in the table `llama3`.
    let unknown = message.split("unknown field `").nth(1);
    if unknown.is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit())) {
        return anyhow!(
            "{message}\nA name with a dot needs quotes, such as `[ollama.\"llama3.2\"]`"
        );
    }
    anyhow!("{message}")
}

#[cfg(test)]
mod tests {
    use super::parse_toml;

    use serde_json::Value;

    #[test]
    fn a_null_is_an_error_that_says_what_to_do() {
        for content in [
            "editor = null\n",
            "[a]\nb = 1\nc = null # unset\n",
            "a = { b = null }\n",
            "a = [1, null]\n",
        ] {
            let error = parse_toml::<Value>(content).unwrap_err().to_string();
            assert!(error.contains("no `null`"), "{content}: {error}");
            assert!(
                error.contains("at line") && !error.contains("nan"),
                "{error}"
            );
        }
        for content in ["a = \n", "a = nul\n", "a = nullable\n"] {
            let error = parse_toml::<Value>(content).unwrap_err().to_string();
            assert!(!error.contains("no `null`"), "{content}: {error}");
        }
        let value: Value = parse_toml("a = \"null\"\n").unwrap();
        assert_eq!(value["a"], "null");
    }
}
