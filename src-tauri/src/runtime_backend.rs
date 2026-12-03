use crate::types::{ModelLoadSettings, ModelRecord, SettingsRecord};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeBackend {
    LlamaCpp,
    Mlx,
}

impl RuntimeBackend {
    pub fn for_format(format: &str) -> Result<Self, String> {
        match format {
            "gguf" => Ok(Self::LlamaCpp),
            "mlx" => Ok(Self::Mlx),
            _ => Err(format!(
                "Unsupported model format '{format}'. Expected GGUF or MLX."
            )),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::LlamaCpp => "llama-server",
            Self::Mlx => "mlx-lm",
        }
    }
}

pub fn launch_command(
    backend: RuntimeBackend,
    model: &ModelRecord,
    settings: &SettingsRecord,
    port: u16,
    context_length: Option<u32>,
    n_threads: Option<u32>,
    load_settings: &Option<ModelLoadSettings>,
) -> Result<(PathBuf, Vec<String>), String> {
    if backend == RuntimeBackend::Mlx {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err("MLX requires an Apple Silicon Mac.".into());
        }
        inspect_mlx_directory(Path::new(&model.path))?;
        if model.mmproj_path.is_some()
            || load_settings.as_ref().is_some_and(|s| s.enable_embeddings)
        {
            return Err("mlx-lm supports text generation here; embeddings and GGUF projectors require llama.cpp.".into());
        }
        // mlx-lm derives the usable context from the model configuration and
        // keeps reusable prompt KV entries in its server-side LRUPromptCache.
        // The llama.cpp thread setting has no MLX equivalent.
        let python = settings
            .mlx_python_path
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or("python3");
        return Ok((
            PathBuf::from(python),
            vec![
                "-m".into(),
                "mlx_lm".into(),
                "server".into(),
                "--model".into(),
                model.path.clone(),
                "--host".into(),
                "127.0.0.1".into(),
                "--port".into(),
                port.to_string(),
            ],
        ));
    }
    if !Path::new(&model.path).is_file() {
        return Err(format!(
            "GGUF model file '{}' is missing. For MLX, the model path must be an existing folder containing config.json and safetensors weights.",
            model.path
        ));
    }
    let executable = crate::llama_bundle::resolve_llama_server(settings.llama_cpp_path.as_deref())?;
    // Build the arg list separately so we can log the full command.
    let mut args: Vec<String> = vec![
        "-m".into(),
        model.path.clone(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--log-disable".into(),
        // Required for llama-server to render `tools` into the prompt and parse the
        // model's calls back out as OpenAI `tool_calls`.
        "--jinja".into(),
        // Explicit slot count so queueing in ModelRuntime matches what the server can run.
        // A unified KV buffer keeps --ctx-size as the total pool instead of splitting it
        // per slot, so memory use does not grow with the slot count.
        "--parallel".into(),
        settings.concurrency().to_string(),
        "--kv-unified".into(),
        "--cont-batching".into(),
        // Reuse a shared prompt prefix (e.g. a system prompt) across requests via KV shifting.
        "--cache-reuse".into(),
        "256".into(),
    ];
    if let Some(ctx) = context_length {
        args.push("--ctx-size".into());
        args.push(ctx.to_string());
    }
    if let Some(threads) = n_threads {
        args.push("--threads".into());
        args.push(threads.to_string());
    }
    if let Some(settings) = &load_settings {
        args.push("--temp".into());
        args.push(settings.temperature.to_string());
        if settings.limit_response_length {
            if let Some(max_tokens) = settings.max_tokens {
                args.push("--n-predict".into());
                args.push(max_tokens.to_string());
            }
        }
        if let Some(top_k) = settings.top_k {
            args.push("--top-k".into());
            args.push(top_k.to_string());
        }
        if settings.repeat_penalty_enabled {
            if let Some(repeat_penalty) = settings.repeat_penalty {
                args.push("--repeat-penalty".into());
                args.push(repeat_penalty.to_string());
            }
        }
        if settings.presence_penalty_enabled {
            if let Some(presence_penalty) = settings.presence_penalty {
                args.push("--presence-penalty".into());
                args.push(presence_penalty.to_string());
            }
        }
        if settings.top_p_enabled {
            if let Some(top_p) = settings.top_p {
                args.push("--top-p".into());
                args.push(top_p.to_string());
            }
        }
        if settings.min_p_enabled {
            if let Some(min_p) = settings.min_p {
                args.push("--min-p".into());
                args.push(min_p.to_string());
            }
        }
        if settings.enable_embeddings {
            args.push("--embedding".into());
            if let Some(pooling) = &settings.pooling {
                args.push("--pooling".into());
                args.push(pooling.clone());
            }
        }
    }

    if let Some(mmproj) = &model.mmproj_path {
        args.push("--mmproj".into());
        args.push(mmproj.clone());
    }

    Ok((executable, args))
}

/// Validate a local model snapshot, including all indexed weight shards.
/// Architecture compatibility is checked by mlx-lm when it loads the model.
pub fn inspect_mlx_directory(path: &Path) -> Result<(i64, Option<u32>), String> {
    let read_json = |name: &str| -> Result<serde_json::Value, String> {
        let bytes =
            std::fs::read(path.join(name)).map_err(|e| format!("Missing MLX {name}: {e}"))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid MLX {name}: {e}"))
    };
    let config = read_json("config.json")?;
    if config.get("model_type").and_then(|v| v.as_str()).is_none() {
        return Err("MLX config.json must include model_type.".into());
    }
    read_json("tokenizer_config.json")?;
    if !path.join("tokenizer.json").is_file() && !path.join("tokenizer.model").is_file() {
        return Err("MLX folder requires tokenizer.json or tokenizer.model.".into());
    }
    if path.join("model.safetensors.index.json").exists() {
        let index = read_json("model.safetensors.index.json")?;
        let weights = index["weight_map"]
            .as_object()
            .ok_or("MLX weight index is missing weight_map.")?;
        if weights.is_empty() {
            return Err("MLX weight index is empty.".into());
        }
        for shard in weights.values() {
            let shard = shard.as_str().ok_or("Invalid MLX shard name.")?;
            if Path::new(shard).components().count() != 1 || !path.join(shard).is_file() {
                return Err(format!("Missing or invalid MLX weight shard: {shard}"));
            }
        }
    }
    let mut size = 0i64;
    let mut has_weights = false;
    for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let metadata = std::fs::metadata(entry.path()).map_err(|e| e.to_string())?;
        if metadata.is_file() {
            size += metadata.len() as i64;
            has_weights |= entry.path().extension().and_then(|s| s.to_str()) == Some("safetensors");
        }
    }
    if !has_weights {
        return Err("MLX folder contains no .safetensors weights.".into());
    }
    let context = config
        .get("max_position_embeddings")
        .or_else(|| config.get("text_config").and_then(|v| v.get("max_position_embeddings")))
        .and_then(|v| v.as_u64())
        .and_then(|v| u32::try_from(v).ok());
    Ok((size, context))
}

/// Keep the public runtime alias separate from the engine's model selection.
pub fn prepare_payload(
    backend: RuntimeBackend,
    mut payload: serde_json::Value,
    settings: Option<&ModelLoadSettings>,
) -> Result<serde_json::Value, String> {
    if backend == RuntimeBackend::LlamaCpp {
        return Ok(payload);
    }
    let body = payload
        .as_object_mut()
        .ok_or("Chat request must be an object.")?;
    body.retain(|_, value| !value.is_null());
    body.insert("model".into(), serde_json::json!("default_model"));
    if let Some(settings) = settings {
        let mut default = |name: &str, value: serde_json::Value| {
            if !value.is_null() {
                body.entry(name).or_insert(value);
            }
        };
        default("temperature", serde_json::json!(settings.temperature));
        if settings.limit_response_length {
            default("max_tokens", serde_json::json!(settings.max_tokens));
        }
        default("top_k", serde_json::json!(settings.top_k));
        if settings.top_p_enabled {
            default("top_p", serde_json::json!(settings.top_p));
        }
        if settings.min_p_enabled {
            default("min_p", serde_json::json!(settings.min_p));
        }
        if settings.repeat_penalty_enabled {
            default("repeat_penalty", serde_json::json!(settings.repeat_penalty));
        }
        if settings.presence_penalty_enabled {
            default(
                "presence_penalty",
                serde_json::json!(settings.presence_penalty),
            );
        }
        if !settings.stop_strings.is_empty() {
            default("stop", serde_json::json!(settings.stop_strings));
        }
    }
    if let Some(value) = body.remove("repeat_penalty") {
        body.insert("repetition_penalty".into(), value);
    }
    if body
        .get("messages")
        .and_then(|v| v.as_array())
        .is_some_and(|messages| {
            messages.iter().any(|m| {
                m["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|p| p["type"] != "text"))
            })
        })
    {
        return Err(
            "mlx-lm supports text messages only. Use a GGUF vision model for images.".into(),
        );
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn routes_formats_and_rejects_unknown_weights() {
        assert_eq!(
            RuntimeBackend::for_format("gguf").unwrap(),
            RuntimeBackend::LlamaCpp
        );
        assert_eq!(
            RuntimeBackend::for_format("mlx").unwrap(),
            RuntimeBackend::Mlx
        );
        assert!(RuntimeBackend::for_format("safetensors").is_err());
    }

    #[test]
    fn mlx_alias_and_sampling_are_adapted_without_changing_gguf() {
        let request = json!({"model":"my-model:2", "temperature":null, "max_tokens":null,
            "repeat_penalty":1.1, "messages":[{"role":"user","content":"Hello"}]});
        assert_eq!(
            prepare_payload(RuntimeBackend::LlamaCpp, request.clone(), None).unwrap(),
            request
        );
        let mlx = prepare_payload(RuntimeBackend::Mlx, request, None).unwrap();
        assert_eq!(mlx["model"], "default_model");
        assert_eq!(mlx["repetition_penalty"], 1.1);
        assert!(mlx.get("temperature").is_none());
        assert!(mlx.get("repeat_penalty").is_none());
    }

    #[test]
    fn mlx_load_defaults_apply_only_when_request_omits_values() {
        let settings = ModelLoadSettings {
            temperature: 0.7,
            limit_response_length: true,
            max_tokens: Some(64),
            context_overflow: "truncate".into(),
            stop_strings: vec!["END".into()],
            top_k: Some(30),
            repeat_penalty_enabled: true,
            repeat_penalty: Some(1.2),
            presence_penalty_enabled: false,
            presence_penalty: Some(0.8),
            top_p_enabled: true,
            top_p: Some(0.9),
            min_p_enabled: false,
            min_p: None,
            enable_embeddings: false,
            pooling: None,
            lifetime_secs: None,
        };
        let result = prepare_payload(
            RuntimeBackend::Mlx,
            json!({
                "model":"alias", "temperature":0.2, "max_tokens":null, "stop":[]
            }),
            Some(&settings),
        )
        .unwrap();
        assert_eq!(result["temperature"], 0.2);
        assert_eq!(result["max_tokens"], 64);
        assert_eq!(result["top_k"], 30);
        assert_eq!(result["stop"], json!([]));
        assert!(result["repetition_penalty"].as_f64().unwrap() > 1.19);
        assert!(result.get("presence_penalty").is_none());
    }

    #[test]
    fn mlx_rejects_images_instead_of_silently_dropping_them() {
        assert!(prepare_payload(
            RuntimeBackend::Mlx,
            json!({"messages":[{"content":[{"type":"image_url"}]}]}),
            None
        )
        .is_err());
    }

    #[test]
    fn mlx_snapshot_requires_all_indexed_shards() {
        let dir = std::env::temp_dir().join(format!(
            "llmeter-mlx-test-{}-{}",
            std::process::id(),
            crate::auth::generate_secret("test")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"model_type":"llama","max_position_embeddings":8192}"#,
        )
        .unwrap();
        std::fs::write(dir.join("tokenizer_config.json"), "{}").unwrap();
        std::fs::write(dir.join("tokenizer.json"), "{}").unwrap();
        assert!(inspect_mlx_directory(&dir).is_err());
        std::fs::write(dir.join("model.safetensors"), "test").unwrap();
        assert_eq!(inspect_mlx_directory(&dir).unwrap().1, Some(8192));
        std::fs::write(
            dir.join("model.safetensors.index.json"),
            r#"{"weight_map":{"weight":"missing.safetensors"}}"#,
        )
        .unwrap();
        assert!(inspect_mlx_directory(&dir)
            .unwrap_err()
            .contains("missing.safetensors"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
