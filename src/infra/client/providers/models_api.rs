//! The API that lists the models of a provider, and what the name of a model tells.
use crate::domain::config::providers::ModelData;

use fancy_regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use std::sync::LazyLock;

/// Models that compare texts.
static EMBEDDING_RE: LazyLock<Regex> = LazyLock::new(|| {
    let words = r"((^|/)(bge-|e5-|uae-|gte-|text-embedding)|embed|rerank|multilingual-e5|minilm)";
    Regex::new(words).unwrap()
});

/// Models for something else: speech, images, moderation...
static OTHER_RE: LazyLock<Regex> = LazyLock::new(|| {
    let words = "whisper|tts|dall-e|moderation|transcribe|realtime|audio|speech|sora|babbage|\
                 davinci|gpt-image|chatgpt-image|image-gen|video-gen";
    Regex::new(words).unwrap()
});

pub struct ModelsApi {
    /// With the query for as many models as possible at once.
    pub path: &'static str,
    /// Reads the models PenPen can use. What the API does not tell stays unset.
    pub read: fn(&Value) -> Vec<ModelData>,
}

/// The items of a list that have the shape expected. A provider may add others.
pub fn read_items<T: for<'de> Deserialize<'de>>(list: &Value) -> Vec<T> {
    let items = list.as_array().into_iter().flatten();
    items.filter_map(|v| T::deserialize(v).ok()).collect()
}

/// Whether this is not a model that only compares texts, by its name.
pub fn can_chat(name: &str) -> bool {
    !EMBEDDING_RE
        .is_match(&name.to_lowercase())
        .unwrap_or_default()
}

/// What the name of a model tells about it. `None` when it cannot chat.
pub fn guess_model(name: &str) -> Option<ModelData> {
    let lowercase = name.to_lowercase();
    if !can_chat(name) || OTHER_RE.is_match(&lowercase).unwrap_or_default() {
        return None;
    }
    let mut model = ModelData::new(name);
    model.supports_vision = lowercase.contains("vision");
    Some(model)
}

#[cfg(test)]
mod tests {
    use super::guess_model;

    #[test]
    fn model_properties_are_guessed_from_the_name() {
        for name in [
            "BGE-Reranker",
            "nomic-embed-text",
            "mistral-embed",
            "whisper-1",
        ] {
            assert!(guess_model(name).is_none(), "{name}");
        }
        assert!(!guess_model("llama3.3").unwrap().supports_vision);
        assert!(guess_model("llama3.2-vision").unwrap().supports_vision);
    }
}
