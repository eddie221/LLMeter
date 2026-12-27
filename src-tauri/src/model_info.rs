//! What `GET /v1/models` tells clients about a loaded model, besides the OpenAI fields.
//!
//! Worked out once, when the model loads. A value that could not be found out is `None`
//! (JSON `null`), never a guess.

use crate::reasoning::ReasoningSupport;
use crate::runtime_backend::RuntimeBackend;
use crate::types::{ModelLoadSettings, ModelRecord};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelInfo {
    /// llm, vlm, embedding, reranker or audio (`model_runtime::model_domain`).
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// What the model accepts as LLMeter runs it, not what the weights could do.
    pub input_modalities: Vec<&'static str>,
    /// Context window in use, in tokens.
    pub context_length: Option<u32>,
    /// The longest context the model was made for.
    pub max_context_length: Option<u32>,
    /// `None` for models that do not generate text.
    pub default_parameters: Option<DefaultParameters>,
    /// `None` when the chat template could not be read, so it is unknown.
    pub reasoning: Option<ReasoningInfo>,
}

/// The sampling values a request gets when it does not name its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DefaultParameters {
    pub temperature: Option<f64>,
    pub top_k: Option<i64>,
    pub top_p: Option<f64>,
    pub min_p: Option<f64>,
    pub repeat_penalty: Option<f64>,
    pub presence_penalty: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReasoningInfo {
    pub supported: bool,
    /// `reasoning_effort` levels the model tells apart. Empty = thinking is only on or off.
    pub levels: Vec<String>,
    /// Whether `reasoning_effort: "none"` turns thinking off.
    pub can_disable: bool,
    /// Effort used when a request names none. `None` = the chat template decides.
    pub default_effort: Option<String>,
}

/// `props` is llama-server's `GET /props`. `template_read` says whether the chat template was
/// available, which tells "cannot think" apart from "unknown".
pub fn describe(
    backend: RuntimeBackend,
    model: &ModelRecord,
    context_length: Option<u32>,
    settings: Option<&ModelLoadSettings>,
    props: Option<&Value>,
    template_read: bool,
    reasoning: Option<&ReasoningSupport>,
) -> ModelInfo {
    let kind = crate::model_runtime::model_domain(model);
    let generates = !matches!(kind, "embedding" | "reranker") && backend != RuntimeBackend::MlxEmbeddings;
    let max_context_length = model.context_length_max.or_else(|| {
        // Older imports missed the limit of models that keep it under `text_config`.
        if backend == RuntimeBackend::LlamaCpp {
            return None;
        }
        crate::runtime_backend::inspect_mlx_directory(std::path::Path::new(&model.path)).ok()?.1
    });
    let running = props.map(|p| &p["default_generation_settings"]);
    let context_length = match backend {
        // llama-server knows best: it picks the size itself when none is given.
        RuntimeBackend::LlamaCpp => running
            .and_then(|r| r["n_ctx"].as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .or(context_length),
        // mlx-lm has no context setting: the length chosen at load, else the model's limit.
        RuntimeBackend::Mlx => context_length.or(max_context_length),
        RuntimeBackend::MlxEmbeddings => context_length,
    };
    let mut input_modalities = vec!["text"];
    if backend == RuntimeBackend::LlamaCpp && model.mmproj_path.is_some() {
        input_modalities.push("image");
    }
    ModelInfo {
        kind,
        input_modalities,
        context_length,
        max_context_length,
        default_parameters: generates.then(|| default_parameters(settings, running.map(|r| &r["params"]))),
        reasoning: (template_read || !generates).then(|| reasoning_info(settings, reasoning.filter(|_| generates))),
    }
}

/// llama-server reports every value it uses. Without its answer, and for mlx-lm (which has no
/// such report), only the load settings are known.
fn default_parameters(settings: Option<&ModelLoadSettings>, running: Option<&Value>) -> DefaultParameters {
    let set = settings
        .map(|s| DefaultParameters {
            temperature: Some(tidy(s.temperature)),
            top_k: s.top_k.map(i64::from),
            top_p: s.top_p.filter(|_| s.top_p_enabled).map(tidy),
            min_p: s.min_p.filter(|_| s.min_p_enabled).map(tidy),
            repeat_penalty: s.repeat_penalty.filter(|_| s.repeat_penalty_enabled).map(tidy),
            presence_penalty: s.presence_penalty.filter(|_| s.presence_penalty_enabled).map(tidy),
        })
        .unwrap_or_default();
    let Some(running) = running else { return set };
    let number = |name: &str| running[name].as_f64().map(|v| tidy(v as f32));
    DefaultParameters {
        temperature: number("temperature").or(set.temperature),
        top_k: running["top_k"].as_i64().or(set.top_k),
        top_p: number("top_p").or(set.top_p),
        min_p: number("min_p").or(set.min_p),
        repeat_penalty: number("repeat_penalty").or(set.repeat_penalty),
        presence_penalty: number("presence_penalty").or(set.presence_penalty),
    }
}

fn reasoning_info(settings: Option<&ModelLoadSettings>, support: Option<&ReasoningSupport>) -> ReasoningInfo {
    ReasoningInfo {
        supported: support.is_some(),
        levels: support.map(|s| s.levels.clone()).unwrap_or_default(),
        can_disable: support.is_some_and(|s| s.toggle.is_some()),
        default_effort: support.and_then(|s| s.effective(settings?.reasoning_effort.as_deref()?)),
    }
}

/// 0.7 stored as f32 becomes 0.699999988 as f64; going through text keeps it 0.7.
fn tidy(value: f32) -> f64 {
    value.to_string().parse().unwrap_or(value as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(format: &str) -> ModelRecord {
        serde_json::from_value(json!({
            "id": 1, "name": "m", "path": "/nowhere/m", "size_bytes": 1, "format": format, "status": "ready",
            "context_length_max": 32768, "created_at": 0, "hf_repo": null, "model_type": null,
            "mmproj_path": null, "pooling_type": null
        }))
        .unwrap()
    }

    fn settings() -> ModelLoadSettings {
        serde_json::from_value(json!({
            "temperature": 0.7, "limit_response_length": false, "max_tokens": null,
            "context_overflow": "truncate_middle", "stop_strings": [], "top_k": 40,
            "repeat_penalty_enabled": true, "repeat_penalty": 1.1,
            "presence_penalty_enabled": false, "presence_penalty": 0.5,
            "top_p_enabled": false, "top_p": 0.9, "min_p_enabled": false, "min_p": null,
            "reasoning_effort": "high"
        }))
        .unwrap()
    }

    #[test]
    fn llama_server_reports_the_values_in_use() {
        let props = json!({ "default_generation_settings": { "n_ctx": 4096, "params": {
            "temperature": 0.699999988079071, "top_k": 20, "top_p": 0.949999988079071,
            "min_p": 0.05000000074505806, "repeat_penalty": 1.0, "presence_penalty": 0.0 } } });
        let info = describe(RuntimeBackend::LlamaCpp, &model("gguf"), None, None, Some(&props), true, None);
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            json!({
                "type": "llm", "input_modalities": ["text"], "context_length": 4096, "max_context_length": 32768,
                "default_parameters": { "temperature": 0.7, "top_k": 20, "top_p": 0.95, "min_p": 0.05, "repeat_penalty": 1.0, "presence_penalty": 0.0 },
                "reasoning": { "supported": false, "levels": [], "can_disable": false, "default_effort": null }
            })
        );
    }

    #[test]
    fn unknown_values_stay_null() {
        // mlx-lm: a switched-off setting is not sent, so its value is not ours to state.
        let support = ReasoningSupport { levels: vec!["low".into(), "xhigh".into()], toggle: Some("enable_thinking".into()) };
        let info = describe(RuntimeBackend::Mlx, &model("mlx"), None, Some(&settings()), None, true, Some(&support));
        assert_eq!(info.context_length, Some(32768));
        assert_eq!(
            info.default_parameters,
            Some(DefaultParameters { temperature: Some(0.7), top_k: Some(40), repeat_penalty: Some(1.1), ..Default::default() })
        );
        // The load setting "high" is not a level of this model; its nearest one is what runs.
        assert_eq!(info.reasoning.unwrap().default_effort.as_deref(), Some("xhigh"));

        let mut unknown = model("gguf");
        unknown.context_length_max = None;
        let info = describe(RuntimeBackend::LlamaCpp, &unknown, None, None, None, false, None);
        assert_eq!((info.context_length, info.max_context_length, info.reasoning), (None, None, None));
        assert_eq!(info.default_parameters, Some(DefaultParameters::default()));
    }

    #[test]
    fn embedding_models_have_no_sampling() {
        let mut embedding = model("gguf");
        embedding.pooling_type = Some("mean".into());
        let info = describe(RuntimeBackend::LlamaCpp, &embedding, Some(2048), Some(&settings()), None, false, None);
        assert_eq!((info.kind, info.context_length, info.default_parameters), ("embedding", Some(2048), None));
        assert!(!info.reasoning.unwrap().supported);
    }
}
