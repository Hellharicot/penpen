//! OpenAI's list of models. OpenAI only gives names; many servers add what their models
//! can do, each with its own fields.
use crate::client::providers::models_api::{ModelsApi, embedding_model, read_items};
use crate::config::providers::ModelData;

use fancy_regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use std::sync::LazyLock;

pub const MODELS: ModelsApi = ModelsApi {
    path: "/models",
    read: read_models,
};

static EMBEDDING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"((^|/)(bge-|e5-|uae-|gte-|text-embedding)|embed|multilingual-e5|minilm)").unwrap()
});

/// Models that neither chat nor embed: speech, images, moderation...
static OTHER_RE: LazyLock<Regex> = LazyLock::new(|| {
    let words = "whisper|tts|dall-e|moderation|transcribe|realtime|audio|speech|sora|babbage|\
                 davinci|gpt-image|chatgpt-image|image-gen|video-gen";
    Regex::new(words).unwrap()
});

#[derive(Deserialize)]
struct Item {
    id: String,
    #[serde(flatten)]
    fields: Value,
}

fn read_models(reply: &Value) -> Vec<ModelData> {
    // Most servers wrap the list, some do not.
    let list = match reply.is_array() {
        true => reply,
        false => &reply["data"],
    };
    let items = read_items::<Item>(list).into_iter();
    items.filter_map(read_model).collect()
}

fn read_model(Item { id, fields }: Item) -> Option<ModelData> {
    let has = |path: &str, value: &str| {
        let list = fields.pointer(path).and_then(|v| v.as_array());
        list.is_some_and(|v| v.iter().any(|v| v == value))
    };
    let number = |paths: &[&str]| {
        let mut values = paths.iter().filter_map(|v| fields.pointer(v)?.as_u64());
        values.find(|v| *v > 0)
    };
    let context_tokens = number(&[
        "/context_length",
        "/context_window",
        "/max_context_length",
        "/max_model_len",
        "/metadata/context_length",
    ]);
    let max_input_tokens = number(&["/max_input_tokens"]);
    let shares_context = max_input_tokens.is_none() && context_tokens.is_some();
    let max_input_tokens = max_input_tokens.or(context_tokens).map(|v| v as usize);
    // Tags that name no use PenPen has are those of a generator of images or speech.
    let tags = fields.pointer("/metadata/tags").and_then(|v| v.as_array());
    let is_other = tags.is_some_and(|tags| {
        let is_known = |v: &Value| {
            ["chat", "vlm", "embed", "rerank"]
                .iter()
                .any(|tag| v == tag)
        };
        !tags.is_empty() && !tags.iter().any(is_known)
    });
    if is_other {
        return None;
    }
    let mut model = guess_model(&id)?;
    if has("/metadata/tags", "embed") {
        model = embedding_model(&id, max_input_tokens);
    }
    model.max_input_tokens = max_input_tokens;
    if model.model_type == "chat" {
        model.shares_context = shares_context;
        let max_output_tokens = number(&[
            "/max_completion_tokens",
            "/top_provider/max_completion_tokens",
            "/metadata/max_tokens",
        ]);
        model.max_output_tokens = max_output_tokens.map(|v| v as isize);
        model.supports_function_calling = has("/supported_parameters", "tools");
        model.supports_vision |= has("/architecture/input_modalities", "image")
            || has("/metadata/tags", "vision")
            || has("/metadata/tags", "vlm");
    }
    // Dollars per token, as text, in `pricing`; per million tokens in `metadata`.
    let price = |name: &str, other_name: &str| {
        let per_token = fields.pointer(&format!("/pricing/{name}"));
        let per_token = per_token.and_then(|v| v.as_str()?.parse::<f64>().ok());
        let per_million = fields.pointer(&format!("/metadata/pricing/{other_name}"));
        let price = per_token
            // Rounded, as 0.00000015 * 1e6 is not quite 0.15.
            .map(|v| (v * 1e12).round() / 1e6)
            .or(per_million.and_then(|v| v.as_f64()));
        price.filter(|v| *v >= 0.0)
    };
    model.input_price = price("prompt", "input_tokens");
    model.output_price = price("completion", "output_tokens");
    model.cache_read_price = price("input_cache_read", "cache_read_tokens");
    Some(model)
}

/// What the name of a model tells about it. `None` when PenPen has no use for it.
pub fn guess_model(name: &str) -> Option<ModelData> {
    let lowercase = name.to_lowercase();
    let matches = |regex: &Regex| regex.is_match(&lowercase).unwrap_or_default();
    let mut model = ModelData::new(name);
    if lowercase.contains("rerank") {
        model.model_type = "reranker".into();
    } else if matches(&EMBEDDING_RE) {
        model.model_type = "embedding".into();
        model.default_chunk_size = Some(1000);
        model.max_batch_size = Some(100);
    } else if matches(&OTHER_RE) {
        return None;
    } else {
        model.supports_vision = lowercase.contains("vision");
    }
    Some(model)
}

#[cfg(test)]
mod tests {
    use super::{guess_model, read_models};

    use serde_json::{Value, json};

    fn read(reply: Value) -> Value {
        json!(read_models(&reply))
    }

    #[test]
    fn model_properties_are_guessed_from_the_name() {
        let kind = |name: &str| guess_model(name).map(|v| v.model_type);
        assert_eq!(kind("BGE-Reranker").as_deref(), Some("reranker"));
        assert_eq!(kind("nomic-embed-text").as_deref(), Some("embedding"));
        assert_eq!(kind("llama3.3").as_deref(), Some("chat"));
        assert_eq!(kind("whisper-1"), None);
        assert!(guess_model("llama3.2-vision").unwrap().supports_vision);
    }

    #[test]
    fn what_servers_add_is_read() {
        let open_router = json!({"data": [{
            "id": "a/chat",
            "context_length": 1000,
            "top_provider": {"max_completion_tokens": 100},
            "supported_parameters": ["tools", "top_p"],
            "architecture": {"input_modalities": ["text", "image"]},
            "pricing": {"prompt": "0.00000015", "completion": "0.0000006", "input_cache_read": "-1"},
        }]});
        assert_eq!(
            read(open_router),
            json!([{
                "name": "a/chat", "type": "chat", "max_input_tokens": 1000, "shares_context": true, "max_output_tokens": 100,
                "input_price": 0.15, "output_price": 0.6,
                "supports_vision": true, "supports_function_calling": true,
            }])
        );
        let deep_infra = json!([
            {"id": "b/vlm", "metadata": {
                "context_length": 2000, "max_tokens": 200, "tags": ["chat", "vlm"],
                "pricing": {"input_tokens": 0.08, "output_tokens": 0.16},
            }},
            {"id": "b/vectors", "metadata": {"context_length": 512, "tags": ["embed"]}},
            {"id": "b/painter", "metadata": {"tags": ["image-gen"]}},
        ]);
        assert_eq!(
            read(deep_infra),
            json!([
                {
                    "name": "b/vlm", "type": "chat", "max_input_tokens": 2000, "shares_context": true,
                    "max_output_tokens": 200, "input_price": 0.08, "output_price": 0.16,
                    "supports_vision": true,
                },
                {
                    "name": "b/vectors", "type": "embedding", "max_input_tokens": 512,
                    "max_tokens_per_chunk": 512,
                },
            ])
        );
        let open_ai = json!({"data": [{"id": "gpt-9", "object": "model"}, {"id": "tts-1"}, {}]});
        assert_eq!(read(open_ai), json!([{"name": "gpt-9", "type": "chat"}]));
    }
}
